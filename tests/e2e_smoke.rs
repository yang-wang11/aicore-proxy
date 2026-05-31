mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
#[serial]
async fn full_stack_smoke() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg",
            "type": "message",
            "content": [{"type": "text", "text": "ok"}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();

    // OpenAI path
    let r1 = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);

    // Anthropic path
    let r2 = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "claude-3-5", "max_tokens": 50, "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);

    // Models listing
    let r3 = client
        .get(proxy_url(&app, "/v1/models"))
        .header("Authorization", "Bearer test-key")
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), 200);
}
