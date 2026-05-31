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
        let out = crate::transformers::anthropic_request::transform(
            &env.raw_body,
            &ctx.config.anthropic_version,
        )
        .map_err(|e| Error::BadRequest {
            message: format!("anthropic body: {e}"),
            flavor: env.flavor,
        })?;
        state.transformed_body = Some(out.body);
        state.thinking_budget = out.thinking_budget;
        Ok(())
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
