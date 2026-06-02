# aicore-proxy Tranche A — Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stand up the Rust binary skeleton: config loading, multi-form API-key auth, OAuth2 token refresher, axum server with `/health`, and the `AppState` shape that downstream tranches will hang routes off.

**Architecture:** Single Rust binary using axum + tokio + reqwest. Config loaded via `figment` (binding-secret > env vars > defaults). Auth as a tower middleware accepting three header forms (`Authorization: Bearer`, `x-api-key`, `anthropic-auth-token`). OAuth tokens cached in `arc_swap::ArcSwap<TokenSnapshot>` with a background refresher. Errors centralized in a `thiserror` enum with route-aware `IntoResponse`. No routes beyond `/health` in this tranche — those come in Tranche B.

**Tech Stack:** Rust 2021, axum 0.7, tokio 1.x, reqwest 0.12 (rustls), tower-http 0.5, tracing 0.1, tracing-subscriber 0.3, thiserror 1, serde 1, serde_json 1, figment 0.10, arc_swap 1, dotenvy 0.15.

**Reference spec:** `docs/specs/2026-05-31-aicore-proxy-rust-design.md` — sections §1–§3, §6, §3.6.1, §3.7, §3.8.

---

## File Structure

Files created in this tranche:

| Path | Responsibility |
|---|---|
| `Cargo.toml` | Package manifest, deps |
| `Cargo.lock` | Generated |
| `.env.example` | Documented env var reference |
| `.gitignore` | Standard Rust + `.env` |
| `rust-toolchain.toml` | Pin stable toolchain |
| `src/main.rs` | Entry: dotenv, tracing init, build state, axum::serve |
| `src/lib.rs` | Re-exports for integration tests |
| `src/config/mod.rs` | `Config` struct, figment loader |
| `src/config/api_keys.rs` | `API_KEYS` JSON parser + `ApiKeyPool` |
| `src/error.rs` | `Error` enum, `ApiFlavor`, `IntoResponse` |
| `src/auth/mod.rs` | `AuthLayer` tower middleware |
| `src/auth/timing_safe.rs` | Constant-time string compare |
| `src/upstream/mod.rs` | `reqwest::Client` builder |
| `src/upstream/token.rs` | `TokenSnapshot`, `TokenRefresher` |
| `src/state.rs` | `AppState` struct |
| `src/routing/mod.rs` | `Router::new()` builder, `/health` |
| `tests/health.rs` | End-to-end smoke test |

Type names locked across tasks (these are referenced by later tasks — keep them consistent):
- `Config`, `Defaults`, `ApiKeyPool`
- `Error`, `ApiFlavor::{OpenAI, Anthropic}`
- `AuthLayer`, `AuthFailure::{Missing, Invalid}`
- `TokenSnapshot { access_token: String, expires_at: Instant }`, `TokenRefresher`
- `AppState`

---

## Task 1: Cargo manifest + toolchain + project skeleton

**Files:**
- Create: `Cargo.toml`
- Create: `Cargo.lock` (generated)
- Create: `rust-toolchain.toml`
- Create: `.gitignore`
- Create: `src/main.rs` (placeholder)
- Create: `src/lib.rs` (placeholder)

- [ ] **Step 1: Initialize git repo**

```bash
cd /Users/I321482/go/src/github.com/yang-wang11/aicore-proxy
git init
git config user.email "yang.wang11@sap.com"
git config user.name "Yang Wang"
```

Expected: `Initialized empty Git repository`

- [ ] **Step 2: Create `rust-toolchain.toml`**

```toml
[toolchain]
channel = "1.83"
components = ["rustfmt", "clippy"]
```

- [ ] **Step 3: Create `.gitignore`**

```gitignore
/target
**/*.rs.bk
.env
.env.local
*.swp
.DS_Store
```

- [ ] **Step 4: Create `Cargo.toml`**

```toml
[package]
name = "aicore-proxy"
version = "0.1.0"
edition = "2021"
rust-version = "1.83"

[lib]
name = "aicore_proxy"
path = "src/lib.rs"

[[bin]]
name = "aicore-proxy"
path = "src/main.rs"

[dependencies]
axum = { version = "0.7", features = ["macros", "tokio", "http2"] }
tokio = { version = "1.40", features = ["full"] }
tower = "0.5"
tower-http = { version = "0.6", features = ["trace", "cors", "limit"] }
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json", "stream", "http2"] }
serde = { version = "1.0", features = ["derive"] }
serde_json = { version = "1.0", features = ["raw_value"] }
thiserror = "1.0"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json", "fmt"] }
arc-swap = "1.7"
figment = { version = "0.10", features = ["env", "json"] }
dotenvy = "0.15"
http = "1.1"
bytes = "1.7"
futures = "0.3"
subtle = "2.6"
url = "2.5"

[dev-dependencies]
wiremock = "0.6"
tokio = { version = "1.40", features = ["macros", "rt-multi-thread", "test-util"] }
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json"] }
serde_json = "1.0"
insta = { version = "1.40", features = ["json"] }

[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
```

