//! Re-encode Chat Completions SSE stream as OpenAI Responses SSE event sequence.
//!
//! Emits the minimal Codex-consumed event set (see design doc §"Streaming response synthesis").

use bytes::Bytes;
use serde_json::{json, Value};

/// Cap on accumulated content per stream (text or per-tool-call args).
/// On overflow we still emit deltas to the client but stop accumulating
/// the cumulative copy used for the terminal `output_item.done` event,
/// and flip a per-stream `truncated` flag so the terminal status reports
/// `incomplete` instead of `completed`.
const MAX_ACCUMULATED_BYTES: usize = 1024 * 1024; // 1 MiB

/// Selects which terminal event shape `emit_terminal` should produce.
enum TerminalKind {
    Completed { usage: Option<Value> },
    Failed { message: String },
}

#[derive(Default)]
pub struct ResponsesReframer {
    sent_created: bool,
    sent_message_added: bool,
    accumulated_text: String,
    response_id: String,
    model: String,
    /// Map from upstream tool_calls[index] → call_id (assigned on first delta).
    active_tool_calls: Vec<ActiveToolCall>,
    completed: bool,
    /// Buffered partial line carried across chunk boundaries.
    pending: String,
    /// Set when accumulated_text or any accumulated_args exceeds MAX_ACCUMULATED_BYTES.
    truncated: bool,
}

#[derive(Default)]
struct ActiveToolCall {
    call_id: String,
    name: String,
    accumulated_args: String,
    item_id: String,
    added_emitted: bool,
    /// Args fragments arrived after `added_emitted` but not yet emitted as a delta.
    pending_args: String,
}

