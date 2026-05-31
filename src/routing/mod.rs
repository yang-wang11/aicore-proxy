use crate::context::Context;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

pub fn build_router(state: Context) -> Router {
    Router::new()
        .route("/health", get(health))
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}
