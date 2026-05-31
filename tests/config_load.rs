use aicore_proxy::config::{ApiKeyPool, Config};

#[test]
fn loads_from_individual_env_vars() {
    let _guard = lock_env();
    std::env::set_var("AICORE_CLIENT_ID", "client-from-env");
    std::env::set_var("AICORE_CLIENT_SECRET", "secret-from-env");
    std::env::set_var("AICORE_AUTH_URL", "https://auth.example.com/oauth/token");
    std::env::set_var("AICORE_BASE_URL", "https://api.example.com");
    std::env::set_var("API_KEYS", r#"[{"key":"sk-test","label":"test"}]"#);
    std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/test-rules.json");
    std::env::remove_var("AICORE_BINDING_SECRET");

    let cfg = Config::load().expect("config load");

    assert_eq!(cfg.aicore.client_id, "client-from-env");
    assert_eq!(cfg.aicore.client_secret, "secret-from-env");
    assert_eq!(cfg.aicore.base_url.as_str(), "https://api.example.com/");
    assert_eq!(cfg.port, 3030);
    assert_eq!(cfg.request_timeout_ms, 60_000);
    assert_eq!(cfg.api_keys.len(), 1);
}

#[test]
fn binding_secret_overrides_individual_env_vars() {
    let _guard = lock_env();
    std::env::set_var("AICORE_CLIENT_ID", "from-env");
    std::env::set_var(
        "AICORE_BINDING_SECRET",
        r#"{"clientid":"from-binding","clientsecret":"binding-secret","url":"https://b-auth.example.com","serviceurls":{"AI_API_URL":"https://b-api.example.com"}}"#,
    );
    std::env::set_var("API_KEYS", r#"[{"key":"sk-test"}]"#);
    std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/test-rules.json");

    let cfg = Config::load().expect("config load");

    assert_eq!(cfg.aicore.client_id, "from-binding");
    assert_eq!(cfg.aicore.client_secret, "binding-secret");
    assert_eq!(cfg.aicore.base_url.as_str(), "https://b-api.example.com/");
}

#[test]
fn parses_api_key_pool() {
    let raw = r#"[{"key":"sk-a","label":"alpha"},{"key":"sk-b"}]"#;
    let pool = ApiKeyPool::parse(raw).expect("parse");
    assert_eq!(pool.len(), 2);
    assert!(pool.contains("sk-a"));
    assert!(pool.contains("sk-b"));
    assert!(!pool.contains("sk-missing"));
}

// Tests touch process env vars; serialize them to avoid races with
// `cargo test`'s default parallelism.
fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    use std::sync::{Mutex, OnceLock};
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| Mutex::new(()));
    let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    // Clear known env vars we touch to keep tests independent.
    for k in [
        "AICORE_CLIENT_ID",
        "AICORE_CLIENT_SECRET",
        "AICORE_AUTH_URL",
        "AICORE_BASE_URL",
        "AICORE_BINDING_SECRET",
        "API_KEYS",
        "MODEL_MAPPER_RULES_PATH",
    ] {
        std::env::remove_var(k);
    }
    guard
}
