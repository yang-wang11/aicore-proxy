pub mod timing_safe;

use crate::config::ApiKeyPool;
use crate::error::{AuthFailure, Error};
use crate::types::ApiFlavor;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use std::task::{Context, Poll};
use tower::{Layer, Service};

#[derive(Clone)]
pub struct AuthLayer {
    pool: ApiKeyPool,
}

impl AuthLayer {
    pub fn new(pool: ApiKeyPool) -> Self {
        Self { pool }
    }
}

impl<S> Layer<S> for AuthLayer {
    type Service = AuthService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        AuthService {
            inner,
            pool: self.pool.clone(),
        }
    }
}

#[derive(Clone)]
pub struct AuthService<S> {
    inner: S,
    pool: ApiKeyPool,
}

impl<S> Service<Request> for AuthService<S>
where
    S: Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let pool = self.pool.clone();
        // Pick the route's "flavor" for any auth-rejection envelope. This tranche
        // doesn't yet know per-route flavors, so default to OpenAI; later
        // tranches will set a request extension that carries the flavor.
        let flavor = req
            .extensions()
            .get::<ApiFlavor>()
            .copied()
            .unwrap_or(ApiFlavor::OpenAi);

        let candidate = pick_candidate(&req);
        let mut inner = self.inner.clone();
        Box::pin(async move {
            match candidate {
                None => Ok(reject(AuthFailure::Missing, flavor)),
                Some(value) => {
                    if timing_safe::pool_contains(pool.iter_keys().map(|s| s.to_owned()), &value) {
                        inner.call(req).await
                    } else {
                        Ok(reject(AuthFailure::Invalid, flavor))
                    }
                }
            }
        })
    }
}

/// Returns the key value carried by the *highest-precedence* header that is
/// present. Absent headers are not consulted (§3.6.1).
fn pick_candidate(req: &Request) -> Option<String> {
    let h = req.headers();
    if let Some(auth) = h.get("authorization").and_then(|v| v.to_str().ok()) {
        return Some(auth.strip_prefix("Bearer ").unwrap_or(auth).to_string());
    }
    if let Some(v) = h.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    if let Some(v) = h.get("anthropic-auth-token").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    None
}

fn reject(kind: AuthFailure, flavor: ApiFlavor) -> Response {
    Error::Auth { kind, flavor }.into_response()
}
