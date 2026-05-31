mod common;
use common::{fixtures, proxy_url, spawn_app};
use serial_test::serial;

#[tokio::test]
#[serial]
async fn models_lists_catalog_entries() {
    let app = spawn_app(fixtures::rules_json()).await;
    let client = reqwest::Client::new();
    let resp = client
        .get(proxy_url(&app, "/v1/models"))
        .header("Authorization", "Bearer test-key")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"gpt-4o"));
    assert!(ids.contains(&"claude-3-5"));
}