- [ ] **Step 5: Create `src/main.rs` placeholder**

```rust
fn main() {
    println!("aicore-proxy: skeleton");
}
```

- [ ] **Step 6: Create `src/lib.rs` placeholder**

```rust
//! aicore-proxy library root. Re-exports for integration tests.
```

- [ ] **Step 7: Verify build**

Run: `cargo build`
Expected: compiles cleanly, produces `target/debug/aicore-proxy`. First build will take 1–3 min while downloading deps.

- [ ] **Step 8: Commit**

```bash
git add Cargo.toml Cargo.lock rust-toolchain.toml .gitignore src/main.rs src/lib.rs
git commit -m "chore: initialize Rust crate skeleton"
```

---

## Task 2: Error enum + ApiFlavor with route-aware IntoResponse

**Files:**
- Create: `src/error.rs`
- Modify: `src/lib.rs` (add `pub mod error;`)
- Test: `tests/error_envelope.rs`

- [ ] **Step 1: Write the failing test `tests/error_envelope.rs`**

```rust
use aicore_proxy::error::{ApiFlavor, Error};
use axum::response::IntoResponse;
use http::StatusCode;

#[tokio::test]
async fn openai_flavor_renders_openai_envelope() {
    let err = Error::BadRequest {
        message: "missing field 'model'".into(),
        flavor: ApiFlavor::OpenAI,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body_bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert_eq!(body["error"]["message"], "missing field 'model'");
}

#[tokio::test]
async fn anthropic_flavor_renders_anthropic_envelope() {
    let err = Error::BadRequest {
        message: "invalid messages array".into(),
        flavor: ApiFlavor::Anthropic,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body_bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert_eq!(body["error"]["message"], "invalid messages array");
}

#[tokio::test]
async fn auth_failure_renders_401_with_correct_envelope() {
    let err = Error::Auth {
        kind: aicore_proxy::error::AuthFailure::Missing,
        flavor: ApiFlavor::OpenAI,
    };
    let resp = err.into_response();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
```

- [ ] **Step 2: Run test — expect compile failure**

Run: `cargo test --test error_envelope`
Expected: FAIL — `error[E0432]: unresolved import aicore_proxy::error`.

- [ ] **Step 3: Implement `src/error.rs`**

```rust
use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use serde_json::json;
use std::time::Duration;
use thiserror::Error;

/// Selects which error envelope shape to render in the HTTP response.
/// OpenAI: `{"error": {"type": "...", "message": "..."}}`
/// Anthropic: `{"type": "error", "error": {"type": "...", "message": "..."}}`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFlavor {
    OpenAI,
    Anthropic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    Missing,
    Invalid,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("config error: {0}")]
    Config(String),

    #[error("auth failure: {kind:?}")]
    Auth { kind: AuthFailure, flavor: ApiFlavor },

    #[error("model not found: {0}")]
    ModelNotFound(String),

    #[error("upstream error: status={status}")]
    Upstream {
        status: StatusCode,
        body: bytes::Bytes,
        flavor: ApiFlavor,
    },

    #[error("transform error: {0}")]
    Transform(String),

    #[error("timeout after {0:?}")]
    Timeout(Duration),

    #[error("bad request: {message}")]
    BadRequest { message: String, flavor: ApiFlavor },

    #[error("internal: {0}")]
    Internal(String),
}

impl Error {
    fn flavor(&self) -> ApiFlavor {
        match self {
            Error::Auth { flavor, .. } | Error::Upstream { flavor, .. } | Error::BadRequest { flavor, .. } => *flavor,
            // Errors not associated with a route default to OpenAI flavor.
            _ => ApiFlavor::OpenAI,
        }
    }

    fn http_status(&self) -> StatusCode {
        match self {
            Error::Auth { .. } => StatusCode::UNAUTHORIZED,
            Error::ModelNotFound(_) => StatusCode::NOT_FOUND,
            Error::BadRequest { .. } => StatusCode::BAD_REQUEST,
            Error::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            Error::Upstream { status, .. } => *status,
            Error::Config(_) | Error::Transform(_) | Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_type_str(&self) -> &'static str {
        match self {
            Error::Auth { .. } => "authentication_error",
            Error::ModelNotFound(_) => "not_found_error",
            Error::BadRequest { .. } => "invalid_request_error",
            Error::Timeout(_) => "timeout_error",
            Error::Upstream { .. } => "api_error",
            Error::Config(_) | Error::Transform(_) | Error::Internal(_) => "api_error",
        }
    }

    fn user_message(&self) -> String {
        match self {
            Error::Auth { kind: AuthFailure::Missing, .. } => "missing API key".into(),
            Error::Auth { kind: AuthFailure::Invalid, .. } => "invalid API key".into(),
            Error::ModelNotFound(m) => format!("model not found: {m}"),
            Error::BadRequest { message, .. } => message.clone(),
            Error::Timeout(d) => format!("upstream timeout after {:?}", d),
            Error::Upstream { status, .. } => format!("upstream returned {}", status.as_u16()),
            Error::Config(s) | Error::Transform(s) | Error::Internal(s) => s.clone(),
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.http_status();
        let err_type = self.error_type_str();
        let message = self.user_message();
        let body = match self.flavor() {
            ApiFlavor::OpenAI => json!({
                "error": { "type": err_type, "message": message }
            }),
            ApiFlavor::Anthropic => json!({
                "type": "error",
                "error": { "type": err_type, "message": message }
            }),
        };
        (status, Json(body)).into_response()
    }
}
```

