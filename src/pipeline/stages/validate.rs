//! Validate stage: parse model + stream from the raw body.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::types::ModelName;
use async_trait::async_trait;
use serde_json::Value;

pub const MAX_BODY_BYTES: usize = 1 << 20; // 1 MiB

pub struct Validate;

#[async_trait]
impl Stage for Validate {
    async fn run(
        &self,
        _ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        validate_inner(env, state)
    }
}

/// Free function so tests don't need a Context.
pub(crate) fn validate_inner(
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<(), Error> {
    if env.raw_body.len() > MAX_BODY_BYTES {
        return Err(Error::BadRequest {
            message: format!("body exceeds {} bytes", MAX_BODY_BYTES),
            flavor: env.flavor,
        });
    }
    let v: Value = serde_json::from_slice(&env.raw_body).map_err(|e| Error::BadRequest {
        message: format!("invalid json: {e}"),
        flavor: env.flavor,
    })?;
    let obj = v.as_object().ok_or_else(|| Error::BadRequest {
        message: "body must be a JSON object".to_string(),
        flavor: env.flavor,
    })?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest {
            message: "missing 'model' field".to_string(),
            flavor: env.flavor,
        })?;
    if model.is_empty() {
        return Err(Error::BadRequest {
            message: "'model' is empty".to_string(),
            flavor: env.flavor,
        });
    }
    state.model = Some(ModelName::new(model));
    state.stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ApiFlavor, RouteKind};
    use axum::http::HeaderMap;
    use bytes::Bytes;
    use std::time::{Duration, Instant};

    fn env(body: &'static [u8]) -> RequestEnvelope {
        let now = Instant::now();
        RequestEnvelope {
            raw_body: Bytes::from_static(body),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        }
    }

    #[tokio::test]
    async fn extracts_model_and_stream_true() {
        let env = env(br#"{"model":"gpt-4o","stream":true}"#);
        let mut state = PipelineState::default();
        validate_inner(&env, &mut state).expect("ok");
        assert_eq!(state.model.as_ref().unwrap().as_str(), "gpt-4o");
        assert!(state.stream);
    }

    #[tokio::test]
    async fn extracts_model_default_stream_false() {
        let env = env(br#"{"model":"claude-3-5"}"#);
        let mut state = PipelineState::default();
        validate_inner(&env, &mut state).unwrap();
        assert_eq!(state.model.as_ref().unwrap().as_str(), "claude-3-5");
        assert!(!state.stream);
    }

    #[tokio::test]
    async fn rejects_missing_model() {
        let env = env(br#"{"messages":[]}"#);
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        assert!(matches!(err, Error::BadRequest { .. }));
    }

    #[tokio::test]
    async fn rejects_empty_model() {
        let env = env(br#"{"model":""}"#);
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        assert!(matches!(err, Error::BadRequest { .. }));
    }

    #[tokio::test]
    async fn rejects_invalid_json() {
        let env = env(b"not json");
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        assert!(matches!(err, Error::BadRequest { .. }));
    }

    #[tokio::test]
    async fn rejects_non_object_body() {
        let env = env(b"[1,2,3]");
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        assert!(matches!(err, Error::BadRequest { .. }));
    }

    #[tokio::test]
    async fn rejects_oversize_body() {
        // Build a body > 1 MiB.
        let mut big = Vec::with_capacity(MAX_BODY_BYTES + 64);
        big.extend_from_slice(b"{\"model\":\"x\",\"pad\":\"");
        big.resize(MAX_BODY_BYTES + 1, b'.');
        big.extend_from_slice(b"\"}");
        let now = Instant::now();
        let env = RequestEnvelope {
            raw_body: Bytes::from(big),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        };
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        assert!(matches!(err, Error::BadRequest { .. }));
    }
}