impl ResponsesReframer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a chunk of upstream SSE bytes; returns Responses-shaped SSE bytes (possibly empty).
    ///
    /// Buffers partial trailing lines across chunks so an event split mid-payload by
    /// transport (TCP, reqwest) is reassembled before JSON parse.
    pub fn push(&mut self, chunk: &[u8]) -> Bytes {
        if self.completed {
            return Bytes::new();
        }
        let mut out = Vec::new();
        match std::str::from_utf8(chunk) {
            Ok(s) => self.pending.push_str(s),
            Err(_) => {
                tracing::warn!("non-UTF8 chunk in responses SSE stream — dropping");
                return Bytes::new();
            }
        }
        // Drain everything up through the last '\n'; keep any unterminated remainder.
        let drained = match self.pending.rfind('\n') {
            Some(idx) => {
                let head = self.pending[..=idx].to_string();
                self.pending.drain(..=idx);
                head
            }
            None => return Bytes::new(),
        };
        for line in drained.split('\n') {
            self.process_sse_line(line, &mut out);
        }
        Bytes::from(out)
    }

    /// Called at end-of-stream; emits any final events (response.completed if not yet).
    /// If no upstream chunks were ever processed, synthesizes a minimal
    /// response.created → response.completed sequence so clients (e.g. Codex's
    /// SSE loop) always see a terminator and never hang waiting for one.
    pub fn flush(&mut self) -> Bytes {
        if self.completed {
            return Bytes::new();
        }
        let mut out = Vec::new();
        // Try to interpret a buffered partial line as a final event before terminal.
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.process_sse_line(&pending, &mut out);
        }
        if !self.completed {
            // If nothing has been emitted yet, the client is still waiting for
            // response.created. Synthesize it from a minimal stub so the
            // terminal sequence (response.created → response.completed) is
            // well-formed even on a header-then-error upstream failure.
            if !self.sent_created {
                self.ensure_created(&mut out, &Value::Null);
            }
            self.emit_terminal(&mut out, TerminalKind::Completed { usage: None });
        }
        Bytes::from(out)
    }

    /// Like flush(), but emits a `response.failed`-shaped terminal sequence
    /// instead of `response.completed`. Idempotent (no-op once `completed`).
    /// Used when upstream stream errors mid-flight so the client sees a
    /// non-success terminator and operators see a clear failure event.
    pub fn flush_with_error(&mut self, error_message: &str) -> Bytes {
        if self.completed {
            return Bytes::new();
        }
        let mut out = Vec::new();
        // Try to interpret any buffered partial line before the terminal.
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.process_sse_line(&pending, &mut out);
        }
        if !self.completed {
            if !self.sent_created {
                self.ensure_created(&mut out, &Value::Null);
            }
            self.emit_terminal(
                &mut out,
                TerminalKind::Failed {
                    message: error_message.to_string(),
                },
            );
        }
        Bytes::from(out)
    }

    fn process_sse_line(&mut self, line: &str, out: &mut Vec<u8>) {
        let line = line.trim();
        if !line.starts_with("data:") {
            return;
        }
        let payload = line[5..].trim();
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            self.emit_terminal(out, TerminalKind::Completed { usage: None });
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        self.process_chat_chunk(&v, out);
    }

    fn emit_event(out: &mut Vec<u8>, event: &Value) {
        let payload =
            serde_json::to_vec(event).expect("emitting Value built from json! macro is infallible");
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(&payload);
        out.extend_from_slice(b"\n\n");
    }

    fn ensure_created(&mut self, out: &mut Vec<u8>, v: &Value) {
        if self.sent_created {
            return;
        }
        if self.response_id.is_empty() {
            self.response_id = v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("resp_unknown")
                .to_string();
        }
        if self.model.is_empty() {
            self.model = v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        Self::emit_event(
            out,
            &json!({
                "type": "response.created",
                "response": {"id": self.response_id, "object": "response", "model": self.model}
            }),
        );
        self.sent_created = true;
    }

    fn process_chat_chunk(&mut self, v: &Value, out: &mut Vec<u8>) {
        self.ensure_created(out, v);

        let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else {
            return;
        };
        let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
        let finish = choice.get("finish_reason").and_then(Value::as_str);

        self.process_text_delta(&delta, out);
        self.process_tool_call_delta(&delta, out);

        if finish.is_some() {
            let usage = v.get("usage").cloned();
            self.emit_terminal(out, TerminalKind::Completed { usage });
        }
    }

    fn process_text_delta(&mut self, delta: &Value, out: &mut Vec<u8>) {
        let Some(content) = delta.get("content").and_then(Value::as_str) else {
            return;
        };
        if content.is_empty() {
            return;
        }
        if !self.sent_message_added {
            Self::emit_event(
                out,
                &json!({
                    "type":"response.output_item.added",
                    "item":{"type":"message","role":"assistant","content":[]}
                }),
            );
            self.sent_message_added = true;
        }
        Self::emit_event(
            out,
            &json!({"type":"response.output_text.delta","delta":content}),
        );
        // Accumulate up to the cap; once exceeded, flip truncated and stop storing.
        if !self.truncated {
            if self.accumulated_text.len() + content.len() <= MAX_ACCUMULATED_BYTES {
                self.accumulated_text.push_str(content);
            } else {
                self.truncated = true;
                tracing::warn!(
                    total_bytes = self.accumulated_text.len() + content.len(),
                    "responses reframer truncated accumulated content"
                );
            }
        }
    }

    fn process_tool_call_delta(&mut self, delta: &Value, out: &mut Vec<u8>) {
        let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) else {
            return;
        };
        for tc in tool_calls {
            let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            while self.active_tool_calls.len() <= idx {
                self.active_tool_calls.push(ActiveToolCall::default());
            }
            Self::merge_tool_call_fields(&mut self.active_tool_calls[idx], tc, &mut self.truncated);
            Self::flush_tool_call_events(
                &mut self.active_tool_calls[idx],
                out,
                &mut self.truncated,
            );
        }
    }

    fn merge_tool_call_fields(active: &mut ActiveToolCall, tc: &Value, truncated: &mut bool) {
        if let Some(id) = tc.get("id").and_then(Value::as_str) {
            if active.call_id.is_empty() {
                active.call_id = id.to_string();
            }
        }
        let Some(func) = tc.get("function").and_then(Value::as_object) else {
            return;
        };
        if let Some(name) = func.get("name").and_then(Value::as_str) {
            if active.name.is_empty() {
                active.name = name.to_string();
            }
        }
        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
            if !args.is_empty() {
                if active.added_emitted {
                    // Buffer post-add args; flushed as deltas in flush_tool_call_events.
                    // pending_args is bounded per-chunk (drained on every flush call), but
                    // we still cap to defend against pathological streams that delay flush.
                    if !*truncated {
                        if active.pending_args.len() + args.len() <= MAX_ACCUMULATED_BYTES {
                            active.pending_args.push_str(args);
                        } else {
                            *truncated = true;
                            tracing::warn!(
                                total_bytes = active.pending_args.len() + args.len(),
                                "responses reframer truncated accumulated content"
                            );
                        }
                    }
                } else {
                    // Buffer pre-add args; replay as one combined delta on add.
                    // Accumulate up to the cap; once exceeded, stop storing.
                    if !*truncated {
                        if active.accumulated_args.len() + args.len() <= MAX_ACCUMULATED_BYTES {
                            active.accumulated_args.push_str(args);
                        } else {
                            *truncated = true;
                            tracing::warn!(
                                total_bytes = active.accumulated_args.len() + args.len(),
                                "responses reframer truncated accumulated content"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Emit `output_item.added` once both `call_id` and `name` are known, then
    /// flush any buffered or pending argument fragments as deltas.
    fn flush_tool_call_events(
        active: &mut ActiveToolCall,
        out: &mut Vec<u8>,
        truncated: &mut bool,
    ) {
        if !active.added_emitted {
            if active.call_id.is_empty() || active.name.is_empty() {
                return;
            }
            active.item_id = format!("fc_{}", crate::transformers::id_gen::random_id());
            Self::emit_event(
                out,
                &json!({
                    "type":"response.output_item.added",
                    "item":{
                        "type":"function_call",
                        "id": active.item_id,
                        "call_id": active.call_id,
                        "name": active.name,
                        "arguments": ""
                    }
                }),
            );
            active.added_emitted = true;
            // Replay buffered args as a single combined delta.
            if !active.accumulated_args.is_empty() {
                Self::emit_event(
                    out,
                    &json!({
                        "type":"response.custom_tool_call_input.delta",
                        "item_id": active.item_id,
                        "call_id": active.call_id,
                        "delta": active.accumulated_args,
                    }),
                );
            }
        }
        if !active.pending_args.is_empty() {
            let delta = std::mem::take(&mut active.pending_args);
            Self::emit_event(
                out,
                &json!({
                    "type":"response.custom_tool_call_input.delta",
                    "item_id": active.item_id,
                    "call_id": active.call_id,
                    "delta": delta,
                }),
            );
            // Re-merge into accumulated_args under the same cap as the pre-add path.
            if !*truncated {
                if active.accumulated_args.len() + delta.len() <= MAX_ACCUMULATED_BYTES {
                    active.accumulated_args.push_str(&delta);
                } else {
                    *truncated = true;
                    tracing::warn!(
                        total_bytes = active.accumulated_args.len() + delta.len(),
                        "responses reframer truncated accumulated content"
                    );
                }
            }
        }
    }

    fn emit_terminal(&mut self, out: &mut Vec<u8>, kind: TerminalKind) {
        if self.completed {
            return;
        }
        // Emit output_item.done for any accumulated message content.
        if self.sent_message_added {
            Self::emit_event(
                out,
                &json!({
                    "type":"response.output_item.done",
                    "item":{
                        "type":"message",
                        "id": format!("msg_{}", crate::transformers::id_gen::random_id()),
                        "role":"assistant",
                        "content":[{"type":"output_text","text": self.accumulated_text.clone()}]
                    }
                }),
            );
        }
        // Emit output_item.done for all active tool calls so accumulated content isn't lost.
        for active in std::mem::take(&mut self.active_tool_calls) {
            if !active.added_emitted {
                continue;
            }
            Self::emit_event(
                out,
                &json!({
                    "type":"response.output_item.done",
                    "item":{
                        "type":"function_call",
                        "id": active.item_id,
                        "call_id": active.call_id,
                        "name": active.name,
                        "arguments": active.accumulated_args
                    }
                }),
            );
        }
        // Emit the terminal event based on kind.
        match kind {
            TerminalKind::Completed { usage } => {
                let usage_obj = Self::build_usage(usage.as_ref());
                let event = if self.truncated {
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": self.response_id,
                            "status": "incomplete",
                            "incomplete_details": {"reason": "max_output_tokens"},
                            "usage": usage_obj,
                            "end_turn": true
                        }
                    })
                } else {
                    json!({
                        "type":"response.completed",
                        "response":{"id": self.response_id, "usage": usage_obj, "end_turn": true}
                    })
                };
                Self::emit_event(out, &event);
            }
            TerminalKind::Failed { message } => {
                Self::emit_event(
                    out,
                    &json!({
                        "type": "response.failed",
                        "response": {
                            "id": self.response_id,
                            "object": "response",
                            "model": self.model,
                            "status": "failed",
                            "error": {
                                "type": "server_error",
                                "code": "upstream_error",
                                "message": message
                            }
                        }
                    }),
                );
            }
        }
        self.completed = true;
    }

    fn build_usage(usage: Option<&Value>) -> Value {
        match usage.and_then(Value::as_object) {
            Some(u) => json!({
                "input_tokens": u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
            }),
            None => json!({
                "input_tokens": 0,
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": 0,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 0,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(chunks: &[Bytes]) -> String {
        let mut s = String::new();
        for c in chunks {
            s.push_str(std::str::from_utf8(c).unwrap());
        }
        s
    }

    fn parse_sse_events(s: &str) -> Vec<Value> {
        s.split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .filter_map(|payload| serde_json::from_str::<Value>(payload).ok())
            .collect()
    }

    #[test]
    fn minimal_text_turn_emits_five_events() {
        let mut r = ResponsesReframer::new();
        let out = vec![
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"content":", world"},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}

"#),
            r.push(b"data: [DONE]\n\n"),
            r.flush(),
        ];
        let s = join(&out);
        // Substring assertions (preserved from original).
        assert!(
            s.contains("\"type\":\"response.created\""),
            "missing response.created\n{s}"
        );
        assert!(
            s.contains("\"type\":\"response.output_item.added\""),
            "missing output_item.added"
        );
        assert!(s.contains("\"type\":\"response.output_text.delta\""));
        assert!(s.contains("\"delta\":\"Hello\""));
        assert!(s.contains("\"delta\":\", world\""));
        assert!(s.contains("\"type\":\"response.output_item.done\""));
        assert!(s.contains("\"text\":\"Hello, world\""));
        assert!(s.contains("\"type\":\"response.completed\""));
        assert!(s.contains("\"input_tokens\":5"));
        assert!(s.contains("\"output_tokens\":3"));

        // Ordering and count assertions.
        let events = parse_sse_events(&s);
        let types: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();

        // Exactly one response.created and one response.completed.
        assert_eq!(
            types.iter().filter(|&&t| t == "response.created").count(),
            1,
            "expected exactly one response.created"
        );
        assert_eq!(
            types.iter().filter(|&&t| t == "response.completed").count(),
            1,
            "expected exactly one response.completed"
        );

        // response.created before output_item.added.
        let created_pos = types.iter().position(|&t| t == "response.created").unwrap();
        let added_pos = types
            .iter()
            .position(|&t| t == "response.output_item.added")
            .unwrap();
        assert!(
            created_pos < added_pos,
            "response.created must precede output_item.added"
        );

        // output_item.added before output_item.done.
        let done_pos = types
            .iter()
            .position(|&t| t == "response.output_item.done")
            .unwrap();
        assert!(
            added_pos < done_pos,
            "output_item.added must precede output_item.done"
        );

        // output_text.delta events appear between output_item.added and output_item.done.
        let first_delta_pos = types
            .iter()
            .position(|&t| t == "response.output_text.delta")
            .unwrap();
        assert!(
            added_pos < first_delta_pos && first_delta_pos < done_pos,
            "output_text.delta must appear between output_item.added and output_item.done"
        );
    }

    #[test]
    fn tool_call_streaming_emits_input_deltas() {
        let mut r = ResponsesReframer::new();
        let out = vec![
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"shell","arguments":"{\"c"}}]},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"md\":\"ls\"}"}}]},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}

