# AI Core Proxy — Tranche C (Production Readiness) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the three production gaps surfaced by the live SAP AI Core smoke run (intprod-eu12, default RG, 14 RUNNING deployments) so the proxy works against the real tenant out of the box without environment-variable workarounds and emits operationally usable request logs.

**Architecture:** Three small, focused changes. (1) Default OpenAI path template gains the SAP-required `?api-version=2024-12-01-preview` query suffix. (2) Anthropic upstream path becomes flavor- AND stream-aware: a new `anthropic_streaming_path_template` config field defaults to `/invoke-with-response-stream`, and `forward.rs::send_one_attempt` selects between the two templates based on `state.stream`. (3) A tower middleware records per-request access logs (method, path, flavor, model, mapped_model, chosen_deployment, status, duration_ms, attempt) using request-scoped state captured via `axum::Extension`.

**Tech Stack:** Rust 1.83, axum 0.7, tower 0.5, tracing 0.1, tokio 1.40. Test stack: wiremock 0.6, serial_test 3, tempfile 3, reqwest 0.12.

**Background — what the live smoke proved:**
- OAuth, catalog refresh, `/v1/models`, OpenAI streaming + non-streaming, and Anthropic non-streaming all worked **only** after we manually overrode `AICORE_OPENAI_PATH_TEMPLATE` to include `?api-version=2024-12-01-preview`. With the default, OpenAI got a 404 from upstream.
- Anthropic streaming returned an empty body. Root cause: SAP AI Core uses **two distinct paths** for Anthropic — `/invoke` for non-streaming and `/invoke-with-response-stream` for streaming. Our proxy only knows one path per flavor, so it sent streaming requests to `/invoke`, which returns a non-SSE response.
- Only the `listening` startup line appeared in stdout. There was no per-request line, so during the smoke we could not tell which deployment was chosen, what status came back, or how many retries happened.

**File responsibilities (after Tranche C):**
- `src/config/mod.rs` — owns config schema; gains `anthropic_streaming_path_template` field + default; OpenAI default carries the `api-version` query suffix.
- `src/pipeline/stages/forward.rs` — picks the right path template at attempt time using `state.stream` + `env.flavor`. Continues to own retry/health/streaming logic.
- `src/pipeline/state_meta.rs` — **NEW**: a small `RequestMeta` struct that survives the pipeline (model, mapped_model, chosen_deployment, attempt) so the access-log middleware can read it. Lives in its own file because both the pipeline and the routing layer touch it.
- `src/observability/access_log.rs` — **NEW**: a `tower::Layer`/`Service` pair that wraps each v1 inference handler, captures elapsed time + status, reads `RequestMeta` from response extensions, and emits a single structured `tracing` event per request.
- `src/observability/mod.rs` — **NEW**: tiny module file re-exporting the access-log layer.
- `src/routing/v1.rs` — wires the access-log layer onto the inference + models routes.
- `src/lib.rs` — exposes the new `observability` module.
- `tests/common/mod.rs` — sets the new `AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE` env var so wiremock URLs stay deterministic.
- `tests/anthropic_messages.rs` — gains a streaming-path-selection test.
- `tests/openai_chat.rs` — gains an `api-version` query-string assertion.
- `tests/access_log.rs` — **NEW**: integration test asserting one access-log line per request, with the right fields.

---

## Task C1: OpenAI default path template carries `api-version`

**Files:**
- Modify: `src/config/mod.rs:112-114` (`Defaults::openai_path_template`)
- Modify: `src/config/mod.rs` `tests` module — add a default-value assertion
- Test: `src/config/mod.rs` (unit test in existing `tests` module)

**Why:** SAP AI Core's OpenAI proxy endpoint requires `api-version=2024-12-01-preview` as a query parameter. Without it, upstream returns 404. The live smoke already confirmed this. The query suffix belongs in the **default** so vanilla deployments work; operators can still override via `AICORE_OPENAI_PATH_TEMPLATE`.

- [ ] **Step 1: Read the current default**

