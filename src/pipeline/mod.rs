//! Request pipeline: composed Stages run before a terminal Forward.

pub mod stage;
pub mod stages;

use crate::context::Context;
use crate::error::Error;
use async_trait::async_trait;
use axum::response::Response;
use std::sync::Arc;

pub use stage::{PipelineState, RequestEnvelope, Stage};

#[async_trait]
pub trait Pipeline: Send + Sync {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error>;
}

/// Concrete pipelines, one per route.
pub struct Pipelines {
    pub openai_chat: Arc<dyn Pipeline>,
    pub anthropic_messages: Arc<dyn Pipeline>,
    pub models: Arc<dyn Pipeline>,
}