"#),
            r.flush(),
        ];
        let s = join(&out);
        // Substring assertions (preserved from original).
        assert!(s.contains("\"type\":\"response.output_item.added\""));
        assert!(s.contains("\"type\":\"function_call\""));
        assert!(s.contains("\"call_id\":\"call_1\""));
        assert!(s.contains("\"type\":\"response.custom_tool_call_input.delta\""));
        assert!(s.contains("\"delta\":\"{\\\"c\""));
        assert!(s.contains("\"delta\":\"md\\\":\\\"ls\\\"}\""));
        assert!(s.contains("\"type\":\"response.output_item.done\""));
        assert!(s.contains("\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\""));
        assert!(s.contains("\"type\":\"response.completed\""));

        // Ordering and count assertions.
        let events = parse_sse_events(&s);
        let types: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();

        // Exactly one response.created and one response.completed.
        assert_eq!(
            types.iter().filter(|&&t| t == "response.created").count(),
            1,
            "expected exactly one response.created"
        );
        assert_eq!(
            types.iter().filter(|&&t| t == "response.completed").count(),
            1,
            "expected exactly one response.completed"
        );

        // response.created before output_item.added.
        let created_pos = types.iter().position(|&t| t == "response.created").unwrap();
        let added_pos = types
            .iter()
            .position(|&t| t == "response.output_item.added")
            .unwrap();
        assert!(
            created_pos < added_pos,
            "response.created must precede output_item.added"
        );

        // output_item.added before output_item.done.
        let done_pos = types
            .iter()
            .position(|&t| t == "response.output_item.done")
            .unwrap();
        assert!(
            added_pos < done_pos,
            "output_item.added must precede output_item.done"
        );

        // custom_tool_call_input.delta events appear between output_item.added and output_item.done.
        let first_delta_pos = types
            .iter()
            .position(|&t| t == "response.custom_tool_call_input.delta")
            .unwrap();
        assert!(
            added_pos < first_delta_pos && first_delta_pos < done_pos,
            "custom_tool_call_input.delta must appear between output_item.added and output_item.done"
        );
    }

    #[test]
    fn chunk_split_mid_line_is_buffered() {
        let mut r = ResponsesReframer::new();
        let out = vec![
            // Split a single SSE event across two pushes mid-payload.
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"content":"Hel"#),
            r.push(br#"lo"},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}

"#),
            r.flush(),
        ];
        let s = join(&out);
        assert!(
            s.contains("\"delta\":\"Hello\""),
            "split content delta lost:\n{s}"
        );
        assert!(
            s.contains("\"text\":\"Hello\""),
            "accumulated text wrong:\n{s}"
        );
        assert!(s.contains("\"type\":\"response.completed\""));
    }

    #[test]
    fn tool_call_args_before_name_are_buffered() {
        let mut r = ResponsesReframer::new();
        let out = vec![
            // First chunk: id + args, no name yet.
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_x","type":"function","function":{"arguments":"{\"a"}}]},"finish_reason":null}]}