- [ ] **Step 4: Wire module into `src/lib.rs`**

```rust
//! aicore-proxy library root. Re-exports for integration tests.

pub mod error;
```

- [ ] **Step 5: Run test — expect pass**

Run: `cargo test --test error_envelope`
Expected: 3 passed.

- [ ] **Step 6: Commit**

```bash
git add src/error.rs src/lib.rs tests/error_envelope.rs
git commit -m "feat(error): add Error enum with route-aware IntoResponse"
```

---

## Task 3: Config + figment loader (binding-secret > env > defaults)

**Files:**
- Create: `src/config/mod.rs`
- Create: `src/config/api_keys.rs`
- Modify: `src/lib.rs`
- Test: `tests/config_load.rs`

- [ ] **Step 1: Write the failing test `tests/config_load.rs`**

```rust
use aicore_proxy::config::{Config, ApiKeyPool};

#[test]
fn loads_from_individual_env_vars() {
    let _guard = lock_env();
    std::env::set_var("AICORE_CLIENT_ID", "client-from-env");
    std::env::set_var("AICORE_CLIENT_SECRET", "secret-from-env");
    std::env::set_var("AICORE_AUTH_URL", "https://auth.example.com/oauth/token");
    std::env::set_var("AICORE_BASE_URL", "https://api.example.com");
    std::env::set_var("API_KEYS", r#"[{"key":"sk-test","label":"test"}]"#);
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
    ] {
        std::env::remove_var(k);
    }
    guard
}
```

- [ ] **Step 2: Run test — expect compile failure**

Run: `cargo test --test config_load`
Expected: FAIL with `unresolved import aicore_proxy::config`.

- [ ] **Step 3: Implement `src/config/api_keys.rs`**

```rust
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct ApiKeyEntry {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ApiKeyPool {
    keys: Vec<ApiKeyEntry>,
}

impl ApiKeyPool {
    pub fn parse(raw: &str) -> Result<Self, serde_json::Error> {
        let keys: Vec<ApiKeyEntry> = serde_json::from_str(raw)?;
        Ok(Self { keys })
    }

    pub fn empty() -> Self {
        Self { keys: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn contains(&self, candidate: &str) -> bool {
        // Constant-time compare lives in `auth::timing_safe`; this method is
        // for tests / non-auth lookups only. Auth path uses `iter_keys`.
        self.keys.iter().any(|e| e.key == candidate)
    }

    pub fn iter_keys(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|e| e.key.as_str())
    }
}
```

- [ ] **Step 4: Implement `src/config/mod.rs`**

```rust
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
    #[serde(deserialize_with = "deserialize_api_keys", default = "ApiKeyPool::empty")]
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
    pub fn port() -> u16 { 3030 }
    pub fn host() -> String { "0.0.0.0".into() }
    pub fn log_level() -> String { "info".into() }
    pub fn log_format() -> String { "pretty".into() }
    pub fn request_timeout_ms() -> u64 { 60_000 }
    pub fn total_deadline_ms() -> u64 { 90_000 }
    pub fn deployment_cache_ttl_ms() -> u64 { 300_000 }
    pub fn token_safety_buffer_ms() -> u64 { 60_000 }
    pub fn ai_client_type() -> String { "SAP_AI_Proxy_Rust".into() }
    pub fn resource_group() -> String { "default".into() }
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
                "PORT", "HOST", "LOG_LEVEL", "LOG_FORMAT", "REQUEST_TIMEOUT_MS",
                "TOTAL_DEADLINE_MS", "DEPLOYMENT_CACHE_TTL_MS", "TOKEN_SAFETY_BUFFER_MS",
                "AI_CLIENT_TYPE", "API_KEYS",
            ]));

        // Binding secret takes highest precedence (overrides env).
        if let Ok(raw) = std::env::var("AICORE_BINDING_SECRET") {
            let parsed: BindingSecret =
                serde_json::from_str(&raw).map_err(|e| ConfigError::BadBinding(e.to_string()))?;
            fig = fig.merge(Json::string(&serde_json::to_string(&parsed.into_overlay()).unwrap()));
        }

        fig.extract::<Config>().map_err(|e| ConfigError::Figment(e.to_string()))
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
            "base_url": self.ai_api_url,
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
```

