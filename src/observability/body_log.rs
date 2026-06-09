//! Debug-only request body logging with credential redaction.
//!
//! Gated by `LOG_BODIES=true` (off by default). When enabled, each pipeline
//! emits two `debug!` lines per request:
//!   1. inbound  — the raw client body (after Validate)
//!   2. outbound — the body actually sent upstream (after TransformRequest)
//!
//! Both are run through [`redact_for_log`] which walks the JSON tree and
//! replaces values for keys that look like credentials. Non-JSON bodies are
//! summarized as `non-json (N bytes)` rather than dumped raw — this keeps
//! arbitrary binary payloads out of operator logs.
//!
//! # Why structural, not regex-based
//!
//! Bearer tokens / API keys live in well-known JSON fields in our request
//! shapes (Authorization headers stay on the wire, never in the body). A
//! recursive walk over `serde_json::Value` is robust against future schema
//! drift — adding a new field is automatically scrubbed if its name matches
//! the secret-key list.

use serde_json::{Map, Value};

/// Hard cap on the rendered debug-log body. Even with credentials redacted, a
/// 1 MiB upload (our `MAX_REQUEST_BODY_BYTES` ceiling) would produce a log
/// line most shippers truncate or buffer-OOM on. 256 KiB is large enough to
/// see realistic prompts in full and small enough to keep log infrastructure
/// healthy.
const MAX_LOG_BYTES: usize = 256 * 1024;

/// Field names whose values must be redacted, regardless of nesting depth.
///
/// Match is case-insensitive and exact. We deliberately do NOT match
/// substrings (e.g. `key` would catch legitimate fields like `cache_key`).
const REDACTED_KEYS: &[&str] = &[
    "authorization",
    "api_key",
    "apikey",
    "x-api-key",
    "bearer",
    "bearer_token",
    "access_token",
    "refresh_token",
    "token",
    "client_secret",
    "clientsecret",
    "password",
    "secret",
];

/// Render a request body for `debug!` logging. Returns a compact JSON string
/// with credential-bearing fields replaced by `"<redacted>"`. Non-JSON bodies
/// produce a length summary rather than raw output. Output is capped at
/// [`MAX_LOG_BYTES`] with a `... [+N bytes truncated]` suffix.
pub fn redact_for_log(bytes: &[u8]) -> String {
    let rendered = match serde_json::from_slice::<Value>(bytes) {
        Ok(mut v) => {
            redact_in_place(&mut v);
            // to_string is compact (no whitespace); fits one log line per body.
            v.to_string()
        }
        Err(_) => format!("non-json ({} bytes)", bytes.len()),
    };
    cap_length(rendered)
}

fn cap_length(s: String) -> String {
    if s.len() <= MAX_LOG_BYTES {
        return s;
    }
    let truncated_bytes = s.len() - MAX_LOG_BYTES;
    // Truncate on a UTF-8 char boundary to avoid producing invalid output.
    let mut cut = MAX_LOG_BYTES;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(cut + 32);
    out.push_str(&s[..cut]);
    out.push_str(&format!("... [+{truncated_bytes} bytes truncated]"));
    out
}

fn redact_in_place(value: &mut Value) {
    match value {
        Value::Object(map) => redact_object(map),
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                redact_in_place(item);
            }
        }
        _ => {}
    }
}

fn redact_object(map: &mut Map<String, Value>) {
    for (k, v) in map.iter_mut() {
        if is_redacted_key(k) {
            *v = Value::String("<redacted>".into());
        } else {
            redact_in_place(v);
        }
    }
}

fn is_redacted_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    REDACTED_KEYS.iter().any(|k| *k == lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_top_level_secret_keys() {
        let body = br#"{"model":"gpt-4o","authorization":"Bearer sk-abc","messages":[]}"#;
        let out = redact_for_log(body);
        assert!(out.contains(r#""authorization":"<redacted>""#));
        assert!(!out.contains("sk-abc"));
        assert!(out.contains(r#""model":"gpt-4o""#));
    }

    #[test]
    fn redacts_nested_secret_keys() {
        let body = br#"{"messages":[{"role":"user","content":"hi","api_key":"sk-x"}]}"#;
        let out = redact_for_log(body);
        assert!(out.contains(r#""api_key":"<redacted>""#));
        assert!(!out.contains("sk-x"));
        assert!(out.contains(r#""content":"hi""#));
    }

    #[test]
    fn redacts_case_insensitively() {
        let body = br#"{"Authorization":"x","CLIENT_SECRET":"y","X-Api-Key":"z"}"#;
        let out = redact_for_log(body);
        assert!(out.contains(r#""Authorization":"<redacted>""#));
        assert!(out.contains(r#""CLIENT_SECRET":"<redacted>""#));
        assert!(out.contains(r#""X-Api-Key":"<redacted>""#));
    }

    #[test]
    fn does_not_redact_substring_matches() {
        // `cache_key` contains "key" — must not be redacted.
        let body = br#"{"cache_key":"keep","prompt_cache_key":"keep2"}"#;
        let out = redact_for_log(body);
        assert!(out.contains(r#""cache_key":"keep""#));
        assert!(out.contains(r#""prompt_cache_key":"keep2""#));
        assert!(!out.contains("<redacted>"));
    }

    #[test]
    fn non_json_summarized_not_dumped() {
        let body = b"not valid json at all\x00\x01";
        let out = redact_for_log(body);
        assert!(out.starts_with("non-json ("));
        assert!(out.contains(&format!("{} bytes", body.len())));
        // Must NOT echo the raw input.
        assert!(!out.contains("not valid json"));
    }

    #[test]
    fn preserves_message_array_structure() {
        let body = br#"{"model":"x","messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"hi"}]}"#;
        let out = redact_for_log(body);
        assert!(out.contains(r#""role":"user""#));
        assert!(out.contains(r#""role":"assistant""#));
        assert!(out.contains(r#""content":"hello""#));
        assert!(out.contains(r#""content":"hi""#));
    }

    #[test]
    fn redacts_inside_arrays() {
        let body = br#"{"creds":[{"token":"a"},{"token":"b"}]}"#;
        let out = redact_for_log(body);
        assert!(!out.contains("\"a\""));
        assert!(!out.contains("\"b\""));
        assert_eq!(out.matches("<redacted>").count(), 2);
    }

    #[test]
    fn caps_oversized_output_with_truncation_suffix() {
        // Build a JSON body whose rendered length exceeds MAX_LOG_BYTES.
        let big_string = "x".repeat(MAX_LOG_BYTES + 4096);
        let body = serde_json::json!({"prompt": big_string}).to_string();
        let out = redact_for_log(body.as_bytes());
        assert!(out.len() <= MAX_LOG_BYTES + 64); // suffix is short
        assert!(out.contains("bytes truncated]"));
        // The cap kicks in before "secret" so no redaction needed for this case.
        assert!(out.starts_with(r#"{"prompt":"xxxx"#));
    }

    #[test]
    fn small_outputs_are_not_truncated() {
        let body = br#"{"hi":"there"}"#;
        let out = redact_for_log(body);
        assert!(!out.contains("truncated"));
        assert_eq!(out, r#"{"hi":"there"}"#);
    }
}
