//! Request pipeline: composed Stages run before a terminal Forward.

pub mod stage;
pub mod stages;
pub mod state_meta;
pub use state_meta::RequestMeta;

use crate::context::Context;
use crate::error::Error;
use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use std::sync::Arc;

pub use stage::{PipelineState, RequestEnvelope, Stage};

use crate::pipeline::stage::PipelineState as PS;
use crate::pipeline::stages::{
    forward::{forward_non_streaming, forward_streaming},
    map_and_resolve::MapAndResolve,
    transform_request::TransformRequest,
    validate::Validate,
};

/// Emit the inbound and outbound debug body logs for a request, when
/// `LOG_BODIES=true`. Outbound falls back to the inbound body when no
/// transformation took place (Chat Completions pass-through).
fn log_bodies(ctx: &Context, env: &RequestEnvelope, state: &PS) {
    if !ctx.config.log_bodies {
        return;
    }
    use crate::observability::body_log::redact_for_log;
    tracing::debug!(
        flavor = ?env.flavor,
        body = %redact_for_log(&env.raw_body),
        "request body (inbound, from client)"
    );
    let outbound = state.transformed_body.as_deref().unwrap_or(&env.raw_body);
    tracing::debug!(
        flavor = ?env.flavor,
        body = %redact_for_log(outbound),
        "request body (outbound, to SAP AI Core)"
    );
}

#[async_trait]
pub trait Pipeline: Send + Sync {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error>;
}

/// Concrete pipelines, one per route.
pub struct Pipelines {
    pub openai_chat: Arc<dyn Pipeline>,
    pub anthropic_messages: Arc<dyn Pipeline>,
    pub models: Arc<dyn Pipeline>,
    pub openai_responses: Arc<dyn Pipeline>,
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
            openai_responses: Arc::new(NopPipeline),
        })
    }

    /// Returns a fully wired `Pipelines` with real implementations.
    pub fn production() -> Arc<Self> {
        Arc::new(Self {
            openai_chat: Arc::new(OpenAiChatPipeline),
            anthropic_messages: Arc::new(AnthropicMessagesPipeline),
            models: Arc::new(ModelsPipeline),
            openai_responses: Arc::new(OpenAiResponsesPipeline),
        })
    }
}

// ---------- concrete pipeline impls ----------

pub struct OpenAiChatPipeline;

#[async_trait]
impl Pipeline for OpenAiChatPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PS::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        log_bodies(ctx, &env, &state);
        let mut resp = if state.stream {
            forward_streaming(ctx, &env, &mut state).await?
        } else {
            forward_non_streaming(ctx, &env, &mut state).await?
        };
        resp.extensions_mut()
            .insert(RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
    }
}

pub struct AnthropicMessagesPipeline;

#[async_trait]
impl Pipeline for AnthropicMessagesPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PS::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        TransformRequest.run(ctx, &env, &mut state).await?;
        log_bodies(ctx, &env, &state);
        let mut resp = if state.stream {
            forward_streaming(ctx, &env, &mut state).await?
        } else {
            forward_non_streaming(ctx, &env, &mut state).await?
        };
        resp.extensions_mut()
            .insert(RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
    }
}

pub struct ModelsPipeline;

#[async_trait]
impl Pipeline for ModelsPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        // Reads the live catalog snapshot, returns a flat list.
        let snap = ctx.catalog.load_full();
        let entries = snap.entries();
        let body = serde_json::json!({
            "object": "list",
            "data": entries.iter().map(|e| serde_json::json!({
                "id": e.model.as_str(),
                "object": "model",
                "deployment_id": e.deployment_id.as_str(),
                "responses_framing": null,
            })).collect::<Vec<_>>(),
        });
        let bytes = serde_json::to_vec(&body).map_err(|e| Error::Internal(e.to_string()))?;
        let state = PS::default();
        let mut resp = Response::builder()
            .status(200)
            .header("Content-Type", "application/json")
            .body(Body::from(bytes))
            .map_err(|e| Error::Internal(e.to_string()))?;
        resp.extensions_mut()
            .insert(RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
    }
}

pub struct OpenAiResponsesPipeline;

#[async_trait]
impl Pipeline for OpenAiResponsesPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PS::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        TransformRequest.run(ctx, &env, &mut state).await?;
        log_bodies(ctx, &env, &state);
        let mut resp = if state.stream {
            forward_streaming(ctx, &env, &mut state).await?
        } else {
            forward_non_streaming(ctx, &env, &mut state).await?
        };
        resp.extensions_mut()
            .insert(RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
    }
}