- [ ] **Step 5: Wire into `src/lib.rs`**

```rust
//! aicore-proxy library root. Re-exports for integration tests.

pub mod config;
pub mod error;
```

- [ ] **Step 6: Run test — expect pass**

Run: `cargo test --test config_load`
Expected: 3 passed.

- [ ] **Step 7: Commit**

```bash
git add src/config tests/config_load.rs src/lib.rs
git commit -m "feat(config): add Config struct with figment loader (binding > env > defaults)"
```

---

## Task 4: Timing-safe API key compare + AuthLayer middleware

**Files:**
- Create: `src/auth/timing_safe.rs`
- Create: `src/auth/mod.rs`
- Modify: `src/lib.rs`
- Test: `tests/auth_layer.rs`

- [ ] **Step 1: Write the failing test `tests/auth_layer.rs`**

```rust
use aicore_proxy::auth::AuthLayer;
use aicore_proxy::config::ApiKeyPool;
use axum::routing::get;
use axum::Router;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn build_app(pool: ApiKeyPool) -> Router {
    Router::new()
        .route("/protected", get(|| async { "ok" }))
        .layer(AuthLayer::new(pool))
}

fn make_pool() -> ApiKeyPool {
    ApiKeyPool::parse(r#"[{"key":"sk-good"}]"#).unwrap()
}

#[tokio::test]
async fn rejects_missing_credentials() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(Request::builder().uri("/protected").body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn accepts_authorization_bearer() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("authorization", "Bearer sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn accepts_x_api_key() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("x-api-key", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn accepts_anthropic_auth_token() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("anthropic-auth-token", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn precedence_uses_highest_present_header_only() {
    // Authorization is the highest-precedence header — its value alone is checked.
    // x-api-key is also present but shouldn't be consulted, even though its value
    // would have matched.
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("authorization", "Bearer wrong-key")
                .header("x-api-key", "sk-good")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rejects_invalid_key() {
    let app = build_app(make_pool());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/protected")
                .header("x-api-key", "sk-wrong")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["type"], "authentication_error");
}
```

- [ ] **Step 2: Add dev-dep so the test compiles**

Modify `Cargo.toml` `[dev-dependencies]` block — append:

```toml
http-body-util = "0.1"
```

- [ ] **Step 3: Run test — expect compile failure**

Run: `cargo test --test auth_layer`
Expected: FAIL — `unresolved import aicore_proxy::auth`.

- [ ] **Step 4: Implement `src/auth/timing_safe.rs`**

```rust
use subtle::ConstantTimeEq;

/// Constant-time equality for API keys. Returns `true` only when bytes match
/// AND lengths match. Uses `subtle::ConstantTimeEq` to avoid early-exit timing
/// leaks on byte mismatch.
pub fn keys_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Find a matching key in the pool with constant time *per comparison*.
/// We still iterate sequentially — leaking the count of valid keys is
/// acceptable; leaking which byte differed is not.
pub fn pool_contains(pool_keys: impl Iterator<Item = impl AsRef<str>>, candidate: &str) -> bool {
    let mut found = false;
    for k in pool_keys {
        // Always run the compare even after a hit to keep timing flat.
        if keys_equal(k.as_ref(), candidate) {
            found = true;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_strings_match() {
        assert!(keys_equal("sk-foo", "sk-foo"));
    }

    #[test]
    fn differing_strings_do_not_match() {
        assert!(!keys_equal("sk-foo", "sk-bar"));
    }

    #[test]
    fn different_lengths_do_not_match() {
        assert!(!keys_equal("short", "muchlonger"));
    }

    #[test]
    fn pool_lookup_works() {
        let keys = vec!["sk-a", "sk-b", "sk-c"];
        assert!(pool_contains(keys.iter(), "sk-b"));
        assert!(!pool_contains(keys.iter(), "sk-x"));
    }
}
```

- [ ] **Step 5: Implement `src/auth/mod.rs`**

