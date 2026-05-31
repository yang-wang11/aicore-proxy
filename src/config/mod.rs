pub mod api_keys;

pub use api_keys::ApiKeyPool;

use figment::providers::{Env, Format, Json};
use figment::Figment;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, Deserialize)]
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
    #[serde(
        deserialize_with = "deserialize_api_keys",
        default = "ApiKeyPool::empty"
    )]
    pub api_keys: ApiKeyPool,
}

#[derive(Debug, Clone, Deserialize)]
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
            .merge(Env::raw().only(&[
                "PORT",
                "HOST",
                "LOG_LEVEL",
                "LOG_FORMAT",
                "REQUEST_TIMEOUT_MS",
                "TOTAL_DEADLINE_MS",
                "DEPLOYMENT_CACHE_TTL_MS",
                "TOKEN_SAFETY_BUFFER_MS",
                "AI_CLIENT_TYPE",
                "API_KEYS",
            ]));

        // Binding secret takes highest precedence (overrides env).
        if let Ok(raw) = std::env::var("AICORE_BINDING_SECRET") {
            let parsed: BindingSecret =
                serde_json::from_str(&raw).map_err(|e| ConfigError::BadBinding(e.to_string()))?;
            fig = fig.merge(Json::string(
                &serde_json::to_string(&parsed.into_overlay()).unwrap(),
            ));
        }

        fig.extract::<Config>()
            .map_err(|e| ConfigError::Figment(e.to_string()))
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
#[derive(Debug, Deserialize)]
struct BindingSecret {
    clientid: String,
    clientsecret: String,
    url: String,
    serviceurls: ServiceUrls,
    #[serde(default)]
    resource_group: Option<String>,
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
    Url::parse(&s).map_err(serde::de::Error::custom)
}

fn deserialize_api_keys<'de, D: serde::Deserializer<'de>>(de: D) -> Result<ApiKeyPool, D::Error> {
    let s = String::deserialize(de)?;
    ApiKeyPool::parse(&s).map_err(serde::de::Error::custom)
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid AICORE_BINDING_SECRET JSON: {0}")]
    BadBinding(String),
    #[error("config load failed: {0}")]
    Figment(String),
}
