mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
#[serial]
async fn openai_non_streaming_passes_through() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-1",
            "choices": [{"message": {"role": "assistant", "content": "hi"}}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": [{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "hi");
}

#[tokio::test]
#[serial]
async fn openai_streaming_forwards_chunks() {
    let app = spawn_app(fixtures::rules_json()).await;

    let upstream_sse = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream_sse),
        )
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains(r#""content":"a""#));
    assert!(body.contains("[DONE]"));
}