```rust
pub mod timing_safe;

use crate::config::ApiKeyPool;
use crate::error::{ApiFlavor, AuthFailure, Error};
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use std::task::{Context, Poll};
use tower::{Layer, Service};

#[derive(Clone)]
pub struct AuthLayer {
    pool: ApiKeyPool,
}

impl AuthLayer {
    pub fn new(pool: ApiKeyPool) -> Self {
        Self { pool }
    }
}

impl<S> Layer<S> for AuthLayer {
    type Service = AuthService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        AuthService { inner, pool: self.pool.clone() }
    }
}

#[derive(Clone)]
pub struct AuthService<S> {
    inner: S,
    pool: ApiKeyPool,
}

impl<S> Service<Request> for AuthService<S>
where
    S: Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let pool = self.pool.clone();
        // Pick the route's "flavor" for any auth-rejection envelope. This tranche
        // doesn't yet know per-route flavors, so default to OpenAI; later
        // tranches will set a request extension that carries the flavor.
        let flavor = req
            .extensions()
            .get::<ApiFlavor>()
            .copied()
            .unwrap_or(ApiFlavor::OpenAI);

        let candidate = pick_candidate(&req);
        let mut inner = self.inner.clone();
        Box::pin(async move {
            match candidate {
                None => Ok(reject(AuthFailure::Missing, flavor)),
                Some(value) => {
                    if timing_safe::pool_contains(pool.iter_keys().map(|s| s.to_owned()), &value) {
                        inner.call(req).await
                    } else {
                        Ok(reject(AuthFailure::Invalid, flavor))
                    }
                }
            }
        })
    }
}

/// Returns the key value carried by the *highest-precedence* header that is
/// present. Absent headers are not consulted (§3.6.1).
fn pick_candidate(req: &Request) -> Option<String> {
    let h = req.headers();
    if let Some(auth) = h.get("authorization").and_then(|v| v.to_str().ok()) {
        return Some(auth.strip_prefix("Bearer ").unwrap_or(auth).to_string());
    }
    if let Some(v) = h.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    if let Some(v) = h.get("anthropic-auth-token").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    None
}

fn reject(kind: AuthFailure, flavor: ApiFlavor) -> Response {
    Error::Auth { kind, flavor }.into_response()
}
```

- [ ] **Step 6: Wire into `src/lib.rs`**

```rust
//! aicore-proxy library root. Re-exports for integration tests.

pub mod auth;
pub mod config;
pub mod error;
```

- [ ] **Step 7: Run tests — expect pass**

Run: `cargo test --test auth_layer`
Expected: 6 passed.
Run: `cargo test --lib auth::timing_safe`
Expected: 4 passed.

- [ ] **Step 8: Commit**

```bash
git add src/auth tests/auth_layer.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat(auth): add multi-header AuthLayer with timing-safe key compare"
```

---

## Task 5: HTTP client builder + OAuth TokenSnapshot/TokenRefresher

**Files:**
- Create: `src/upstream/mod.rs`
- Create: `src/upstream/token.rs`
- Modify: `src/lib.rs`
- Test: `tests/token_refresh.rs`

- [ ] **Step 1: Write the failing test `tests/token_refresh.rs`**

```rust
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
    let msg = format!("{err}");
    assert!(msg.contains("401") || msg.contains("auth"));
}
```

- [ ] **Step 2: Run test — expect compile failure**

Run: `cargo test --test token_refresh`
Expected: FAIL — `unresolved import aicore_proxy::upstream`.

- [ ] **Step 3: Implement `src/upstream/mod.rs`**

```rust
pub mod token;

pub use token::{TokenRefresher, TokenSnapshot};

use std::time::Duration;

/// Build the `reqwest::Client` used for *all* upstream calls (auth + inference).
/// `connect_timeout` and `request_timeout` are per-attempt; total deadlines are
/// enforced by the retry loop, not here (§3.9).
pub fn build_http_client(
    connect_timeout: Duration,
    request_timeout: Duration,
    pool_max_idle_per_host: usize,
) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(connect_timeout)
        .timeout(request_timeout)
        .pool_max_idle_per_host(pool_max_idle_per_host)
        .tcp_nodelay(true)
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .build()
}
```

- [ ] **Step 4: Implement `src/upstream/token.rs`**

