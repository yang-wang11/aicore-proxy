//! Synthesize OpenAI Responses non-streaming response from Chat Completions JSON.
//!
//! Spec: docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum SynthError {
    #[error("upstream body is not a JSON object")]
    NotAnObject,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

pub fn synthesize(chat_body: &[u8]) -> Result<Bytes, SynthError> {
    let value: Value = serde_json::from_slice(chat_body)?;
    let obj = value.as_object().ok_or(SynthError::NotAnObject)?;

    let id = obj.get("id").cloned().unwrap_or_else(|| json!(""));
    let created = obj.get("created").cloned().unwrap_or_else(|| json!(0));
    let model = obj.get("model").cloned().unwrap_or_else(|| json!(""));

    let (output_items, status) = build_output_and_status(obj);
    let usage = build_usage(obj.get("usage"));

    let out = json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "model": model,
        "status": status,
        "output": output_items,
        "usage": usage,
        "error": Value::Null,
    });
    let bytes = serde_json::to_vec(&out)?;
    Ok(Bytes::from(bytes))
}

fn build_output_and_status(obj: &Map<String, Value>) -> (Vec<Value>, &'static str) {
    let mut items = Vec::new();
    let choice = obj.get("choices").and_then(|c| c.get(0));
    let Some(choice) = choice else {
        return (items, "completed");
    };
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("stop");

    // Text content
    if let Some(content) = message.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            items.push(json!({
                "type": "message",
                "id": format!("msg_{}", uuid_like()),
                "role": "assistant",
                "content": [{"type": "output_text", "text": content}]
            }));
        }
    }

    // Tool calls
    if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for tc in tool_calls {
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
            let function = tc.get("function").cloned().unwrap_or(Value::Null);
            let name = function.get("name").cloned().unwrap_or_else(|| json!(""));
            let arguments = function
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!(""));
            items.push(json!({
                "type": "function_call",
                "id": format!("fc_{}", uuid_like()),
                "call_id": id,
                "name": name,
                "arguments": arguments,
            }));
        }
    }

    let status = match finish_reason {
        "length" => "incomplete",
        _ => "completed",
    };
    (items, status)
}

fn build_usage(usage: Option<&Value>) -> Value {
    let u = usage.and_then(Value::as_object);
    let pt = u
        .and_then(|m| m.get("prompt_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let ct = u
        .and_then(|m| m.get("completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tt = u
        .and_then(|m| m.get("total_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(pt.saturating_add(ct));
    json!({
        "input_tokens": pt,
        "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": ct,
        "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": tt
    })
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}", nanos, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn text_only_completion_synthesizes_message_output() {
        let chat = br#"{
            "id": "chatcmpl-abc",
            "created": 1234567890,
            "model": "gpt-4o",
            "choices": [{
                "index": 0,
                "message": {"role":"assistant","content":"Hello, world."},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}
        }"#;
        let out = synthesize(chat).unwrap();
        let v = parse(&out);
        assert_eq!(v["object"], "response");
        assert_eq!(v["status"], "completed");
        assert_eq!(v["created_at"], 1234567890);
        assert_eq!(v["model"], "gpt-4o");
        let output = v["output"].as_array().unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0]["type"], "message");
        assert_eq!(output[0]["role"], "assistant");
        assert_eq!(output[0]["content"][0]["type"], "output_text");
        assert_eq!(output[0]["content"][0]["text"], "Hello, world.");
        assert_eq!(v["usage"]["input_tokens"], 10);
        assert_eq!(v["usage"]["output_tokens"], 3);
        assert_eq!(v["usage"]["total_tokens"], 13);
        assert_eq!(v["usage"]["input_tokens_details"]["cached_tokens"], 0);
        assert_eq!(v["usage"]["output_tokens_details"]["reasoning_tokens"], 0);
    }

    #[test]
    fn tool_calls_become_function_call_items() {
        let chat = br#"{
            "id":"chatcmpl-abc","created":1,"model":"gpt-4o",
            "choices":[{
                "index":0,
                "message":{
                    "role":"assistant",
                    "content":null,
                    "tool_calls":[{
                        "id":"call_xyz","type":"function",
                        "function":{"name":"shell","arguments":"{\"cmd\":\"ls\"}"}
                    }]
                },
                "finish_reason":"tool_calls"
            }],
            "usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}
        }"#;
        let out = synthesize(chat).unwrap();
        let v = parse(&out);
        let output = v["output"].as_array().unwrap();
        assert_eq!(output.len(), 1, "no message item when content is null");
        assert_eq!(output[0]["type"], "function_call");
        assert_eq!(output[0]["call_id"], "call_xyz");
        assert_eq!(output[0]["name"], "shell");
        assert_eq!(output[0]["arguments"], "{\"cmd\":\"ls\"}");
        assert_eq!(v["status"], "completed");
    }

    #[test]
    fn length_finish_reason_maps_to_incomplete() {
        let chat = br#"{
            "id":"x","created":1,"model":"m",
            "choices":[{"index":0,"message":{"role":"assistant","content":"truncated"},"finish_reason":"length"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        }"#;
        let out = synthesize(chat).unwrap();
        let v = parse(&out);
        assert_eq!(v["status"], "incomplete");
    }

    #[test]
    fn multiple_tool_calls_get_unique_ids() {
        let chat = br#"{
            "id":"x","created":1,"model":"m",
            "choices":[{
                "index":0,
                "message":{"role":"assistant","content":null,"tool_calls":[
                    {"id":"call_a","type":"function","function":{"name":"f","arguments":"{}"}},
                    {"id":"call_b","type":"function","function":{"name":"g","arguments":"{}"}},
                    {"id":"call_c","type":"function","function":{"name":"h","arguments":"{}"}}
                ]},
                "finish_reason":"tool_calls"
            }],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        }"#;
        let out = synthesize(chat).unwrap();
        let v = parse(&out);
        let output = v["output"].as_array().unwrap();
        assert_eq!(output.len(), 3);
        let ids: std::collections::HashSet<&str> =
            output.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 3, "function_call ids must be unique");
    }
}
