pub mod v1;

use crate::auth::AuthLayer;
use crate::context::Context;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

pub fn build_router(state: Context) -> Router {
    // v1 routes sit behind AuthLayer; /health does not.
    let v1 = v1::router(state.clone()).layer(AuthLayer::new(state.api_keys.clone()));
    Router::new()
        .route("/health", get(health))
        .merge(v1)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}
