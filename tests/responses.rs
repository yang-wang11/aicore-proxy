//! Integration tests for the OpenAI Responses API endpoint (POST /v1/responses).

mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// The catalog fixture registers two gpt-4o deployments: dep-openai-1 and dep-openai-2.
/// Round-robin starts at 0, so the first request always lands on dep-openai-1.
const OPENAI_PATH: &str = "/v2/inference/deployments/dep-openai-1/chat/completions";

#[tokio::test]
#[serial]
async fn non_streaming_text_round_trip() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(OPENAI_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-abc",
            "created": 1234567890,
            "model": "gpt-4o",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Hi"},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 5,
                "completion_tokens": 1,
                "total_tokens": 6
            }
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/responses"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "input": "hi"}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["object"], "response", "body: {body}");
    assert_eq!(body["status"], "completed", "body: {body}");
    assert_eq!(
        body["output"][0]["content"][0]["text"], "Hi",
        "body: {body}"
    );
}

#[tokio::test]
#[serial]
async fn streaming_text_round_trip() {
    let app = spawn_app(fixtures::rules_json()).await;

    let upstream_sse = concat!(
        "data: {\"id\":\"c\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,",
        "\"delta\":{\"role\":\"assistant\",\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,",
        "\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );

    Mock::given(method("POST"))
        .and(path(OPENAI_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream_sse),
        )
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/responses"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "input": "hi", "stream": true}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("\"type\":\"response.created\""),
        "missing response.created; body: {body}"
    );
    assert!(
        body.contains("\"type\":\"response.output_item.added\""),
        "missing response.output_item.added; body: {body}"
    );
    assert!(
        body.contains("\"delta\":\"Hi\""),
        "missing delta Hi; body: {body}"
    );
    assert!(
        body.contains("\"type\":\"response.completed\""),
        "missing response.completed; body: {body}"
    );
}

#[tokio::test]
#[serial]
async fn unauthorized_without_api_key() {
    let app = spawn_app(fixtures::rules_json()).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/responses"))
        .json(&json!({"model": "gpt-4o", "input": "hi"}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 401);
}
