use aicore_proxy::upstream::{build_http_client, TokenRefresher};
use std::time::{Duration, Instant};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn bootstrap_fetches_initial_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "tok-1",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    let http = build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8).unwrap();
    let auth_url = format!("{}/oauth/token", server.uri());
    let refresher = TokenRefresher::new(
        http,
        url::Url::parse(&auth_url).unwrap(),
        "client-id".into(),
        "client-secret".into(),
        Duration::from_secs(60),
    );
    let snapshot = refresher.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.access_token, "tok-1");
    assert!(snapshot.expires_at > Instant::now());
    assert!(snapshot.expires_at <= Instant::now() + Duration::from_secs(3600));
}

#[tokio::test]
async fn bootstrap_propagates_4xx_as_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad creds"))
        .mount(&server)
        .await;

    let http = build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8).unwrap();
    let auth_url = format!("{}/oauth/token", server.uri());
    let refresher = TokenRefresher::new(
        http,
        url::Url::parse(&auth_url).unwrap(),
        "client-id".into(),
        "wrong".into(),
        Duration::from_secs(60),
    );
    let err = refresher.bootstrap().await.expect_err("must fail");
    // Display MUST NOT leak the upstream body (security contract: see
    // `src/error.rs` — `Error::Internal` Display renders only "internal error").
    // We therefore check Debug (not Display) for the propagated detail.
    let displayed = format!("{err}");
    assert!(
        !displayed.contains("bad creds") && !displayed.contains("401"),
        "Display leaked upstream body/status: {displayed}"
    );
    let debugged = format!("{err:?}");
    assert!(
        debugged.contains("401"),
        "Debug should retain status for diagnostics: {debugged}"
    );
}
