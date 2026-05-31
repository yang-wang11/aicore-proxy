//! TransformRequest stage: Anthropic body normalization.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use async_trait::async_trait;

pub struct TransformRequest;

#[async_trait]
impl Stage for TransformRequest {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        // ctx.config is added to Context in T17 (main.rs wire-up).
        // Until then, this impl is exercised via the transform fn in tests.
        let _ = (ctx, env, state);
        unimplemented!("TransformRequest::run wired in T17")
    }
}

#[cfg(test)]
mod tests {
    use crate::transformers::anthropic_request::transform;

    #[test]
    fn applies_transform_rules() {
        let body = br#"{"model":"claude-3-5","stream":true,"messages":[]}"#;
        let out = transform(body, "bedrock-2023-05-31").unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.body).unwrap();
        assert!(v.get("model").is_none());
        assert!(v.get("stream").is_none());
        assert_eq!(v["anthropic_version"], "bedrock-2023-05-31");
    }

    #[test]
    fn captures_thinking_budget() {
        let body = br#"{"max_tokens":500,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        assert_eq!(out.thinking_budget, Some(499));
    }
}
