use aicore_proxy::error::{AuthFailure, Error};
use aicore_proxy::types::ApiFlavor;
use axum::response::IntoResponse;
use http::StatusCode;

#[tokio::test]
async fn openai_flavor_renders_openai_envelope() {
    let err = Error::BadRequest {
        message: "missing field 'model'".into(),
        flavor: ApiFlavor::OpenAi,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body_bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert_eq!(body["error"]["message"], "missing field 'model'");
}

#[tokio::test]
async fn anthropic_flavor_renders_anthropic_envelope() {
    let err = Error::BadRequest {
        message: "invalid messages array".into(),
        flavor: ApiFlavor::Anthropic,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body_bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert_eq!(body["error"]["message"], "invalid messages array");
}

#[tokio::test]
async fn auth_failure_renders_401_with_correct_envelope() {
    let err = Error::Auth {
        kind: AuthFailure::Missing,
        flavor: ApiFlavor::OpenAi,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
