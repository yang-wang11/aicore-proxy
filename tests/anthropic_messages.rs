mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
#[serial]
async fn anthropic_non_streaming_passes_through() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_01",
            "type": "message",
            "content": [{"type": "text", "text": "hi"}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": false,
            "max_tokens": 100,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
}

#[tokio::test]
#[serial]
async fn anthropic_streaming_reframes_sse() {
    let app = spawn_app(fixtures::rules_json()).await;

    // Single-frame upstream SSE: reframer must inject "event: message_start" header.
    let upstream = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"x\"}}\n\n";

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-anthropic-1/invoke-with-response-stream",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream),
        )
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": true,
            "max_tokens": 100,
            "messages": []
        }))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    // The reframer must inject an 'event: message_start' line derived from the JSON type field.
    assert!(
        body.contains("event: message_start\n"),
        "expected reframed SSE with event header; got: {:?}",
        body
    );
    assert!(
        body.contains("data: {\"type\":\"message_start\""),
        "expected data line preserved; got: {:?}",
        body
    );
}

#[tokio::test]
#[serial]
async fn anthropic_streaming_uses_invoke_with_response_stream_path() {
    let app = spawn_app(fixtures::rules_json()).await;

    // Non-streaming path must NOT be hit for a stream:true request.
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.mock)
        .await;

    let upstream_sse = "event: message_start\ndata: {\"type\":\"message_start\"}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-anthropic-1/invoke-with-response-stream",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream_sse),
        )
        .expect(1)
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": true,
            "max_tokens": 16,
            "messages": [{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("message_start"));
    assert!(body.contains("message_stop"));
}
