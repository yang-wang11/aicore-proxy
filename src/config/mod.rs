pub mod api_keys;

pub use api_keys::ApiKeyPool;

use figment::providers::{Env, Format, Json};
use figment::Figment;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

#[derive(Clone, Deserialize)]
pub struct Config {
    pub aicore: AicoreConfig,
    #[serde(default = "Defaults::port")]
    pub port: u16,
    #[serde(default = "Defaults::host")]
    pub host: String,
    #[serde(default = "Defaults::log_level")]
    pub log_level: String,
    #[serde(default = "Defaults::log_format")]
    pub log_format: String,
    /// When true, request bodies are logged at `debug!` level (with credential
    /// redaction). Off by default — debug-only knob, not for production.
    #[serde(default)]
    pub log_bodies: bool,
    #[serde(default = "Defaults::request_timeout_ms")]
    pub request_timeout_ms: u64,
    #[serde(default = "Defaults::total_deadline_ms")]
    pub total_deadline_ms: u64,
    #[serde(default = "Defaults::deployment_cache_ttl_ms")]
    pub deployment_cache_ttl_ms: u64,
    #[serde(default = "Defaults::token_safety_buffer_ms")]
    pub token_safety_buffer_ms: u64,
    #[serde(default = "Defaults::ai_client_type")]
    pub ai_client_type: String,
    #[serde(skip, default = "ApiKeyPool::empty")]
    pub api_keys: ApiKeyPool,
    #[serde(default = "Defaults::openai_path_template")]
    pub openai_path_template: String,
    #[serde(default = "Defaults::anthropic_path_template")]
    pub anthropic_path_template: String,
    #[serde(default = "Defaults::anthropic_streaming_path_template")]
    pub anthropic_streaming_path_template: String,
    #[serde(default = "Defaults::ai_resource_group")]
    pub ai_resource_group: String,
    #[serde(default = "Defaults::anthropic_version")]
    pub anthropic_version: String,
    #[serde(default = "Defaults::catalog_refresh_interval_ms")]
    pub catalog_refresh_interval_ms: u64,
    #[serde(default = "Defaults::catalog_refresh_jitter_pct")]
    pub catalog_refresh_jitter_pct: u8,
    #[serde(default = "Defaults::refresh_failure_error_threshold")]
    pub refresh_failure_error_threshold: u32,
    #[serde(default = "Defaults::health_failure_threshold")]
    pub health_failure_threshold: u32,
    #[serde(default = "Defaults::health_cooldown_ms")]
    pub health_cooldown_ms: u64,
    #[serde(default = "Defaults::retry_budget")]
    pub retry_budget: u32,
    #[serde(default = "Defaults::backoff_base_ms")]
    pub backoff_base_ms: u64,
    #[serde(default = "Defaults::backoff_max_ms")]
    pub backoff_max_ms: u64,
    #[serde(default)]
    pub model_mapper_rules_path: String,
}

#[derive(Clone, Deserialize)]
pub struct AicoreConfig {
    #[serde(alias = "AICORE_CLIENT_ID")]
    pub client_id: String,
    #[serde(alias = "AICORE_CLIENT_SECRET")]
    pub client_secret: String,
    #[serde(alias = "AICORE_AUTH_URL", deserialize_with = "deserialize_url")]
    pub auth_url: Url,
    #[serde(alias = "AICORE_BASE_URL", deserialize_with = "deserialize_url")]
    pub base_url: Url,
    #[serde(default = "Defaults::resource_group")]
    pub resource_group: String,
}

impl std::fmt::Debug for AicoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AicoreConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("auth_url", &self.auth_url.as_str())
            .field("base_url", &self.base_url.as_str())
            .field("resource_group", &self.resource_group)
            .finish()
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("aicore", &self.aicore)
            .field("port", &self.port)
            .field("host", &self.host)
            .field("log_level", &self.log_level)
            .field("log_format", &self.log_format)
            .field("api_keys", &"<redacted>")
            .finish_non_exhaustive()
    }
}

pub struct Defaults;

