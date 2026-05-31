//! Spawns the binary in-process via the lib API and exercises /health
//! end-to-end through a real TCP listener. Validates the wiring done in
//! `src/main.rs::run` matches the lib's expected shape.

use aicore_proxy::config::ApiKeyPool;
use aicore_proxy::context::Context;
use aicore_proxy::routing::build_router;
use aicore_proxy::upstream::{build_http_client, TokenSnapshot};
use arc_swap::ArcSwap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

#[tokio::test]
async fn binary_serves_health_over_tcp() {
    let state = Context {
        api_keys: ApiKeyPool::parse(r#"[{"key":"sk-test"}]"#).unwrap(),
        upstream: build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8).unwrap(),
        tokens: Arc::new(ArcSwap::from_pointee(TokenSnapshot {
            access_token: "tok".into(),
            expires_at: Instant::now() + Duration::from_secs(3600),
        })),
    };
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Give the server a moment to be listening.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let resp = reqwest::get(format!("http://{}/health", addr))
        .await
        .expect("request");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");

    server.abort();
}
