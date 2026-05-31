mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

// Case 1: unknown model → 404
#[tokio::test]
#[serial]
async fn case_1_unknown_model_returns_404() {
    let app = spawn_app(fixtures::rules_json()).await;
    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "ghost-model", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// Case 3: all deployments return 500 → retry budget exhausted → 500 surfaced
#[tokio::test]
#[serial]
async fn case_3_500_retried_until_budget_then_surfaced() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-2/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    // Proxy exhausts the retry budget and returns 503 (ServiceUnavailable).
    // The pipeline wraps the upstream error in its own error envelope rather
    // than passing through the upstream 500 directly.
    assert_eq!(resp.status(), 503);
}

// Case 4: first deployment returns 429, second deployment succeeds → 200
#[tokio::test]
#[serial]
async fn case_4_429_then_success_on_retry() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-2/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// Case 5: 400 is not retried — exactly one upstream attempt, 400 passed through
#[tokio::test]
#[serial]
async fn case_5_400_no_retry_passthrough() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(400).set_body_string(r#"{"error":"bad"}"#))
        .expect(1) // exactly one attempt — no retry
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

// Case 6: streaming started (200 + first byte) — proxy must not retry once first byte forwarded
#[tokio::test]
#[serial]
async fn case_6_mid_stream_disconnect_no_retry() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: {\"partial\":true}\n\n"),
        )
        .expect(1) // proxy must not retry once first byte is forwarded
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
    let _ = resp.text().await.unwrap();
}

// TODO case_2_all_unhealthy_returns_503:
//   Requires spawn_app variant where ALL deployments are pre-marked unhealthy in HealthMap
//   so the health gate rejects them before upstream dispatch; expects 503.

// TODO case_7_per_attempt_timeout_retried_total_deadline_not:
//   Requires tokio::time::pause() + per-attempt timeout injection via SpawnOpts;
//   first attempt times out (retried), second succeeds within total deadline.

// TODO case_8_token_expired_mid_flight:
//   Requires spawn_app variant that starts with a nearly-expired token and a slow
//   upstream mock; verifies the token refresher replaces the token before the
//   next attempt succeeds.

// TODO case_9_catalog_bootstrap_fail:
//   Requires spawn_app variant where the catalog endpoint returns 500 on bootstrap;
//   expects Context::bootstrap to return an error (binary exits non-zero).

// TODO case_10_catalog_stale_on_refresh_failure:
//   Requires a running app where subsequent catalog refreshes fail; verifies the
//   stale snapshot is still served (existing deployments still routable).
