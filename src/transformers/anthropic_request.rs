//! Transform an Anthropic Messages request body for upstream delivery.
//!
//! Rules (see docs/specs/2026-05-31-aicore-proxy-rust-design.md §6):
//!   1. Drop `model` (URL carries the deployment).
//!   2. Drop `stream` (route decides).
//!   3. Inject `anthropic_version`.
//!   4. If `thinking.budget_tokens` is set and `max_tokens < 1024`,
//!      clamp `thinking.budget_tokens` to `max_tokens - 1` (min 0).

use bytes::Bytes;
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum TransformError {
    #[error("body is not a JSON object")]
    NotAnObject,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

#[derive(Debug)]
pub struct TransformOutput {
    pub body: Bytes,
    /// Echoed for telemetry — `Some(n)` if a thinking budget was present after clamping.
    pub thinking_budget: Option<u32>,
}

pub fn transform(body: &[u8], anthropic_version: &str) -> Result<TransformOutput, TransformError> {
    let mut value: Value = serde_json::from_slice(body)?;
    let obj: &mut Map<String, Value> = value.as_object_mut().ok_or(TransformError::NotAnObject)?;

    obj.remove("model");
    obj.remove("stream");
    obj.insert(
        "anthropic_version".to_string(),
        Value::String(anthropic_version.to_string()),
    );

    let max_tokens = obj.get("max_tokens").and_then(Value::as_u64);
    let mut thinking_budget: Option<u32> = None;
    if let Some(thinking) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
        if let Some(budget_val) = thinking.get_mut("budget_tokens") {
            if let Some(budget) = budget_val.as_u64() {
                let clamped = match max_tokens {
                    Some(m) if m < 1024 => budget.min(m.saturating_sub(1)),
                    _ => budget,
                };
                *budget_val = Value::from(clamped);
                thinking_budget = Some(clamped as u32);
            }
        }
    }

    let bytes = serde_json::to_vec(&value)?;
    Ok(TransformOutput {
        body: Bytes::from(bytes),
        thinking_budget,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn drops_model_and_stream_injects_version() {
        let body = br#"{"model":"claude-3-5","stream":true,"messages":[]}"#;
        let out = transform(body, "bedrock-2023-05-31").unwrap();
        let v = parse(&out.body);
        assert!(v.get("model").is_none());
        assert!(v.get("stream").is_none());
        assert_eq!(v["anthropic_version"], "bedrock-2023-05-31");
        assert_eq!(v["messages"], serde_json::json!([]));
    }

    #[test]
    fn preserves_messages_system_tools() {
        let body = br#"{
            "model":"claude-3-5",
            "messages":[{"role":"user","content":"hi"}],
            "system":"be brief",
            "tools":[{"name":"calc"}],
            "tool_choice":{"type":"auto"}
        }"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["messages"][0]["content"], "hi");
        assert_eq!(v["system"], "be brief");
        assert_eq!(v["tools"][0]["name"], "calc");
        assert_eq!(v["tool_choice"]["type"], "auto");
    }

    #[test]
    fn no_thinking_field_no_clamp() {
        let body = br#"{"max_tokens":100,"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        assert!(out.thinking_budget.is_none());
        let v = parse(&out.body);
        assert!(v.get("thinking").is_none());
    }

    #[test]
    fn thinking_budget_clamped_when_max_tokens_below_1024() {
        let body = br#"{"max_tokens":500,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 499); // 500 - 1
        assert_eq!(out.thinking_budget, Some(499));
    }

    #[test]
    fn thinking_budget_unchanged_when_max_tokens_at_1024() {
        let body = br#"{"max_tokens":1024,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 2000);
        assert_eq!(out.thinking_budget, Some(2000));
    }

    #[test]
    fn thinking_budget_unchanged_when_no_max_tokens() {
        let body = br#"{"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 2000);
        assert_eq!(out.thinking_budget, Some(2000));
    }

    #[test]
    fn thinking_budget_clamped_to_zero_when_max_tokens_zero() {
        let body = br#"{"max_tokens":0,"thinking":{"budget_tokens":50},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 0);
        assert_eq!(out.thinking_budget, Some(0));
    }

    #[test]
    fn rejects_non_object_body() {
        let err = transform(b"[1,2,3]", "v").unwrap_err();
        assert!(matches!(err, TransformError::NotAnObject));
    }

    #[test]
    fn rejects_invalid_json() {
        let err = transform(b"not json", "v").unwrap_err();
        assert!(matches!(err, TransformError::Parse(_)));
    }
}
