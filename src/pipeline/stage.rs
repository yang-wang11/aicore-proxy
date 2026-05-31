//! Stage trait + shared per-request structures.

use crate::context::Context;
use crate::error::Error;
use crate::types::{ApiFlavor, DeploymentId, ModelName, RouteKind};
use async_trait::async_trait;
use axum::http::HeaderMap;
use bytes::Bytes;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct RequestEnvelope {
    pub raw_body: Bytes,
    pub headers: HeaderMap,
    pub flavor: ApiFlavor,
    pub route: RouteKind,
    pub received_at: Instant,
    pub deadline: Instant,
}

#[derive(Debug, Default)]
pub struct PipelineState {
    pub model: Option<ModelName>,
    pub mapped_model: Option<ModelName>,
    pub candidates: Vec<DeploymentId>,
    pub transformed_body: Option<Bytes>,
    pub thinking_budget: Option<u32>,
    pub stream: bool,
    pub chosen_deployment: Option<DeploymentId>,
    pub attempt: u32,
}

#[async_trait]
pub trait Stage: Send + Sync {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pipeline_state_default_has_zero_attempt() {
        let s = PipelineState::default();
        assert_eq!(s.attempt, 0);
        assert!(s.candidates.is_empty());
        assert!(s.model.is_none());
        assert!(!s.stream);
    }

    #[test]
    fn envelope_construction() {
        let now = Instant::now();
        let env = RequestEnvelope {
            raw_body: Bytes::from_static(b"{}"),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        };
        assert_eq!(env.flavor, ApiFlavor::OpenAi);
        assert!(env.deadline > env.received_at);
    }
}
