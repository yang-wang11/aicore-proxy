//! Translate OpenAI Responses request body → Chat Completions request body.
//!
//! Spec: docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum TransformError {
    #[error("body is not a JSON object")]
    NotAnObject,
    #[error("input must be string or array")]
    BadInput,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

pub fn transform(body: &[u8]) -> Result<Bytes, TransformError> {
    let value: Value = serde_json::from_slice(body)?;
    let obj = value.as_object().ok_or(TransformError::NotAnObject)?;

    let mut out = Map::new();

    if let Some(model) = obj.get("model") {
        out.insert("model".into(), model.clone());
    }
    if let Some(stream) = obj.get("stream") {
        out.insert("stream".into(), stream.clone());
    }
    if let Some(tc) = obj.get("tool_choice") {
        out.insert("tool_choice".into(), tc.clone());
    }
    if let Some(p) = obj.get("parallel_tool_calls") {
        out.insert("parallel_tool_calls".into(), p.clone());
    }

    let mut messages: Vec<Value> = Vec::new();

    // instructions → system message (Task 3 fills this in)

    // input → messages
    match obj.get("input") {
        Some(Value::Array(items)) => {
            for item in items {
                translate_input_item(item, &mut messages);
            }
        }
        Some(Value::String(_)) => { /* Task 3 */ }
        Some(_) => return Err(TransformError::BadInput),
        None => {}
    }

    out.insert("messages".into(), Value::Array(messages));

    let bytes = serde_json::to_vec(&Value::Object(out))?;
    Ok(Bytes::from(bytes))
}

fn translate_input_item(item: &Value, messages: &mut Vec<Value>) {
    let Some(obj) = item.as_object() else { return };
    let Some(item_type) = obj.get("type").and_then(Value::as_str) else {
        return;
    };

    match item_type {
        "message" => {
            let role = obj.get("role").cloned().unwrap_or_else(|| json!("user"));
            let content = obj.get("content").cloned().unwrap_or(Value::Null);
            // Content translation is filled in Task 3 — for now passthrough as text-array
            let translated_content = translate_message_content(&content);
            messages.push(json!({"role": role, "content": translated_content}));
        }
        "function_call" => {
            let call_id = obj.get("call_id").and_then(Value::as_str).unwrap_or("");
            let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = obj.get("arguments").and_then(Value::as_str).unwrap_or("");
            messages.push(json!({
                "role": "assistant",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }]
            }));
        }
        "function_call_output" => {
            let call_id = obj.get("call_id").and_then(Value::as_str).unwrap_or("");
            let output = obj.get("output").cloned().unwrap_or(Value::Null);
            let content = match output {
                Value::String(s) => Value::String(s),
                other => Value::String(other.to_string()),
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": content
            }));
        }
        _ => {
            tracing::debug!(item_type = %item_type, "dropping unsupported responses input item");
        }
    }
}

fn translate_message_content(content: &Value) -> Value {
    // Task 3 fills in the full content translation. For now: pass through arrays
    // by mapping input_text → text so the tool-call test passes.
    match content {
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(obj) = item.as_object() {
                    let item_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    match item_type {
                        "input_text" | "output_text" => {
                            let text = obj.get("text").cloned().unwrap_or(Value::Null);
                            out.push(json!({"type": "text", "text": text}));
                        }
                        _ => {
                            // Task 3 handles input_image
                        }
                    }
                }
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn function_call_output_becomes_tool_role() {
        let req = br#"{
            "model": "gpt-4o",
            "input": [
                {"type":"message","role":"user","content":[{"type":"input_text","text":"List files"}]},
                {"type":"function_call","id":"fc_1","call_id":"call_abc","name":"shell","arguments":"{\"command\":\"ls\"}"},
                {"type":"function_call_output","call_id":"call_abc","output":"file1.txt\nfile2.txt"}
            ]
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["tool_calls"][0]["id"], "call_abc");
        assert_eq!(msgs[1]["tool_calls"][0]["type"], "function");
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], "shell");
        assert_eq!(
            msgs[1]["tool_calls"][0]["function"]["arguments"],
            "{\"command\":\"ls\"}"
        );
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "call_abc");
        assert_eq!(msgs[2]["content"], "file1.txt\nfile2.txt");
    }
}