"#),
            // Second chunk: name arrives.
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"name":"shell","arguments":"\":1}"}}]},"finish_reason":null}]}

"#),
            r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}

"#),
            r.flush(),
        ];
        let s = join(&out);
        // Added must carry the real name, not "".
        assert!(
            s.contains("\"name\":\"shell\""),
            "added emitted without real name:\n{s}"
        );
        assert!(
            !s.contains("\"name\":\"\""),
            "added emitted with empty name:\n{s}"
        );
        assert!(
            s.contains("\"arguments\":\"{\\\"a\\\":1}\""),
            "accumulated args wrong:\n{s}"
        );
    }

    #[test]
    fn flush_without_any_chunks_synthesizes_terminal_sequence() {
        // Simulates upstream errored after headers but before any SSE chunk
        // arrived. The forward stage's error branch will call flush() on a
        // reframer that has seen nothing — Codex still expects
        // response.created → response.completed or it hangs.
        let mut r = ResponsesReframer::new();
        let bytes = r.flush();
        let s = std::str::from_utf8(&bytes).unwrap();
        assert!(
            s.contains("\"type\":\"response.created\""),
            "missing synthesized response.created:\n{s}"
        );
        assert!(
            s.contains("\"type\":\"response.completed\""),
            "missing synthesized response.completed:\n{s}"
        );
        // Subsequent flush is a no-op (idempotent terminator).
        let again = r.flush();
        assert!(again.is_empty(), "flush should be idempotent");
    }

    #[test]
    fn flush_with_error_emits_response_failed() {
        let mut r = ResponsesReframer::new();
        // Push one normal chunk so response.created is emitted.
        r.push(br#"data: {"id":"chatcmpl-err","model":"gpt-4o","choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}]}

"#);
        let err_bytes = r.flush_with_error("connection reset");
        let s = std::str::from_utf8(&err_bytes).unwrap();

        assert!(
            s.contains("\"type\":\"response.failed\""),
            "expected response.failed, got:\n{s}"
        );
        assert!(
            s.contains("connection reset"),
            "expected error message in output, got:\n{s}"
        );
        assert!(
            !s.contains("\"type\":\"response.completed\""),
            "response.completed must NOT appear on error path, got:\n{s}"
        );

        // error.code and error.type must be populated for client error handling.
        let events = parse_sse_events(s);
        let failed = events
            .iter()
            .find(|e| e["type"].as_str() == Some("response.failed"))
            .expect("expected response.failed event");
        assert_eq!(
            failed["response"]["error"]["type"].as_str(),
            Some("server_error"),
            "error.type must be 'server_error', got: {failed}"
        );
        assert_eq!(
            failed["response"]["error"]["code"].as_str(),
            Some("upstream_error"),
            "error.code must be 'upstream_error', got: {failed}"
        );
        assert_eq!(
            failed["response"]["status"].as_str(),
            Some("failed"),
            "response.status must be 'failed', got: {failed}"
        );

        // Idempotent: second call returns empty.
        let again = r.flush_with_error("again");
        assert!(again.is_empty(), "flush_with_error must be idempotent");
    }

    #[test]
    fn accumulated_text_cap_triggers_truncated_status() {
        // Feed >1 MiB of text content, then a finish_reason chunk with usage.
        // Expect the terminal to flip to status: "incomplete" while preserving usage.
        let mut r = ResponsesReframer::new();
        let chunk_content = "y".repeat(1024);
        let chunk = format!(
            "data: {{\"id\":\"c\",\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{:?}}},\"finish_reason\":null}}]}}\n\n",
            chunk_content
        );
        let first = format!(
            "data: {{\"id\":\"c\",\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{:?}}},\"finish_reason\":null}}]}}\n\n",
            "x".repeat(1024)
        );
        let mut all = vec![r.push(first.as_bytes())];
        for _ in 0..1025 {
            all.push(r.push(chunk.as_bytes()));
        }
        all.push(r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":13,"total_tokens":20}}

"#));
        all.push(r.flush());
        let s = join(&all);

        let events = parse_sse_events(&s);
        let completed = events
            .iter()
            .find(|e| {
                e["type"].as_str() == Some("response.completed")
                    || e["type"].as_str() == Some("response.failed")
            })
            .expect("expected a terminal event");

        assert_eq!(
            completed["response"]["status"].as_str(),
            Some("incomplete"),
            "expected status=incomplete on truncation, got: {completed}"
        );
        // Usage must be preserved on the truncated-incomplete terminal.
        assert_eq!(
            completed["response"]["usage"]["input_tokens"].as_u64(),
            Some(7),
            "input_tokens must be preserved on truncated terminal: {completed}"
        );
        assert_eq!(
            completed["response"]["usage"]["output_tokens"].as_u64(),
            Some(13),
            "output_tokens must be preserved on truncated terminal: {completed}"
        );
        assert_eq!(
            completed["response"]["usage"]["total_tokens"].as_u64(),
            Some(20),
            "total_tokens must be preserved on truncated terminal: {completed}"
        );
    }

    #[test]
    fn tool_call_pending_args_cap_after_added() {
        // After output_item.added has fired (id+name known), further args arrive
        // via the post-add `pending_args` path. Verify that path also respects the
        // 1 MiB cap so adversarial streams cannot OOM the proxy.
        let mut r = ResponsesReframer::new();
        // First chunk: id + name → triggers output_item.added.
        r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"shell","arguments":""}}]},"finish_reason":null}]}

