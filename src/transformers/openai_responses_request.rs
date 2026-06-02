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

    // instructions → leading system message
    if let Some(instr) = obj.get("instructions").and_then(Value::as_str) {
        if !instr.is_empty() {
            messages.push(json!({"role": "system", "content": instr}));
        }
    }

    // input → messages
    match obj.get("input") {
        Some(Value::Array(items)) => {
            for item in items {
                translate_input_item(item, &mut messages)?;
            }
        }
        Some(Value::String(s)) => {
            messages.push(json!({"role": "user", "content": s}));
        }
        Some(_) => return Err(TransformError::BadInput),
        None => {}
    }

    out.insert("messages".into(), Value::Array(messages));

    translate_tools(obj, &mut out);
    translate_text_format(obj, &mut out);

    if obj.get("reasoning").is_some() {
        tracing::debug!(
            "dropping reasoning field — SAP api-version 2024-10-21 does not accept reasoning_effort"
        );
    }

    let bytes = serde_json::to_vec(&Value::Object(out))?;
    Ok(Bytes::from(bytes))
}

fn translate_text_format(obj: &Map<String, Value>, out: &mut Map<String, Value>) {
    let Some(text) = obj.get("text").and_then(Value::as_object) else {
        return;
    };
    if let Some(format) = text.get("format") {
        out.insert("response_format".into(), format.clone());
    }
}

fn translate_tools(obj: &Map<String, Value>, out: &mut Map<String, Value>) {
    let Some(Value::Array(tools)) = obj.get("tools") else {
        return;
    };
    let translated: Vec<Value> = tools
        .iter()
        .map(|t| {
            let Some(o) = t.as_object() else {
                return t.clone();
            };
            let mut function_obj = Map::new();
            if let Some(n) = o.get("name") {
                function_obj.insert("name".into(), n.clone());
            }
            if let Some(d) = o.get("description") {
                function_obj.insert("description".into(), d.clone());
            }
            if let Some(p) = o.get("parameters") {
                function_obj.insert("parameters".into(), p.clone());
            }
            json!({"type": "function", "function": Value::Object(function_obj)})
        })
        .collect();
    out.insert("tools".into(), Value::Array(translated));
}

fn translate_input_item(item: &Value, messages: &mut Vec<Value>) -> Result<(), TransformError> {
    let Some(obj) = item.as_object() else {
        return Ok(());
    };
    let Some(item_type) = obj.get("type").and_then(Value::as_str) else {
        return Ok(());
    };

    match item_type {
        "message" => {
            let role = obj.get("role").and_then(Value::as_str).unwrap_or("user");
            if !matches!(role, "user" | "assistant" | "system") {
                return Err(TransformError::BadInput);
            }
            let content = obj.get("content").cloned().unwrap_or(Value::Null);
            let translated_content = translate_message_content(&content);
            messages.push(json!({"role": role, "content": translated_content}));
        }
        "function_call" => {
            let call_id = obj
                .get("call_id")
                .and_then(Value::as_str)
                .ok_or(TransformError::BadInput)?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or(TransformError::BadInput)?;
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
            let call_id = obj
                .get("call_id")
                .and_then(Value::as_str)
                .ok_or(TransformError::BadInput)?;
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
    Ok(())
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
                        "input_image" => {
                            let url = obj.get("image_url").cloned().unwrap_or(Value::Null);
                            let detail = obj.get("detail").cloned();
                            let mut img = json!({"url": url});
                            if let Some(d) = detail {
                                img["detail"] = d;
                            }
                            out.push(json!({"type": "image_url", "image_url": img}));
                        }
                        _ => {
                            // unknown content part — drop silently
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

    #[test]
    fn instructions_become_leading_system_message() {
        let req = br#"{
            "model":"gpt-4o",
            "instructions":"Be concise.",
            "input":"Hello"
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "Be concise.");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "Hello");
    }

    #[test]
    fn empty_instructions_omitted() {
        let req = br#"{"model":"gpt-4o","instructions":"","input":"Hi"}"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
    }

    #[test]
    fn input_image_translates_to_image_url_part() {
        let req = br#"{
            "model":"gpt-4o",
            "input":[{
                "type":"message","role":"user",
                "content":[
                    {"type":"input_text","text":"What is this?"},
                    {"type":"input_image","image_url":"data:image/png;base64,abc","detail":"high"}
                ]
            }]
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let parts = v["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "What is this?");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,abc");
        assert_eq!(parts[1]["image_url"]["detail"], "high");
    }

    #[test]
    fn tool_definitions_become_nested_function_shape() {
        let req = br#"{
            "model":"gpt-4o",
            "input":"hi",
            "tools":[{
                "type":"function",
                "name":"shell",
                "description":"Run a command",
                "parameters":{"type":"object","properties":{"cmd":{"type":"string"}}}
            }]
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let tools = v["tools"].as_array().unwrap();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["function"]["name"], "shell");
        assert_eq!(tools[0]["function"]["description"], "Run a command");
        assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn dropped_fields_absent_from_output() {
        let req = br#"{
            "model":"gpt-4o",
            "input":"hi",
            "store":true,
            "include":["reasoning.encrypted_content"],
            "service_tier":"flex",
            "prompt_cache_key":"abc",
            "client_metadata":{"k":"v"},
            "previous_response_id":"resp_old",
            "reasoning":{"effort":"high","summary":"auto"}
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        for f in [
            "store",
            "include",
            "service_tier",
            "prompt_cache_key",
            "client_metadata",
            "previous_response_id",
            "reasoning",
        ] {
            assert!(v.get(f).is_none(), "field {f} should be dropped");
        }
    }

    #[test]
    fn text_format_maps_to_response_format() {
        let req = br#"{
            "model":"gpt-4o",
            "input":"hi",
            "text":{"format":{"type":"json_object"}}
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        assert_eq!(v["response_format"]["type"], "json_object");
        assert!(v.get("text").is_none());
    }

    #[test]
    fn invalid_role_rejected() {
        let req = br#"{"model":"gpt-4o","input":[{"type":"message","role":"bogus","content":[{"type":"input_text","text":"hi"}]}]}"#;
        let result = transform(req);
        assert!(matches!(result, Err(TransformError::BadInput)));
    }

    #[test]
    fn function_call_missing_call_id_rejected() {
        let req = br#"{"model":"gpt-4o","input":[{"type":"function_call","name":"shell","arguments":"{}"}]}"#;
        let result = transform(req);
        assert!(matches!(result, Err(TransformError::BadInput)));
    }
}