```rust
use crate::error::Error;
use arc_swap::ArcSwap;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{info, warn};

#[derive(Debug, Clone)]
pub struct TokenSnapshot {
    pub access_token: String,
    pub expires_at: Instant,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
}

#[derive(Clone)]
pub struct TokenRefresher {
    http: reqwest::Client,
    auth_url: url::Url,
    client_id: String,
    client_secret: String,
    safety_buffer: Duration,
}

impl TokenRefresher {
    pub fn new(
        http: reqwest::Client,
        auth_url: url::Url,
        client_id: String,
        client_secret: String,
        safety_buffer: Duration,
    ) -> Self {
        Self { http, auth_url, client_id, client_secret, safety_buffer }
    }

    /// Fetch a token. Used both for initial bootstrap and for periodic refresh.
    pub async fn fetch(&self) -> Result<TokenSnapshot, Error> {
        let resp = self
            .http
            .post(self.auth_url.clone())
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ])
            .send()
            .await
            .map_err(|e| Error::Internal(format!("token fetch transport: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(Error::Internal(format!("token fetch returned {status}: {body}")));
        }
        let parsed: TokenResponse = resp
            .json()
            .await
            .map_err(|e| Error::Internal(format!("token fetch decode: {e}")))?;
        Ok(TokenSnapshot {
            access_token: parsed.access_token,
            expires_at: Instant::now() + Duration::from_secs(parsed.expires_in),
        })
    }

    /// One-shot fetch used at startup. The binary should fail fast if this fails.
    pub async fn bootstrap(&self) -> Result<TokenSnapshot, Error> {
        self.fetch().await
    }

    /// Run the background refresh loop. Must be spawned via `tokio::spawn`.
    /// Sleeps until `(expires_at - safety_buffer) - now`, then refreshes.
    pub async fn run(
        self,
        store: Arc<ArcSwap<TokenSnapshot>>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        loop {
            let current = store.load_full();
            let sleep_for = current
                .expires_at
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO)
                .saturating_sub(self.safety_buffer);

            tokio::select! {
                _ = tokio::time::sleep(sleep_for) => {}
                changed = shutdown.changed() => {
                    if changed.is_ok() && *shutdown.borrow() {
                        info!("token refresher: shutdown signal");
                        return;
                    }
                }
            }

            match self.fetch().await {
                Ok(snap) => {
                    info!(expires_in_s = ?snap.expires_at.duration_since(Instant::now()), "token refreshed");
                    store.store(Arc::new(snap));
                }
                Err(e) => {
                    warn!(error = %e, "token refresh failed, will retry on next interval");
                    // Don't spin-loop on persistent failure: cap retry interval.
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            }
        }
    }
}
```

- [ ] **Step 5: Wire into `src/lib.rs`**

```rust
//! aicore-proxy library root. Re-exports for integration tests.

pub mod auth;
pub mod config;
pub mod error;
pub mod upstream;
```

- [ ] **Step 6: Run test — expect pass**

Run: `cargo test --test token_refresh`
Expected: 2 passed.

- [ ] **Step 7: Commit**

```bash
git add src/upstream tests/token_refresh.rs src/lib.rs
git commit -m "feat(upstream): add HTTP client builder and OAuth TokenRefresher"
```

---

## Task 6: AppState struct + routing module + /health endpoint

**Files:**
- Create: `src/state.rs`
- Create: `src/routing/mod.rs`
- Modify: `src/lib.rs`
- Test: `tests/health.rs`

- [ ] **Step 1: Write the failing test `tests/health.rs`**

```rust
use aicore_proxy::routing::build_router;
use aicore_proxy::state::AppState;
use aicore_proxy::config::ApiKeyPool;
use aicore_proxy::upstream::{build_http_client, TokenSnapshot};
use arc_swap::ArcSwap;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

fn make_state() -> AppState {
    let token = TokenSnapshot {
        access_token: "tok".into(),
        expires_at: Instant::now() + Duration::from_secs(3600),
    };
    AppState {
        api_keys: ApiKeyPool::empty(),
        upstream: build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8).unwrap(),
        tokens: Arc::new(ArcSwap::from_pointee(token)),
    }
}

#[tokio::test]
async fn health_returns_200_with_version() {
    let app = build_router(make_state());
    let resp = app
        .oneshot(Request::builder().uri("/health").body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert!(json["version"].is_string());
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn health_does_not_require_auth() {
    // Even though api_keys pool is empty (so no auth would succeed), /health
    // must respond 200. /health is mounted before AuthLayer.
    let app = build_router(make_state());
    let resp = app
        .oneshot(Request::builder().uri("/health").body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}
```

- [ ] **Step 2: Run test — expect compile failure**

Run: `cargo test --test health`
Expected: FAIL — `unresolved import aicore_proxy::routing`.

- [ ] **Step 3: Implement `src/state.rs`**

```rust
use crate::config::ApiKeyPool;
use crate::upstream::TokenSnapshot;
use arc_swap::ArcSwap;
use std::sync::Arc;

/// `AppState` is cloned per-request by axum. Each field is cheap to clone:
/// `Arc` increments a refcount; `reqwest::Client` is `Arc<…>` internally.
/// Tranches B+ will add `mapper`, `catalog`, `health`, `rr`, `pipelines`.
#[derive(Clone)]
pub struct AppState {
    pub api_keys: ApiKeyPool,
    pub upstream: reqwest::Client,
    pub tokens: Arc<ArcSwap<TokenSnapshot>>,
}
```

- [ ] **Step 4: Implement `src/routing/mod.rs`**

```rust
use crate::state::AppState;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}
```

- [ ] **Step 5: Wire into `src/lib.rs`**

