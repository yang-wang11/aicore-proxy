//! Re-encode Chat Completions SSE stream as OpenAI Responses SSE event sequence.
//!
//! Emits the minimal Codex-consumed event set (see design doc §"Streaming response synthesis").

use bytes::Bytes;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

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
            self.emit_terminal(&mut out, None);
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
            self.emit_terminal(out, None);
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        self.process_chat_chunk(&v, out);
    }

    fn emit_event(out: &mut Vec<u8>, event: &Value) {
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(&serde_json::to_vec(event).unwrap_or_default());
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
            self.emit_terminal(out, usage);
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
        self.accumulated_text.push_str(content);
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
            Self::merge_tool_call_fields(&mut self.active_tool_calls[idx], tc);
            Self::flush_tool_call_events(&mut self.active_tool_calls[idx], out);
        }
    }

    fn merge_tool_call_fields(active: &mut ActiveToolCall, tc: &Value) {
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
                    active.pending_args.push_str(args);
                } else {
                    // Buffer pre-add args; replay as one combined delta on add.
                    active.accumulated_args.push_str(args);
                }
            }
        }
    }

    /// Emit `output_item.added` once both `call_id` and `name` are known, then
    /// flush any buffered or pending argument fragments as deltas.
    fn flush_tool_call_events(active: &mut ActiveToolCall, out: &mut Vec<u8>) {
        if !active.added_emitted {
            if active.call_id.is_empty() || active.name.is_empty() {
                return;
            }
            active.item_id = format!("fc_{}", nano_id());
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
            active.accumulated_args.push_str(&delta);
        }
    }

    fn emit_terminal(&mut self, out: &mut Vec<u8>, usage: Option<Value>) {
        if self.completed {
            return;
        }
        if self.sent_message_added {
            Self::emit_event(
                out,
                &json!({
                    "type":"response.output_item.done",
                    "item":{
                        "type":"message",
                        "id": format!("msg_{}", nano_id()),
                        "role":"assistant",
                        "content":[{"type":"output_text","text": self.accumulated_text.clone()}]
                    }
                }),
            );
        }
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
        Self::emit_event(out, &Self::build_completed(&self.response_id, usage));
        self.completed = true;
    }

    fn build_completed(response_id: &str, usage: Option<Value>) -> Value {
        let usage_obj = match usage.as_ref().and_then(Value::as_object) {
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
        };
        json!({
            "type":"response.completed",
            "response":{"id": response_id, "usage": usage_obj, "end_turn": true}
        })
    }
}

fn nano_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}", n, c)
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
        assert!(s.contains("\"type\":\"response.output_item.added\""));
        assert!(s.contains("\"type\":\"function_call\""));
        assert!(s.contains("\"call_id\":\"call_1\""));
        assert!(s.contains("\"type\":\"response.custom_tool_call_input.delta\""));
        assert!(s.contains("\"delta\":\"{\\\"c\""));
        assert!(s.contains("\"delta\":\"md\\\":\\\"ls\\\"}\""));
        assert!(s.contains("\"type\":\"response.output_item.done\""));
        assert!(s.contains("\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\""));
        assert!(s.contains("\"type\":\"response.completed\""));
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
}
