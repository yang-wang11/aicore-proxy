use aicore_proxy::context::Context;
use aicore_proxy::routing::build_router;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn make_state() -> Context {
    Context::test_default()
}

#[tokio::test]
async fn health_returns_200_with_version() {
    let app = build_router(make_state());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert!(json["version"].is_string());
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn health_does_not_require_auth() {
    // Even though api_keys pool is empty (so no auth would succeed), /health
    // must respond 200. /health is mounted before AuthLayer.
    let app = build_router(make_state());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}