```rust
//! aicore-proxy library root. Re-exports for integration tests.

pub mod auth;
pub mod config;
pub mod error;
pub mod routing;
pub mod state;
pub mod upstream;
```

- [ ] **Step 6: Run test — expect pass**

Run: `cargo test --test health`
Expected: 2 passed.

- [ ] **Step 7: Commit**

```bash
git add src/state.rs src/routing tests/health.rs src/lib.rs
git commit -m "feat(routing): add AppState and /health endpoint"
```

---

## Task 7: Wire `main.rs` — dotenv, tracing, bootstrap, axum::serve, graceful shutdown

**Files:**
- Modify: `src/main.rs`
- Create: `.env.example`
- Test: `tests/binary_smoke.rs`

- [ ] **Step 1: Create `.env.example`**

```bash
# === Required SAP AI Core credentials ===
AICORE_CLIENT_ID=
AICORE_CLIENT_SECRET=
AICORE_AUTH_URL=https://example.authentication.sap.hana.ondemand.com/oauth/token
AICORE_BASE_URL=https://api.ai.example.ml.hana.ondemand.com
# Alternative: provide AICORE_BINDING_SECRET as a JSON blob (K8s service binding).
# When set, it overrides the four vars above.
# AICORE_BINDING_SECRET={"clientid":"…","clientsecret":"…","url":"…","serviceurls":{"AI_API_URL":"…"}}

# === Required client API keys ===
# JSON array of {key, label?} entries.
API_KEYS=[{"key":"sk-replace-me","label":"local-dev"}]

# === Server ===
PORT=3030
HOST=0.0.0.0

# === Logging ===
LOG_LEVEL=info
LOG_FORMAT=pretty   # or "json" in production / containers

# === Timeouts ===
REQUEST_TIMEOUT_MS=60000
TOTAL_DEADLINE_MS=90000
TOKEN_SAFETY_BUFFER_MS=60000
```

- [ ] **Step 2: Implement `src/main.rs`**

```rust
use aicore_proxy::config::Config;
use aicore_proxy::routing::build_router;
use aicore_proxy::state::AppState;
use aicore_proxy::upstream::{build_http_client, TokenRefresher};
use arc_swap::ArcSwap;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

const EX_CONFIG: u8 = 78;

fn main() -> ExitCode {
    // Load .env if present (CWD). Errors here are non-fatal — env vars set
    // directly (Docker / K8s) will still work.
    let _ = dotenvy::dotenv();

    init_tracing();

    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "config load failed");
            return ExitCode::from(EX_CONFIG);
        }
    };

    if cfg.api_keys.is_empty() {
        error!("API_KEYS pool is empty — refusing to start");
        return ExitCode::from(EX_CONFIG);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let exit_code = runtime.block_on(async move { run(cfg).await });

    match exit_code {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

async fn run(cfg: Config) -> Result<(), ()> {
    let http = build_http_client(
        Duration::from_secs(5),
        cfg.request_timeout(),
        64,
    )
    .map_err(|e| error!(error = %e, "http client build failed"))?;

    let token_refresher = TokenRefresher::new(
        http.clone(),
        cfg.aicore.auth_url.clone(),
        cfg.aicore.client_id.clone(),
        cfg.aicore.client_secret.clone(),
        Duration::from_millis(cfg.token_safety_buffer_ms),
    );

    let initial_token = match token_refresher.bootstrap().await {
        Ok(t) => t,
        Err(e) => {
            error!(error = %e, "OAuth bootstrap failed — refusing to start");
            return Err(());
        }
    };
    info!("OAuth bootstrap succeeded");

    let tokens = Arc::new(ArcSwap::from_pointee(initial_token));

    // Spawn background refresher.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let refresher_handle = tokio::spawn(token_refresher.run(tokens.clone(), shutdown_rx));

    let state = AppState {
        api_keys: cfg.api_keys.clone(),
        upstream: http,
        tokens,
    };

    let app = build_router(state);

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .map_err(|e| error!(error = %e, "bad host:port"))?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| error!(error = %e, "bind failed"))?;
    info!(%addr, "listening");

    let serve = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal());

    if let Err(e) = serve.await {
        error!(error = %e, "server error");
        let _ = shutdown_tx.send(true);
        let _ = refresher_handle.await;
        return Err(());
    }

    let _ = shutdown_tx.send(true);
    let _ = refresher_handle.await;
    info!("shutdown complete");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("ctrl_c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("SIGINT"),
        _ = terminate => info!("SIGTERM"),
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_env("LOG_LEVEL")
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap();
    let format = std::env::var("LOG_FORMAT").unwrap_or_else(|_| "pretty".into());
    if format == "json" {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}
```

- [ ] **Step 3: Write `tests/binary_smoke.rs`**

