use aicore_proxy::auth::AuthLayer;
use aicore_proxy::config::ApiKeyPool;
use axum::routing::get;
use axum::Router;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn build_app(pool: ApiKeyPool) -> Router {
    Router::new()
        .route("/protected", get(|| async { "ok" }))
        .layer(AuthLayer::new(pool))
}

fn make_pool() -> ApiKeyPool {
    ApiKeyPool::parse(r#"[{"key":"sk-good"}]"#).unwrap()
}

#[tokio::test]
async fn rejects_missing_credentials() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn accepts_authorization_bearer() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("authorization", "Bearer sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn accepts_x_api_key() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("x-api-key", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn accepts_anthropic_auth_token() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("anthropic-auth-token", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn precedence_uses_highest_present_header_only() {
    // Authorization is the highest-precedence header — its value alone is checked.
    // x-api-key is also present but shouldn't be consulted, even though its value
    // would have matched.
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("authorization", "Bearer wrong-key")
                .header("x-api-key", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rejects_invalid_key() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("x-api-key", "sk-wrong")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["type"], "authentication_error");
}
