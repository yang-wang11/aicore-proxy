//! Shared integration-test scaffolding.

pub mod fixtures;
pub mod sse;

use aicore_proxy::config::Config;
use aicore_proxy::context::Context;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;
use wiremock::MockServer;

pub struct TestApp {
    pub addr: SocketAddr,
    #[allow(dead_code)]
    pub mock: MockServer,
    pub _shutdown: watch::Sender<bool>,
    pub _rules_file: tempfile::NamedTempFile,
}

pub async fn spawn_app(rules_json: &str) -> TestApp {
    let mock = MockServer::start().await;
    fixtures::seed_oauth(&mock).await;
    fixtures::seed_default_catalog(&mock).await;

    let rules_file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(rules_file.path(), rules_json).unwrap();

    // Remove any binding secret that would override our env vars.
    std::env::remove_var("AICORE_BINDING_SECRET");

    // Build Config with mock URLs.
    std::env::set_var("AICORE_AUTH_URL", format!("{}/oauth/token", mock.uri()));
    std::env::set_var("AICORE_BASE_URL", mock.uri());
    std::env::set_var("AICORE_CLIENT_ID", "test-id");
    std::env::set_var("AICORE_CLIENT_SECRET", "test-secret");
    std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
    std::env::set_var(
        "AICORE_OPENAI_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/chat/completions",
    );
    std::env::set_var(
        "AICORE_ANTHROPIC_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/invoke",
    );
    std::env::set_var(
        "AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/invoke-with-response-stream",
    );
    // API_KEYS must be JSON array of key objects.
    std::env::set_var("API_KEYS", r#"[{"key":"test-key","label":"test"}]"#);
    std::env::set_var(
        "MODEL_MAPPER_RULES_PATH",
        rules_file.path().to_str().unwrap(),
    );
    std::env::set_var("PORT", "0"); // satisfy figment; actual bind is manual

    let config = Arc::new(Config::from_env().unwrap());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let (ctx, token_refresher, catalog_refresher) =
        Context::bootstrap(config.clone(), shutdown_rx.clone())
            .await
            .expect("bootstrap");

    tokio::spawn(token_refresher.run(ctx.tokens.clone(), shutdown_rx.clone()));
    tokio::spawn(catalog_refresher.run());

    let app = aicore_proxy::routing::build_router(ctx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    TestApp {
        addr,
        mock,
        _shutdown: shutdown_tx,
        _rules_file: rules_file,
    }
}

pub fn proxy_url(app: &TestApp, path: &str) -> String {
    format!("http://{}{}", app.addr, path)
}