```rust
//! Spawns the binary in-process via the lib API and exercises /health
//! end-to-end through a real TCP listener. Validates the wiring done in
//! `src/main.rs::run` matches the lib's expected shape.

use aicore_proxy::config::ApiKeyPool;
use aicore_proxy::routing::build_router;
use aicore_proxy::state::AppState;
use aicore_proxy::upstream::{build_http_client, TokenSnapshot};
use arc_swap::ArcSwap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

#[tokio::test]
async fn binary_serves_health_over_tcp() {
    let state = AppState {
        api_keys: ApiKeyPool::parse(r#"[{"key":"sk-test"}]"#).unwrap(),
        upstream: build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8).unwrap(),
        tokens: Arc::new(ArcSwap::from_pointee(TokenSnapshot {
            access_token: "tok".into(),
            expires_at: Instant::now() + Duration::from_secs(3600),
        })),
    };
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Give the server a moment to be listening.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let resp = reqwest::get(format!("http://{}/health", addr))
        .await
        .expect("request");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");

    server.abort();
}
```

- [ ] **Step 4: Run tests — expect pass**

Run: `cargo test --test binary_smoke`
Expected: 1 passed.
Run: `cargo build --release`
Expected: clean build, binary at `target/release/aicore-proxy`.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs .env.example tests/binary_smoke.rs
git commit -m "feat(main): wire dotenv, tracing, bootstrap, graceful shutdown"
```

---

## Task 8: CI smoke + format/clippy gates

**Files:**
- Create: `.github/workflows/ci.yml`
- Modify: nothing else

- [ ] **Step 1: Write `.github/workflows/ci.yml`**

```yaml
name: ci

on:
  push:
    branches: [main]
  pull_request:

jobs:
  build-test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@1.83
        with:
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2
      - name: fmt
        run: cargo fmt --all -- --check
      - name: clippy
        run: cargo clippy --all-targets -- -D warnings
      - name: test
        run: cargo test --all-targets
      - name: build release
        run: cargo build --release
```

- [ ] **Step 2: Verify locally**

Run all three locally before committing — these are the same gates CI will run:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Expected: all green. If `clippy` complains about something legitimate, fix the source. If it's a known false-positive, allow it inline with a comment explaining why.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "ci: add fmt + clippy + test gates"
```

---

## Self-Review

After writing the plan, I checked it against the spec. Findings:

**Spec coverage:**
- §3.6 (Error enum) → Task 2 ✓
- §3.6.1 (auth, three header forms, present-only precedence) → Task 4 ✓
- §3.7 (tracing, LOG_LEVEL + LOG_FORMAT) → Task 7 ✓
- §3.8 (figment binding > env > defaults) → Task 3 ✓
- §6 (startup ordering: dotenv → tracing → config → http client → token bootstrap → spawn refresher → bind → serve → graceful shutdown) → Task 7 ✓
- §3.5 (`#[derive(Clone)] AppState`, no outer `Arc`) → Task 6 ✓
- Task 8 verifies the spec's "compile + clippy + test green" expectation in CI.

Out of scope for Tranche A (handled in B/C/D/E):
- Catalog refresher, deployment resolver, retry/cooldown — Tranche B
- Any inference route, transformers, streaming — Tranche B onward
- Anthropic transformer rules, Bedrock SSE reframer — Tranche C
- `/v1/responses` framing probe — Tranche D
- `/v1/audio/transcriptions` multipart — Tranche E
- Load test (§11) — Tranche F

**Type consistency check:**
- `Error::Auth { kind: AuthFailure, flavor: ApiFlavor }` — used in Task 2 (defined), Task 4 (constructed). Match ✓
- `ApiKeyPool::iter_keys()` returns `impl Iterator<Item = &str>` — used in Task 4's `pool_contains` which takes `impl Iterator<Item = impl AsRef<str>>`. Compatible ✓
- `TokenSnapshot { access_token, expires_at }` — defined in Task 5, used in Task 6 + Task 7. Match ✓
- `AppState { api_keys, upstream, tokens }` — defined in Task 6, used in Task 7's `run()`. Match ✓
- `build_http_client(connect_timeout, request_timeout, pool_max_idle_per_host)` — defined in Task 5, called in Task 6 (8 idle) and Task 7 (64 idle). Match ✓
- `build_router(state)` — defined in Task 6, called in Task 7. Match ✓

**Placeholder scan:** none found. Every step has either a complete code block, a complete command, or both.

---

## Execution Handoff

Plan complete and saved to `docs/specs/2026-05-31-aicore-proxy-tranche-a-foundation.md`. Two execution options:

**1. Subagent-Driven (recommended)** — I dispatch a fresh subagent per task, review between tasks, fast iteration

**2. Inline Execution** — Execute tasks in this session using executing-plans, batch execution with checkpoints

Which approach?
