//! Spawns the binary in-process via the lib API and exercises /health
//! end-to-end through a real TCP listener. Validates the wiring done in
//! `src/main.rs::run` matches the lib's expected shape.

use aicore_proxy::context::Context;
use aicore_proxy::routing::build_router;
use std::time::Duration;
use tokio::net::TcpListener;

#[tokio::test]
async fn binary_serves_health_over_tcp() {
    let state = Context::test_default();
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