impl Defaults {
    pub fn port() -> u16 {
        3030
    }
    pub fn host() -> String {
        "0.0.0.0".into()
    }
    pub fn log_level() -> String {
        "info".into()
    }
    pub fn log_format() -> String {
        "pretty".into()
    }
    pub fn request_timeout_ms() -> u64 {
        60_000
    }
    pub fn total_deadline_ms() -> u64 {
        90_000
    }
    pub fn deployment_cache_ttl_ms() -> u64 {
        300_000
    }
    pub fn token_safety_buffer_ms() -> u64 {
        60_000
    }
    pub fn ai_client_type() -> String {
        "SAP_AI_Proxy_Rust".into()
    }
    pub fn resource_group() -> String {
        "default".into()
    }
    pub fn openai_path_template() -> String {
        "/v2/inference/deployments/{deployment_id}/chat/completions?api-version=2024-12-01-preview"
            .into()
    }
    pub fn anthropic_path_template() -> String {
        "/v2/inference/deployments/{deployment_id}/invoke".into()
    }
    pub fn anthropic_streaming_path_template() -> String {
        "/v2/inference/deployments/{deployment_id}/invoke-with-response-stream".into()
    }
    pub fn ai_resource_group() -> String {
        "default".into()
    }
    pub fn anthropic_version() -> String {
        "bedrock-2023-05-31".into()
    }
    pub fn catalog_refresh_interval_ms() -> u64 {
        300_000
    }
    pub fn catalog_refresh_jitter_pct() -> u8 {
        10
    }
    pub fn refresh_failure_error_threshold() -> u32 {
        3
    }
    pub fn health_failure_threshold() -> u32 {
        3
    }
    pub fn health_cooldown_ms() -> u64 {
        30_000
    }
    pub fn retry_budget() -> u32 {
        3
    }
    pub fn backoff_base_ms() -> u64 {
        100
    }
    pub fn backoff_max_ms() -> u64 {
        5_000
    }
}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        // figment provider precedence: highest wins last.
        // We layer: defaults (none — handled via serde), then env, then binding.
        let mut fig = Figment::new()
            // Individual env vars: AICORE_CLIENT_ID etc. Lowercased & nested under `aicore.`.
            .merge(
                Env::raw()
                    .only(&[
                        "AICORE_CLIENT_ID",
                        "AICORE_CLIENT_SECRET",
                        "AICORE_AUTH_URL",
                        "AICORE_BASE_URL",
                        "AICORE_RESOURCE_GROUP",
                    ])
                    .map(|key| match key.as_str() {
                        "AICORE_CLIENT_ID" => "aicore.client_id".into(),
                        "AICORE_CLIENT_SECRET" => "aicore.client_secret".into(),
                        "AICORE_AUTH_URL" => "aicore.auth_url".into(),
                        "AICORE_BASE_URL" => "aicore.base_url".into(),
                        "AICORE_RESOURCE_GROUP" => "aicore.resource_group".into(),
                        other => other.into(),
                    }),
            )
            // Top-level scalars
            .merge(
                Env::raw()
                    .only(&[
                        "PORT",
                        "HOST",
                        "LOG_LEVEL",
                        "LOG_FORMAT",
                        "LOG_BODIES",
                        "REQUEST_TIMEOUT_MS",
                        "TOTAL_DEADLINE_MS",
                        "DEPLOYMENT_CACHE_TTL_MS",
                        "TOKEN_SAFETY_BUFFER_MS",
                        "AI_CLIENT_TYPE",
                        // NOTE: API_KEYS is intentionally excluded here —
                        // figment's Env provider coerces values starting with
                        // `[` into a sequence. It is read directly from the
                        // environment after extraction (see below).
                        "AICORE_OPENAI_PATH_TEMPLATE",
                        "AICORE_ANTHROPIC_PATH_TEMPLATE",
                        "AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE",
                        "AICORE_AI_RESOURCE_GROUP",
                        "AICORE_ANTHROPIC_VERSION",
                        "CATALOG_REFRESH_INTERVAL_MS",
                        "CATALOG_REFRESH_JITTER_PCT",
                        "REFRESH_FAILURE_ERROR_THRESHOLD",
                        "HEALTH_FAILURE_THRESHOLD",
                        "HEALTH_COOLDOWN_MS",
                        "RETRY_BUDGET",
                        "BACKOFF_BASE_MS",
                        "BACKOFF_MAX_MS",
                        "MODEL_MAPPER_RULES_PATH",
                    ])
                    .map(|key| match key.as_str() {
                        "AICORE_OPENAI_PATH_TEMPLATE" => "openai_path_template".into(),
                        "AICORE_ANTHROPIC_PATH_TEMPLATE" => "anthropic_path_template".into(),
                        "AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE" => {
                            "anthropic_streaming_path_template".into()
                        }
                        "AICORE_AI_RESOURCE_GROUP" => "ai_resource_group".into(),
                        "AICORE_ANTHROPIC_VERSION" => "anthropic_version".into(),
                        other => other.to_lowercase().into(),
                    }),
            );

        // API_KEYS is read directly from the environment AFTER figment
        // extraction. Routing it through figment is fragile because its Env
        // provider (and `Value::from(String)`) auto-coerce leading `[` into a
        // sequence, which conflicts with our string-then-JSON-parse contract.
        // Reading the env var here keeps the parse path simple and explicit.

        // Binding secret takes highest precedence (overrides env).
        if let Ok(raw) = std::env::var("AICORE_BINDING_SECRET") {
            let parsed: BindingSecret =
                serde_json::from_str(&raw).map_err(|e| ConfigError::BadBinding(e.to_string()))?;
            fig = fig.merge(Json::string(
                &serde_json::to_string(&parsed.into_overlay()).unwrap(),
            ));
        }

        let mut cfg = fig
            .extract::<Config>()
            .map_err(|e| ConfigError::Figment(e.to_string()))?;

        if let Ok(raw) = std::env::var("API_KEYS") {
            cfg.api_keys = ApiKeyPool::parse(&raw)
                .map_err(|e| ConfigError::Figment(format!("API_KEYS: {e}")))?;
        }

        // MODEL_MAPPER_RULES_PATH is now optional. When unset/empty, the
        // mapper runs in identity mode: client `model` strings are treated
        // as deployment IDs and resolved against the live catalog directly.
        // Setting a path opens up legacy_upgrades + fallbacks rules.

        Ok(cfg)
    }

    /// Alias for [`Config::load`] — used by tests and callers that prefer the
    /// `from_env` naming convention.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::load()
    }

    /// Build a minimal Config for tests. All fields are populated with
    /// sensible stubs; no real network credentials are required.
    #[cfg(feature = "test-helpers")]
    pub fn test_default() -> Self {
        Self {
            aicore: AicoreConfig {
                client_id: "test-client-id".into(),
                client_secret: "test-client-secret".into(),
                auth_url: url::Url::parse("https://auth.test.invalid/oauth/token").unwrap(),
                base_url: url::Url::parse("https://api.test.invalid").unwrap(),
                resource_group: Defaults::resource_group(),
            },
            port: Defaults::port(),
            host: Defaults::host(),
            log_level: Defaults::log_level(),
            log_format: Defaults::log_format(),
            log_bodies: false,
            request_timeout_ms: Defaults::request_timeout_ms(),
            total_deadline_ms: Defaults::total_deadline_ms(),
            deployment_cache_ttl_ms: Defaults::deployment_cache_ttl_ms(),
            token_safety_buffer_ms: Defaults::token_safety_buffer_ms(),
            ai_client_type: Defaults::ai_client_type(),
            api_keys: ApiKeyPool::empty(),
            openai_path_template: Defaults::openai_path_template(),
            anthropic_path_template: Defaults::anthropic_path_template(),
            anthropic_streaming_path_template: Defaults::anthropic_streaming_path_template(),
            ai_resource_group: Defaults::ai_resource_group(),
            anthropic_version: Defaults::anthropic_version(),
            catalog_refresh_interval_ms: Defaults::catalog_refresh_interval_ms(),
            catalog_refresh_jitter_pct: Defaults::catalog_refresh_jitter_pct(),
            refresh_failure_error_threshold: Defaults::refresh_failure_error_threshold(),
            health_failure_threshold: Defaults::health_failure_threshold(),
            health_cooldown_ms: Defaults::health_cooldown_ms(),
            retry_budget: Defaults::retry_budget(),
            backoff_base_ms: Defaults::backoff_base_ms(),
            backoff_max_ms: Defaults::backoff_max_ms(),
            model_mapper_rules_path: String::new(),
        }
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms)
    }

    pub fn total_deadline(&self) -> Duration {
        Duration::from_millis(self.total_deadline_ms)
    }
}

