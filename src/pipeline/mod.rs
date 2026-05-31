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

/// No-op pipeline used as a compile-time placeholder until T17 wires up real
/// implementations. Panics at runtime if actually invoked.
struct NopPipeline;

#[async_trait]
impl Pipeline for NopPipeline {
    async fn handle(&self, _ctx: &Context, _env: RequestEnvelope) -> Result<Response, Error> {
        Err(Error::Internal("pipeline not wired (T17)".into()))
    }
}

impl Pipelines {
    /// Returns a `Pipelines` where every route returns an Internal error.
    /// Used in `main.rs` until T17 wires the real implementations.
    pub fn placeholder() -> Arc<Self> {
        Arc::new(Self {
            openai_chat: Arc::new(NopPipeline),
            anthropic_messages: Arc::new(NopPipeline),
            models: Arc::new(NopPipeline),
        })
    }
}