Run: `sed -n '110,118p' src/config/mod.rs`
Expected (current state):
```rust
pub fn openai_path_template() -> String {
    "/v2/inference/deployments/{deployment_id}/chat/completions".into()
}
```

- [ ] **Step 2: Write a failing unit test for the new default**

Add to the existing `#[cfg(test)] mod tests` block in `src/config/mod.rs` (top of `tests`, just below `lock_env`):

```rust
#[test]
fn openai_default_template_carries_api_version() {
    assert_eq!(
        Defaults::openai_path_template(),
        "/v2/inference/deployments/{deployment_id}/chat/completions?api-version=2024-12-01-preview"
    );
}
```

- [ ] **Step 3: Run the failing test**

Run: `cargo test --lib config::tests::openai_default_template_carries_api_version`
Expected: FAIL with `assertion `left == right` failed` — left is the current value without the query.

- [ ] **Step 4: Update the default**

Replace the body of `Defaults::openai_path_template`:

```rust
pub fn openai_path_template() -> String {
    "/v2/inference/deployments/{deployment_id}/chat/completions?api-version=2024-12-01-preview".into()
}
```

- [ ] **Step 5: Run the test to confirm it passes**

Run: `cargo test --lib config::tests::openai_default_template_carries_api_version`
Expected: PASS.

- [ ] **Step 6: Update the existing `config_loads_tranche_b_env_vars` assertion**

The test currently passes the override `"/v2/inference/deployments/{deployment_id}/chat/completions"` as `AICORE_OPENAI_PATH_TEMPLATE` and asserts equality. That stays valid because the override path is explicit. **No change needed** — re-run it just to be sure:

Run: `cargo test --lib config::tests::config_loads_tranche_b_env_vars`
Expected: PASS.

- [ ] **Step 7: Search for any code or test that hardcodes the old default path WITHOUT setting the env var**

Run: `grep -rn 'chat/completions' src tests | grep -v 'env::set_var' | grep -v '// '`
Expected: No remaining hardcoded references that omit `api-version` in production paths. (Test files set the env var explicitly via `tests/common/mod.rs`; that is fine because they are exercising upstream path matching against wiremock.)

- [ ] **Step 8: Run the full test suite**

Run: `cargo test`
Expected: All tests pass (test count: same as before, +1 new unit test).

- [ ] **Step 9: Run clippy and fmt**

Run: `cargo clippy --all-targets -- -D warnings && cargo fmt -- --check`
Expected: zero warnings, no formatting drift.

- [ ] **Step 10: Commit**

```bash
git add src/config/mod.rs
git commit -m "fix(config): default OpenAI path template includes api-version=2024-12-01-preview

SAP AI Core's OpenAI proxy endpoint returns 404 without the api-version
query parameter. Confirmed against intprod-eu12 during Tranche B live
smoke. Override via AICORE_OPENAI_PATH_TEMPLATE remains supported."
```

---

## Task C2: Anthropic streaming uses `/invoke-with-response-stream`

**Files:**
- Modify: `src/config/mod.rs` — add `anthropic_streaming_path_template` field, default, env binding
- Modify: `src/pipeline/stages/forward.rs:92-96` (`send_one_attempt` template selection)
- Modify: `tests/common/mod.rs` — set new env var so wiremock paths stay deterministic
- Modify: `tests/anthropic_messages.rs` — add streaming path-selection test

**Why:** SAP AI Core uses two distinct paths for Anthropic: `/invoke` (sync) and `/invoke-with-response-stream` (SSE). Our proxy currently uses one fixed path per flavor, so streaming requests get the non-streaming endpoint and return an empty body. Adding a separate template (rather than hard-coding the suffix swap) lets operators override either independently and keeps `forward.rs` free of SAP-specific URL knowledge.

- [ ] **Step 1: Add the field and default to `Config`**

In `src/config/mod.rs`, inside `pub struct Config`, **after** the existing `anthropic_path_template` field (currently line ~40), add:

```rust
    #[serde(default = "Defaults::anthropic_streaming_path_template")]
    pub anthropic_streaming_path_template: String,
```

In `impl Defaults`, **after** `anthropic_path_template`, add:

```rust
    pub fn anthropic_streaming_path_template() -> String {
        "/v2/inference/deployments/{deployment_id}/invoke-with-response-stream".into()
    }
```

- [ ] **Step 2: Bind the env var**

In `Config::load`, in the second `Env::raw().only(&[...])` block, add `"AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE"` to the list, and add a mapping arm:

Find the existing block:
```rust
"AICORE_ANTHROPIC_PATH_TEMPLATE" => "anthropic_path_template".into(),
```

Insert immediately below it:
```rust
"AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE" => "anthropic_streaming_path_template".into(),
```

And add the env-var name to the `.only(&[...])` list (alphabetical order is fine if present; if not, just append before `"AICORE_AI_RESOURCE_GROUP"`).

- [ ] **Step 3: Update `Config::test_default()`**

In `src/config/mod.rs`, inside `#[cfg(feature = "test-helpers")] pub fn test_default()`, add the field initializer in the `Self { ... }` block, alongside `anthropic_path_template`:

```rust
            anthropic_streaming_path_template: Defaults::anthropic_streaming_path_template(),
```

- [ ] **Step 4: Write a failing unit test for the new default**

Add to `#[cfg(test)] mod tests` in `src/config/mod.rs`:

```rust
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
    assert_eq!(cfg.anthropic_streaming_path_template, "/custom/stream/{deployment_id}");
}
```

- [ ] **Step 5: Run the failing tests**

Run: `cargo test --lib config::tests::anthropic_streaming_default_uses_response_stream_suffix config::tests::config_loads_anthropic_streaming_template_override`
Expected: FAIL — `Defaults::anthropic_streaming_path_template` doesn't exist yet (compile error). After Step 1-3 it should compile and the override test should also fail until Step 2 is done correctly.

- [ ] **Step 6: Confirm the unit tests now pass**

Run the same command as Step 5.
Expected: PASS for both.

- [ ] **Step 7: Update `forward.rs::send_one_attempt` to pick the template by stream + flavor**

In `src/pipeline/stages/forward.rs`, replace the current template-selection block (currently lines ~92-96):

```rust
    let template = match env.flavor {
        ApiFlavor::OpenAi => &ctx.config.openai_path_template,
        ApiFlavor::Anthropic => &ctx.config.anthropic_path_template,
    };
```

with:

```rust
    let template = match (env.flavor, state.stream) {
        (ApiFlavor::OpenAi, _) => &ctx.config.openai_path_template,
        (ApiFlavor::Anthropic, false) => &ctx.config.anthropic_path_template,
        (ApiFlavor::Anthropic, true) => &ctx.config.anthropic_streaming_path_template,
    };
```

(OpenAI uses one path for both modes — SAP keeps streaming behavior on the same `chat/completions` endpoint, switched by request body `stream: true`.)

- [ ] **Step 8: Update the integration-test harness to set the env var**

In `tests/common/mod.rs`, in `spawn_app`, **after** the existing `AICORE_ANTHROPIC_PATH_TEMPLATE` set_var (line ~42), add:

```rust
    std::env::set_var(
        "AICORE_ANTHROPIC_STREAMING_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/invoke-with-response-stream",
    );
```

- [ ] **Step 9: Write a failing integration test for streaming path selection**

Add to `tests/anthropic_messages.rs` (append after existing tests):

```rust
#[tokio::test]
#[serial]
async fn anthropic_streaming_uses_invoke_with_response_stream_path() {
    let app = spawn_app(fixtures::rules_json()).await;

    // Non-streaming path must NOT be hit for a stream:true request.
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-anthropic-1/invoke",
        ))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.mock)
        .await;

    let upstream_sse = "event: message_start\ndata: {\"type\":\"message_start\"}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-anthropic-1/invoke-with-response-stream",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream_sse),
        )
        .expect(1)
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": true,
            "max_tokens": 16,
            "messages": [{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("message_start"));
    assert!(body.contains("message_stop"));
}
```