/// JSON shape of `AICORE_BINDING_SECRET` — the Cloud Foundry / K8s service
/// binding format. We translate it to our internal nesting.
#[derive(Deserialize)]
struct BindingSecret {
    clientid: String,
    clientsecret: String,
    url: String,
    serviceurls: ServiceUrls,
    #[serde(default)]
    resource_group: Option<String>,
}

impl std::fmt::Debug for BindingSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BindingSecret")
            .field("clientid", &self.clientid)
            .field("clientsecret", &"<redacted>")
            .field("url", &self.url)
            .field("serviceurls", &self.serviceurls)
            .field("resource_group", &self.resource_group)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct ServiceUrls {
    #[serde(rename = "AI_API_URL")]
    ai_api_url: String,
}

impl BindingSecret {
    fn into_overlay(self) -> serde_json::Value {
        let mut aicore = serde_json::json!({
            "client_id": self.clientid,
            "client_secret": self.clientsecret,
            "auth_url": format!("{}/oauth/token", self.url.trim_end_matches('/')),
            "base_url": self.serviceurls.ai_api_url,
        });
        if let Some(rg) = self.resource_group {
            aicore["resource_group"] = serde_json::Value::String(rg);
        }
        serde_json::json!({ "aicore": aicore })
    }
}

fn deserialize_url<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Url, D::Error> {
    let s = String::deserialize(de)?;
    let url = Url::parse(&s).map_err(serde::de::Error::custom)?;
    // Require https for SAP AI Core endpoints — except for localhost loopback,
    // which is permitted for tests and local fakes.
    let scheme = url.scheme();
    let is_loopback = match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
        Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
        None => false,
    };
    if scheme != "https" && !(scheme == "http" && is_loopback) {
        // NOTE: do not include host/URL in the error message — these flow into
        // `ConfigError::Figment` and then into startup logs; URLs may carry
        // tenant identifiers that should not appear in operator logs.
        return Err(serde::de::Error::custom(format!(
            "URL must use https (got scheme '{scheme}')"
        )));
    }
    Ok(url)
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid AICORE_BINDING_SECRET JSON: {0}")]
    BadBinding(String),
    #[error("config load failed: {0}")]
    Figment(String),
    #[error("required environment variable {0} is not set")]
    Missing(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serialize access to process-wide env vars so parallel test threads
    /// don't interfere with each other.
    fn lock_env() -> std::sync::MutexGuard<'static, ()> {
        use std::sync::{Mutex, OnceLock};
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let lock = LOCK.get_or_init(|| Mutex::new(()));
        lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn openai_default_template_carries_api_version() {
        assert_eq!(
            Defaults::openai_path_template(),
            "/v2/inference/deployments/{deployment_id}/chat/completions?api-version=2024-12-01-preview"
        );
    }

    #[test]
    fn config_loads_tranche_b_env_vars() {
        let _guard = lock_env();
        std::env::set_var(
            "AICORE_OPENAI_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/chat/completions",
        );
        std::env::set_var(
            "AICORE_ANTHROPIC_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/invoke",
        );
        std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
        std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/rules.json");
        // Re-load all required vars from Tranche A as well
        std::env::set_var("AICORE_AUTH_URL", "https://auth.example/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "https://api.example");
        std::env::set_var("AICORE_CLIENT_ID", "id");
        std::env::set_var("AICORE_CLIENT_SECRET", "secret");
        // Set total_deadline_ms explicitly — plan asserts 120_000 for this field
        std::env::set_var("TOTAL_DEADLINE_MS", "120000");
        // API_KEYS is optional (defaults to empty pool) — omit to test that path
        std::env::remove_var("API_KEYS");
        std::env::remove_var("AICORE_BINDING_SECRET");

        let cfg = Config::from_env().expect("load");
        assert_eq!(
            cfg.openai_path_template,
            "/v2/inference/deployments/{deployment_id}/chat/completions"
        );
        assert_eq!(
            cfg.anthropic_path_template,
            "/v2/inference/deployments/{deployment_id}/invoke"
        );
        assert_eq!(cfg.ai_resource_group, "default");
        assert_eq!(cfg.anthropic_version, "bedrock-2023-05-31"); // default
        assert_eq!(cfg.catalog_refresh_interval_ms, 300_000); // default
        assert_eq!(cfg.catalog_refresh_jitter_pct, 10); // default
        assert_eq!(cfg.refresh_failure_error_threshold, 3);
        assert_eq!(cfg.health_failure_threshold, 3);
        assert_eq!(cfg.health_cooldown_ms, 30_000);
        assert_eq!(cfg.retry_budget, 3);
        assert_eq!(cfg.request_timeout_ms, 60_000);
        assert_eq!(cfg.total_deadline_ms, 120_000);
        assert_eq!(cfg.backoff_base_ms, 100);
        assert_eq!(cfg.backoff_max_ms, 5_000);
        assert_eq!(cfg.model_mapper_rules_path, "/tmp/rules.json");
    }

    #[test]
    fn anthropic_streaming_default_uses_response_stream_suffix() {
        assert_eq!(
            Defaults::anthropic_streaming_path_template(),
            "/v2/inference/deployments/{deployment_id}/invoke-with-response-stream"
        );
    }

    #[test]
    fn config_loads_anthropic_streaming_template_override() {
        let _guard = lock_env();
        std::env::set_var("AICORE_AUTH_URL", "https://auth.example/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "https://api.example");
        std::env::set_var("AICORE_CLIENT_ID", "id");
        std::env::set_var("AICORE_CLIENT_SECRET", "secret");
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
            "/custom/stream/{deployment_id}",
        );
        std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
        std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/rules.json");
        std::env::remove_var("API_KEYS");
        std::env::remove_var("AICORE_BINDING_SECRET");

        let cfg = Config::from_env().expect("load");
        assert_eq!(
            cfg.anthropic_streaming_path_template,
            "/custom/stream/{deployment_id}"
        );
    }

    #[test]
    fn missing_model_mapper_rules_path_loads_with_empty_string() {
        // MODEL_MAPPER_RULES_PATH is optional; absence drops mapper into
        // identity mode (handled in Context::new). Config::load itself
        // must accept the unset case without erroring.
        let _guard = lock_env();
        std::env::set_var("AICORE_AUTH_URL", "https://auth.example/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "https://api.example");
        std::env::set_var("AICORE_CLIENT_ID", "id");
        std::env::set_var("AICORE_CLIENT_SECRET", "secret");
        std::env::set_var(
            "AICORE_OPENAI_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/chat/completions",
        );
        std::env::set_var(
            "AICORE_ANTHROPIC_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/invoke",
        );
        std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
        std::env::remove_var("API_KEYS");
        std::env::remove_var("AICORE_BINDING_SECRET");
        std::env::remove_var("MODEL_MAPPER_RULES_PATH");

        let cfg = Config::load().expect("config should load with no rules path");
        assert!(cfg.model_mapper_rules_path.is_empty());
    }

    fn set_required_env() {
        std::env::set_var("AICORE_CLIENT_ID", "id");
        std::env::set_var("AICORE_CLIENT_SECRET", "secret");
        std::env::set_var(
            "AICORE_OPENAI_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/chat/completions",
        );
        std::env::set_var(
            "AICORE_ANTHROPIC_PATH_TEMPLATE",
            "/v2/inference/deployments/{deployment_id}/invoke",
        );
        std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
        std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/rules.json");
        std::env::remove_var("API_KEYS");
        std::env::remove_var("AICORE_BINDING_SECRET");
    }

    #[test]
    fn rejects_http_for_remote_host() {
        let _guard = lock_env();
        set_required_env();
        std::env::set_var("AICORE_AUTH_URL", "http://auth.example/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "https://api.example");
        match Config::load() {
            Err(ConfigError::Figment(_)) => {}
            other => panic!("expected Figment scheme rejection, got {:?}", other),
        }
    }

    #[test]
    fn allows_http_for_localhost() {
        let _guard = lock_env();
        set_required_env();
        std::env::set_var("AICORE_AUTH_URL", "http://localhost:8080/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "http://127.0.0.1:9090");
        let cfg = Config::load().expect("localhost http allowed");
        assert_eq!(cfg.aicore.auth_url.scheme(), "http");
        assert_eq!(cfg.aicore.base_url.scheme(), "http");
    }

    #[test]
    fn allows_http_for_ipv6_loopback() {
        let _guard = lock_env();
        set_required_env();
        std::env::set_var("AICORE_AUTH_URL", "http://[::1]:8080/oauth/token");
        std::env::set_var("AICORE_BASE_URL", "http://[::1]:9090");
        let cfg = Config::load().expect("ipv6 loopback http allowed");
        assert_eq!(cfg.aicore.auth_url.scheme(), "http");
        assert_eq!(cfg.aicore.base_url.scheme(), "http");
    }

    #[test]
    fn url_rejection_message_does_not_include_host() {
        // Tenant info can live in URLs — error messages must not echo them
        // because they propagate into startup logs.
        let _guard = lock_env();
        set_required_env();
        std::env::set_var(
            "AICORE_AUTH_URL",
            "http://tenant-secret-abc.example/oauth/token",
        );
        std::env::set_var("AICORE_BASE_URL", "https://api.example");
        match Config::load() {
            Err(ConfigError::Figment(msg)) => {
                assert!(
                    !msg.contains("tenant-secret-abc"),
                    "rejection message leaked host: {msg}"
                );
            }
            other => panic!("expected Figment scheme rejection, got {other:?}"),
        }
    }

    #[test]
    fn debug_redacts_client_secret() {
        let cfg = AicoreConfig {
            client_id: "id-public".into(),
            client_secret: "super-secret-value".into(),
            auth_url: url::Url::parse("https://auth.example/oauth/token").unwrap(),
            base_url: url::Url::parse("https://api.example").unwrap(),
            resource_group: "default".into(),
        };
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("<redacted>"), "debug missing redaction: {dbg}");
        assert!(
            !dbg.contains("super-secret-value"),
            "debug leaked secret: {dbg}"
        );
        assert!(dbg.contains("id-public"), "debug should keep client_id");
    }

    #[test]
    fn debug_redacts_binding_secret() {
        let bs = BindingSecret {
            clientid: "id-public".into(),
            clientsecret: "binding-secret-value".into(),
            url: "https://auth.example".into(),
            serviceurls: ServiceUrls {
                ai_api_url: "https://api.example".into(),
            },
            resource_group: None,
        };
        let dbg = format!("{bs:?}");
        assert!(
            !dbg.contains("binding-secret-value"),
            "debug leaked binding secret: {dbg}"
        );
        assert!(dbg.contains("<redacted>"));
    }

    #[cfg(feature = "test-helpers")]
    #[test]
    fn debug_redacts_config_api_keys_field() {
        let mut cfg = Config::test_default();
        cfg.api_keys = ApiKeyPool::parse(r#"[{"key":"sk-LEAK","label":"l1"}]"#).unwrap();
        let dbg = format!("{cfg:?}");
        assert!(
            !dbg.contains("sk-LEAK"),
            "config debug leaked api key: {dbg}"
        );
        // The aicore field embeds AicoreConfig — its client_secret must also
        // not appear via Config's transitive Debug.
        assert!(
            !dbg.contains("test-client-secret"),
            "config debug leaked aicore secret: {dbg}"
        );
    }
}
