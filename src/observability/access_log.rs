//! Per-request access-log middleware. Emits one `tracing::info!` event per
//! HTTP response with method, path, flavor, model, mapped_model,
//! chosen_deployment, status, duration_ms, attempt.

use crate::pipeline::RequestMeta;
use axum::{extract::Request, response::Response};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};
use tower::{Layer, Service};
use tracing::info;

#[derive(Clone, Default)]
pub struct AccessLogLayer;

impl AccessLogLayer {
    pub fn new() -> Self {
        Self
    }
}

impl<S> Layer<S> for AccessLogLayer {
    type Service = AccessLog<S>;
    fn layer(&self, inner: S) -> Self::Service {
        AccessLog { inner }
    }
}

#[derive(Clone)]
pub struct AccessLog<S> {
    inner: S,
}

impl<S> Service<Request> for AccessLog<S>
where
    S: Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let start = Instant::now();
        let method = req.method().clone();
        let path = req.uri().path().to_string();
        // tower::Service requires we replace `self.inner` for cloning to be safe across awaits.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        Box::pin(async move {
            let resp = inner.call(req).await?;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let status = resp.status().as_u16();
            let meta = resp
                .extensions()
                .get::<RequestMeta>()
                .cloned()
                .unwrap_or_default();
            let flavor = meta
                .flavor
                .map(|f| format!("{:?}", f))
                .unwrap_or_else(|| "-".into());
            let model = meta
                .model
                .as_ref()
                .map(|m| m.as_str())
                .unwrap_or("-")
                .to_string();
            let mapped = meta
                .mapped_model
                .as_ref()
                .map(|m| m.as_str())
                .unwrap_or("-")
                .to_string();
            let dep = meta
                .chosen_deployment
                .as_ref()
                .map(|d| d.as_str())
                .unwrap_or("-")
                .to_string();
            info!(
                method = %method,
                path = %path,
                flavor = %flavor,
                model = %model,
                mapped_model = %mapped,
                chosen_deployment = %dep,
                status = status,
                duration_ms = elapsed_ms,
                attempt = meta.attempt,
                "access"
            );
            Ok(resp)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::StatusCode, routing::get, Router};
    use tower::ServiceExt; // for `oneshot`

    #[tokio::test]
    async fn middleware_passes_through_responses_unchanged() {
        let app: Router = Router::new()
            .route("/x", get(|| async { (StatusCode::OK, "ok") }))
            .layer(AccessLogLayer::new());
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/x")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    #[tokio::test]
    async fn middleware_handles_missing_meta_gracefully() {
        // No RequestMeta in extensions — should still emit access log with "-" fields.
        let app: Router = Router::new()
            .route("/y", get(|| async { (StatusCode::NOT_FOUND, "nope") }))
            .layer(AccessLogLayer::new());
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/y")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 404);
    }
}