(If `tests/anthropic_messages.rs` does not yet `use` `serial_test::serial`, `wiremock::matchers::{method, path}`, `wiremock::{Mock, ResponseTemplate}`, `serde_json::json`, or the helpers from `mod common`, mirror the imports already used by the other tests in the same file.)

- [ ] **Step 10: Run the failing integration test**

Run: `cargo test --test anthropic_messages anthropic_streaming_uses_invoke_with_response_stream_path -- --nocapture`
Expected: FAIL — wiremock will report that the streaming path mock got 0 calls and the non-streaming path got 1 (because `forward.rs` change hasn't been applied yet, OR if it has, the test should pass).

- [ ] **Step 11: Confirm the integration test passes**

Run the same command.
Expected: PASS. The non-streaming `/invoke` mock has `.expect(0)` so wiremock will fail on drop if it received any calls.

- [ ] **Step 12: Verify the existing non-streaming Anthropic test still passes**

Run: `cargo test --test anthropic_messages`
Expected: All tests in this file pass — non-streaming requests still hit `/invoke`.

- [ ] **Step 13: Run the full test suite**

Run: `cargo test`
Expected: All tests pass.

- [ ] **Step 14: Run clippy and fmt**

Run: `cargo clippy --all-targets -- -D warnings && cargo fmt -- --check`
Expected: clean.

- [ ] **Step 15: Commit**

```bash
git add src/config/mod.rs src/pipeline/stages/forward.rs tests/common/mod.rs tests/anthropic_messages.rs
git commit -m "feat(forward): route Anthropic streaming to /invoke-with-response-stream

SAP AI Core uses /invoke for non-streaming and /invoke-with-response-stream
for SSE Anthropic requests. Adds anthropic_streaming_path_template config
field (default: /invoke-with-response-stream suffix) and selects between
the two templates in send_one_attempt based on state.stream. OpenAI is
unaffected: SAP keeps both modes on /chat/completions."
```

---

## Task C3: Per-request access logs

**Files:**
- Create: `src/pipeline/state_meta.rs` — `RequestMeta` struct
- Create: `src/observability/mod.rs` — module file
- Create: `src/observability/access_log.rs` — tower layer
- Modify: `src/lib.rs` — `pub mod observability;` and `pub use pipeline::state_meta::RequestMeta;`
- Modify: `src/pipeline/mod.rs` — `pub mod state_meta; pub use state_meta::RequestMeta;`
- Modify: `src/pipeline/openai_chat.rs`, `src/pipeline/anthropic_messages.rs`, `src/pipeline/models.rs` — populate `RequestMeta` from `PipelineState` and attach to the response via `.extensions_mut().insert(meta)` before returning
- Modify: `src/routing/v1.rs` — wrap the inference + models routes with `AccessLogLayer`
- Create: `tests/access_log.rs` — assert one log line per request

**Why:** During the live smoke we had no per-request signal — only the startup `listening` line. For ops we need: which request, which deployment served it, what status, how many retries, how long it took. A single `tracing::info!` event per request, emitted by middleware, gives us that without coupling business logic to log shape.

**Design notes:**
- `RequestMeta` is the contract between the pipeline (writer) and the access-log middleware (reader). Living in `pipeline::state_meta` (its own file) keeps it discoverable and avoids growing `stage.rs`.
- Pipelines write `RequestMeta` into the **response** extensions just before returning the `Response`. The middleware reads it from response extensions after the inner service resolves. This avoids cross-task channels and works whether the pipeline returned early (e.g., 4xx) or fully completed.
- Errors converted via `IntoResponse` lose extensions by default. To preserve meta on error paths, we pass meta via `Result<(Response, RequestMeta), (Error, RequestMeta)>` style is overkill; instead, we always return a `Response` from pipelines (already the case — `Pipeline::handle` returns `Result<Response, Error>` and `Error` is `IntoResponse`), and the pipeline attaches meta to the success-response extensions. For error paths we fall back to whatever meta the middleware already has (model + flavor captured pre-handler are sufficient; deployment will be `None`, attempt will be `0`).

### Sub-task C3a: `RequestMeta` data carrier

- [ ] **Step 1: Create `src/pipeline/state_meta.rs` with the new struct**

```rust
//! Request-scoped metadata captured during pipeline execution and read by
//! the access-log middleware. Attached to the outgoing `Response` via
//! `extensions_mut().insert(meta)`.

use crate::types::{ApiFlavor, DeploymentId, ModelName};

#[derive(Clone, Debug, Default)]
pub struct RequestMeta {
    pub flavor: Option<ApiFlavor>,
    pub model: Option<ModelName>,
    pub mapped_model: Option<ModelName>,
    pub chosen_deployment: Option<DeploymentId>,
    pub attempt: u32,
}

impl RequestMeta {
    pub fn from_state(flavor: ApiFlavor, state: &crate::pipeline::PipelineState) -> Self {
        Self {
            flavor: Some(flavor),
            model: state.model.clone(),
            mapped_model: state.mapped_model.clone(),
            chosen_deployment: state.chosen_deployment.clone(),
            attempt: state.attempt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::PipelineState;

    #[test]
    fn from_state_copies_fields() {
        let mut s = PipelineState::default();
        s.model = Some(ModelName::new("gpt-4o"));
        s.mapped_model = Some(ModelName::new("gpt-4o"));
        s.chosen_deployment = Some(DeploymentId::new("dep-1"));
        s.attempt = 2;

        let m = RequestMeta::from_state(ApiFlavor::OpenAi, &s);
        assert_eq!(m.flavor, Some(ApiFlavor::OpenAi));
        assert_eq!(m.model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(m.mapped_model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(m.chosen_deployment.as_ref().unwrap().as_str(), "dep-1");
        assert_eq!(m.attempt, 2);
    }
}
```

- [ ] **Step 2: Wire `state_meta` into `pipeline::mod`**

In `src/pipeline/mod.rs`, **after** the existing `pub mod stage;` line, add:

```rust
pub mod state_meta;
pub use state_meta::RequestMeta;
```

- [ ] **Step 3: Build and run the new unit test**

Run: `cargo test --lib pipeline::state_meta::tests::from_state_copies_fields`
Expected: PASS.

### Sub-task C3b: Pipelines attach `RequestMeta` to responses

There are three pipeline entry points: `openai_chat`, `anthropic_messages`, and `models`. Each one calls `forward_streaming` / `forward_non_streaming` (or in `models` returns a synthetic response). We attach meta after the response is built but before returning.

- [ ] **Step 4: Locate the response-construction sites**

Run: `grep -n 'forward_streaming\|forward_non_streaming\|fn handle' src/pipeline/openai_chat.rs src/pipeline/anthropic_messages.rs src/pipeline/models.rs`
Expected: each `handle` method returns `Result<Response, Error>` and ends with a `forward_*` call (chat/messages) or a `Response::builder().body(...)` (models). Note the exact lines you'll modify.

- [ ] **Step 5: Update `openai_chat::OpenAiChatPipeline::handle` to attach meta**

In `src/pipeline/openai_chat.rs`, find the final return that produces a `Response` from `forward_*`. Replace the success arm with this pattern (showing the relevant tail of the function — adapt to the actual control flow, which already has both streaming and non-streaming branches):

```rust
        // After running stages and choosing streaming vs non-streaming forward:
        let mut resp = if state.stream {
            forward_streaming(ctx, &env, &mut state).await?
        } else {
            forward_non_streaming(ctx, &env, &mut state).await?
        };
        resp.extensions_mut()
            .insert(crate::pipeline::RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
```

If the pipeline currently returns `forward_streaming(...).await` directly, change it to bind to `mut resp` first as shown above. Do not change retry/error logic.

- [ ] **Step 6: Repeat the same `extensions_mut().insert(...)` for `anthropic_messages.rs`**

Same shape as Step 5 — bind the response, insert meta, return `Ok(resp)`. The Anthropic pipeline also calls `forward_streaming` / `forward_non_streaming`.

- [ ] **Step 7: Repeat for `models.rs`**

`models.rs` builds a response from the catalog snapshot rather than calling `forward_*`. Find the `Response::builder().body(...)` site, bind the `Response`, attach meta (model/mapped_model/chosen_deployment will be `None` — that's fine), then return:

```rust
        let mut resp = builder.body(Body::from(body)).map_err(|e| Error::Internal(e.to_string()))?;
        resp.extensions_mut()
            .insert(crate::pipeline::RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
```

- [ ] **Step 8: Build to confirm no regressions**

Run: `cargo build`
Expected: clean build.

- [ ] **Step 9: Run the existing integration tests**

Run: `cargo test --test openai_chat --test anthropic_messages --test models_endpoint --test pipeline_errors`
Expected: All pass — adding extensions to a response is non-observable from existing assertions.

### Sub-task C3c: `AccessLogLayer` middleware

- [ ] **Step 10: Create `src/observability/mod.rs`**

```rust
//! Cross-cutting observability primitives (access logs, future metrics).

pub mod access_log;
pub use access_log::AccessLogLayer;
```

- [ ] **Step 11: Create `src/observability/access_log.rs` — failing first test**

```rust
//! Per-request access-log middleware. Emits one `tracing::info!` event per
//! HTTP response with method, path, flavor, model, mapped_model,
//! chosen_deployment, status, duration_ms, attempt.

use crate::pipeline::RequestMeta;
use axum::{extract::Request, response::Response};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};
use tower::{Layer, Service};
use tracing::info;

#[derive(Clone, Default)]
pub struct AccessLogLayer;

impl AccessLogLayer {
    pub fn new() -> Self {
        Self
    }
}

impl<S> Layer<S> for AccessLogLayer {
    type Service = AccessLog<S>;
    fn layer(&self, inner: S) -> Self::Service {
        AccessLog { inner }
    }
}

#[derive(Clone)]
pub struct AccessLog<S> {
    inner: S,
}

impl<S> Service<Request> for AccessLog<S>
where
    S: Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let start = Instant::now();
        let method = req.method().clone();
        let path = req.uri().path().to_string();
        // tower::Service requires we replace `self.inner` for cloning to be safe across awaits.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        Box::pin(async move {
            let resp = inner.call(req).await?;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let status = resp.status().as_u16();
            let meta = resp.extensions().get::<RequestMeta>().cloned().unwrap_or_default();
            let flavor = meta.flavor.map(|f| format!("{:?}", f)).unwrap_or_else(|| "-".into());
            let model = meta.model.as_ref().map(|m| m.as_str()).unwrap_or("-").to_string();
            let mapped = meta.mapped_model.as_ref().map(|m| m.as_str()).unwrap_or("-").to_string();
            let dep = meta.chosen_deployment.as_ref().map(|d| d.as_str()).unwrap_or("-").to_string();
            info!(
                method = %method,
                path = %path,
                flavor = %flavor,
                model = %model,
                mapped_model = %mapped,
                chosen_deployment = %dep,
                status = status,
                duration_ms = elapsed_ms,
                attempt = meta.attempt,
                "access"
            );
            Ok(resp)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::StatusCode, routing::get, Router};
    use tower::ServiceExt; // for `oneshot`

    #[tokio::test]
    async fn middleware_passes_through_responses_unchanged() {
        let app: Router = Router::new()
            .route("/x", get(|| async { (StatusCode::OK, "ok") }))
            .layer(AccessLogLayer::new());
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/x")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    #[tokio::test]
    async fn middleware_handles_missing_meta_gracefully() {
        // No RequestMeta in extensions — should still emit access log with "-" fields.
        let app: Router = Router::new()
            .route("/y", get(|| async { (StatusCode::NOT_FOUND, "nope") }))
            .layer(AccessLogLayer::new());
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/y")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 404);
    }
}
```

- [ ] **Step 12: Wire the new module into `lib.rs`**

In `src/lib.rs`, add (alongside the other `pub mod` declarations):

```rust
pub mod observability;
```

- [ ] **Step 13: Run the new unit tests**

Run: `cargo test --lib observability::access_log::tests`
Expected: PASS for both tests.

### Sub-task C3d: Wire the layer into the v1 router

- [ ] **Step 14: Apply `AccessLogLayer` to v1 routes**

In `src/routing/v1.rs`, replace the body of `pub fn router(ctx: Context) -> Router` so the layer is applied to the inference + models endpoints:

```rust
pub fn router(ctx: Context) -> Router {
    use crate::observability::AccessLogLayer;
    Router::new()
        .route(
            "/v1/chat/completions",
            post(openai_chat).route_layer(middleware::from_fn(stamp_openai)),
        )
        .route(
            "/v1/messages",
            post(anthropic_messages).route_layer(middleware::from_fn(stamp_anthropic)),
        )
        .route(
            "/v1/models",
            get(models).route_layer(middleware::from_fn(stamp_openai)),
        )
        .layer(AccessLogLayer::new())
        .with_state(ctx)
}
```

(`/health` is in the parent router and intentionally not access-logged — health checks would dominate logs.)

- [ ] **Step 15: Build to confirm wiring**

Run: `cargo build`
Expected: clean.

### Sub-task C3e: Integration test asserting access-log emission

- [ ] **Step 16: Register the new test target in `Cargo.toml`**

In `Cargo.toml`, after the existing `[[test]]` blocks, add:

```toml
[[test]]
name = "access_log"
path = "tests/access_log.rs"
```

- [ ] **Step 17: Create `tests/access_log.rs`**

```rust
mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use std::sync::{Arc, Mutex};
use tracing::subscriber::with_default;
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::Registry;
use tracing_subscriber::Layer;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// Captures `tracing::info!("access", ...)` events into a Vec<String>.
#[derive(Clone, Default)]
struct CaptureLayer {
    events: Arc<Mutex<Vec<String>>>,
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = StringVisitor::default();
        event.record(&mut visitor);
        // Only capture the "access" message events.
        if visitor.message.as_deref() == Some("access") {
            self.events
                .lock()
                .unwrap()
                .push(format!("{:?} fields={:?}", event.metadata().target(), visitor.fields));
        }
    }
}

#[derive(Default)]
struct StringVisitor {
    message: Option<String>,
    fields: std::collections::HashMap<String, String>,
}

impl tracing::field::Visit for StringVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let v = format!("{:?}", value);
        if field.name() == "message" {
            self.message = Some(v.trim_matches('"').to_string());
        } else {
            self.fields.insert(field.name().to_string(), v);
        }
    }
}

#[tokio::test]
#[serial]
async fn one_access_log_per_openai_request() {
    let capture = CaptureLayer::default();
    let events = capture.events.clone();
    let subscriber = Registry::default().with(capture);

    with_default(subscriber, || {});
    // The tracing subscriber must be the default for the duration of the request,
    // so we install it here and run the request inside a tokio runtime block.
    let _ = tracing::subscriber::set_global_default(Registry::default().with(CaptureLayer { events: events.clone() }));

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

    // Drain captured events. Allow up to a small sleep for the layer to record.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let captured = events.lock().unwrap().clone();
    assert_eq!(captured.len(), 1, "expected exactly one access-log event, got: {:?}", captured);
    let line = &captured[0];
    assert!(line.contains("status"), "missing status field: {line}");
    assert!(line.contains("duration_ms"), "missing duration_ms: {line}");
    assert!(line.contains("flavor"), "missing flavor: {line}");
    assert!(line.contains("model"), "missing model: {line}");
    assert!(line.contains("chosen_deployment"), "missing chosen_deployment: {line}");
    assert!(line.contains("attempt"), "missing attempt: {line}");
}
```

**Note on global subscriber:** `set_global_default` can be called only once per process. Because all integration tests in the `access_log` binary share a process and we use `#[serial]`, this is fine for now. If a second test in this file is added later, switch to a thread-local or per-test subscriber via `tracing::subscriber::with_default` and run the assertions inside that scope.

- [ ] **Step 18: Run the failing integration test**

Run: `cargo test --test access_log -- --nocapture`
Expected: PASS — one event captured. (If this fails because the global subscriber was already set by another test binary running in the same process, run this binary alone with `cargo test --test access_log`.)

- [ ] **Step 19: Run the full test suite**

Run: `cargo test`
Expected: all pass.

- [ ] **Step 20: Run clippy and fmt**

Run: `cargo clippy --all-targets -- -D warnings && cargo fmt -- --check`
Expected: clean.

- [ ] **Step 21: Manually verify log shape against the binary**

Run (in a second shell with a wiremock or against the real tenant):
```
RUST_LOG=info cargo run 2>&1 | grep access
```

Trigger a request:
```
curl -s -H 'Authorization: Bearer <key>' http://localhost:3030/v1/models
```

Expected: at least one line shaped like:
```
... INFO ...: access method=GET path=/v1/models flavor=OpenAi model=- mapped_model=- chosen_deployment=- status=200 duration_ms=12 attempt=0
```

(field values vary; the point is the keys are present.)

- [ ] **Step 22: Commit**

```bash
git add src/pipeline/state_meta.rs src/pipeline/mod.rs \
    src/pipeline/openai_chat.rs src/pipeline/anthropic_messages.rs src/pipeline/models.rs \
    src/observability/ src/lib.rs src/routing/v1.rs \
    Cargo.toml tests/access_log.rs
git commit -m "feat(observability): per-request access logs

Adds RequestMeta carrier (pipeline::state_meta), AccessLogLayer tower
middleware (observability::access_log), and pipeline-side meta attachment.
Emits one tracing::info!('access', ...) event per v1 request with method,
path, flavor, model, mapped_model, chosen_deployment, status, duration_ms,
attempt. /health is intentionally not logged."
```

---

## Final verification (after all three tasks)

- [ ] **Step 1: Full build**

Run: `cargo build --all-targets --all-features`
Expected: clean.

- [ ] **Step 2: Full test suite**

Run: `cargo test --all-features`
Expected: all pass; the access_log binary may need to run in isolation due to global tracing subscriber — if the combined run fails, also run:
```
cargo test --test access_log
```

- [ ] **Step 3: Lint + format**

Run: `cargo clippy --all-targets --all-features -- -D warnings && cargo fmt -- --check`
Expected: clean.

- [ ] **Step 4: Live tenant smoke (optional, run only with operator authorization)**

Repeat the Tranche B smoke against intprod-eu12 **without** setting `AICORE_OPENAI_PATH_TEMPLATE`. Expected:
- `/v1/models` → 200 with deployment list
- OpenAI non-streaming `gpt-4o` → 200 with content
- OpenAI streaming `gpt-4o` → 200 SSE
- Anthropic non-streaming `claude-3-5` → 200 JSON
- Anthropic streaming `claude-3-5` → 200 SSE with reframed `event:` lines
- Each request produces one `access` log line with `status`, `duration_ms`, `chosen_deployment` populated.

---

## Notes for the implementer

- **Do not** alter retry semantics, health-tracking, or SSE reframing in `forward.rs`. Task C2 only changes the template-selection match arm.
- **Do not** add the access log to `/health`. Health checks at high frequency would drown out real traffic.
- **Do not** log the request or response body. The current scope is metadata only.
- **Do not** introduce new dependencies. The plan uses only crates already in `Cargo.toml` (`tower`, `tracing`, `axum`, etc.). `tower::ServiceExt` for `oneshot` in unit tests is already pulled in transitively via `axum`.
- If a step's `grep`/`sed` line numbers drift, find by content rather than by line — the surrounding text is the source of truth.