"#);
        // Now feed many post-add arg chunks summing to > 1 MiB.
        let big_chunk = "z".repeat(1024);
        let chunk_tmpl = format!(
            "data: {{\"id\":\"c\",\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":{:?}}}}}]}},\"finish_reason\":null}}]}}\n\n",
            big_chunk
        );
        for _ in 0..1100 {
            r.push(chunk_tmpl.as_bytes());
        }
        // Finish.
        let mut all = vec![r.push(
            br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}

"#,
        )];
        all.push(r.flush());
        let s = join(&all);

        let events = parse_sse_events(&s);
        let terminal = events
            .iter()
            .find(|e| {
                e["type"].as_str() == Some("response.completed")
                    || e["type"].as_str() == Some("response.failed")
            })
            .expect("expected a terminal event");

        // pending_args overflow must flip the truncated flag.
        assert_eq!(
            terminal["response"]["status"].as_str(),
            Some("incomplete"),
            "expected status=incomplete on pending_args overflow, got: {terminal}"
        );

        // The tool call's done event must carry args bounded by the cap.
        let done = events
            .iter()
            .find(|e| {
                e["type"].as_str() == Some("response.output_item.done")
                    && e["item"]["type"].as_str() == Some("function_call")
            })
            .expect("expected function_call done event");
        let args_len = done["item"]["arguments"].as_str().unwrap_or("").len();
        assert!(
            args_len <= MAX_ACCUMULATED_BYTES,
            "accumulated_args must be bounded by 1 MiB cap, got {args_len} bytes"
        );
    }
}
