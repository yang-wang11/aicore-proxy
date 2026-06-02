//! v1 inference routes.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::{Pipeline, RequestEnvelope};
use crate::types::{ApiFlavor, RouteKind};
use axum::{
    body::Body,
    extract::{Request, State},
    http::HeaderMap,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
    Router,
};
use bytes::Bytes;
use http_body_util::BodyExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn router(ctx: Context) -> Router {
    use crate::observability::AccessLogLayer;
    Router::new()
        .route(
            "/v1/chat/completions",
            post(openai_chat).route_layer(middleware::from_fn(stamp_openai)),
        )
        .route(
            "/v1/messages",
            post(anthropic_messages).route_layer(middleware::from_fn(stamp_anthropic)),
        )
        .route(
            "/v1/responses",
            post(openai_responses).route_layer(middleware::from_fn(stamp_responses)),
        )
        .route(
            "/v1/models",
            get(models).route_layer(middleware::from_fn(stamp_openai)),
        )
        .layer(AccessLogLayer::new())
        .with_state(ctx)
}

async fn stamp_openai(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::OpenAi);
    next.run(req).await
}

async fn stamp_anthropic(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::Anthropic);
    next.run(req).await
}

async fn stamp_responses(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::OpenAiResponses);
    next.run(req).await
}

async fn read_body_bytes(body: Body, flavor: ApiFlavor) -> Result<Bytes, Error> {
    body.collect()
        .await
        .map(|c| c.to_bytes())
        .map_err(|e| Error::BadRequest {
            message: format!("read body: {e}"),
            flavor,
        })
}

fn envelope(
    flavor: ApiFlavor,
    route: RouteKind,
    headers: HeaderMap,
    body: Bytes,
    ctx: &Context,
) -> RequestEnvelope {
    let now = Instant::now();
    RequestEnvelope {
        raw_body: body,
        headers,
        flavor,
        route,
        received_at: now,
        deadline: now + Duration::from_millis(ctx.config.total_deadline_ms),
    }
}

async fn openai_chat(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body, ApiFlavor::OpenAi).await?;
    let env = envelope(
        ApiFlavor::OpenAi,
        RouteKind::OpenAiChat,
        parts.headers,
        bytes,
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.openai_chat.clone();
    pipe.handle(&ctx, env).await
}

async fn anthropic_messages(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body, ApiFlavor::Anthropic).await?;
    let env = envelope(
        ApiFlavor::Anthropic,
        RouteKind::AnthropicMessages,
        parts.headers,
        bytes,
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.anthropic_messages.clone();
    pipe.handle(&ctx, env).await
}

async fn openai_responses(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body, ApiFlavor::OpenAiResponses).await?;
    let env = envelope(
        ApiFlavor::OpenAiResponses,
        RouteKind::OpenAiResponses,
        parts.headers,
        bytes,
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.openai_responses.clone();
    pipe.handle(&ctx, env).await
}

async fn models(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, _body) = req.into_parts();
    // Models is GET; body is empty.
    let env = envelope(
        ApiFlavor::OpenAi,
        RouteKind::Models,
        parts.headers,
        Bytes::new(),
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.models.clone();
    pipe.handle(&ctx, env).await
}
