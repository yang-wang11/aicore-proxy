# Tranche B Design — OpenAI + Anthropic Inference Pipeline

> **Status:** Design approved, ready for implementation plan.
> **Predecessor:** Tranche A (foundation) — completed at HEAD `7df1fd7`.
> **Source of truth:** [`2026-05-31-aicore-proxy-rust-design.md`](2026-05-31-aicore-proxy-rust-design.md) §1–11.

---

## Goal

Wire the foundation built in Tranche A into a working inference proxy that serves both OpenAI Chat Completions and Anthropic Messages, backed by SAP AI Core deployments, with model mapping, health-aware routing, retries with deadlines, and SSE reframing for Bedrock streaming.

## Architecture summary

A request enters through `routing/v1.rs`, gets stamped with its `ApiFlavor` by a per-route layer, runs through `AuthLayer` (already built in Tranche A), and is then handed to the matching `Pipeline` from `Pipelines`. Each pipeline is a fixed sequence of `Stage`s sharing a `RequestEnvelope` (read-only) and a `PipelineState` (mutable). The final stage (`Forward`) owns retry, deadline, health updates, and (for Anthropic) SSE reframing.

The shared application context is a `Context` struct (renamed from Tranche A's `AppState`) carrying the OAuth token snapshot, the deployment catalog snapshot, the model mapper, health/RR maps, the HTTP client, the precomposed pipelines, and config.

---

## §1 — Components

### 1.1 Context (renamed from `AppState`)

`src/state.rs` is renamed to `src/context.rs`; `pub mod state;` becomes `pub mod context;`.

```rust
#[derive(Clone)]
pub struct Context {
    pub api_keys: ApiKeyPool,
    pub upstream: reqwest::Client,
    pub tokens: Arc<ArcSwap<TokenSnapshot>>,
    pub mapper: Arc<ModelMapper>,
    pub catalog: Arc<ArcSwap<CatalogSnapshot>>,
    pub health: Arc<DashMap<DeploymentId, HealthState>>,
    pub rr: Arc<DashMap<ModelName, AtomicUsize>>,
    pub pipelines: Arc<Pipelines>,
    pub config: Arc<Config>,
}
```

Cloning `Context` is cheap (all fields are `Arc` or `Clone`-cheap). Layers and stages take `&Context`.

### 1.2 Envelope and state

```rust
pub struct RequestEnvelope {  // immutable per-request
    pub raw_body: Bytes,
    pub headers: HeaderMap,
    pub flavor: ApiFlavor,
    pub route: RouteKind,   // defined in types.rs: { OpenAiChat, AnthropicMessages, Models }
    pub received_at: Instant,
    pub deadline: Instant,  // received_at + TOTAL_DEADLINE_MS
}

pub struct PipelineState {  // mutable, threaded through stages
    pub model: Option<ModelName>,
    pub mapped_model: Option<ModelName>,
    pub candidates: Vec<DeploymentId>,
    pub transformed_body: Option<Bytes>,
    pub thinking_budget: Option<u32>,
    pub stream: bool,
    pub chosen_deployment: Option<DeploymentId>,
    pub attempt: u32,
}
```

### 1.3 Stage and Pipeline

```rust
#[async_trait]
pub trait Stage: Send + Sync {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error>;
}

#[async_trait]
pub trait Pipeline: Send + Sync {
    async fn handle(
        &self,
        ctx: &Context,
        env: RequestEnvelope,
    ) -> Result<Response, Error>;
}

pub struct Pipelines {
    pub openai_chat: Arc<dyn Pipeline>,
    pub anthropic_messages: Arc<dyn Pipeline>,
    pub models: Arc<dyn Pipeline>,
}
```

Each concrete pipeline holds a `Vec<Arc<dyn Stage>>` and runs them in order; the terminal stage emits the `Response`. (`Forward` is special: it both runs as a stage *and* produces the response. The `Pipeline::handle` impl runs prior stages, then calls into `Forward` which returns the response directly.)

### 1.4 Stages (3 pre-Forward + terminal Forward)

Pre-Forward (no network):

1. **`Validate`** — parses model from body, checks `stream` flag, applies content-type/size guards.
2. **`MapAndResolve`** — `mapper.legacy_upgrade(model)` → mapped name; then `mapper.resolve(mapped, &catalog)` → ordered candidate `DeploymentId`s.
3. **`TransformRequest`** *(Anthropic only)* — runs `transformers::anthropic_request` on `raw_body`, stores the result in `state.transformed_body` and `state.thinking_budget`. OpenAI pipeline skips this stage entirely.

Terminal:

- **`Forward`** — picks deployment via RR-with-health, sends request with per-attempt timeout, handles retry/cooldown, reframes SSE for Anthropic, surfaces errors in the correct flavor. Owns all I/O and the retry loop.

### 1.5 Model mapper (option b: rules-vs-facts split)

```rust
pub struct ModelMapper {
    legacy_upgrades: HashMap<ModelName, ModelName>, // static rules
    fallbacks: HashMap<ModelName, Vec<ModelName>>,  // static rules
}

impl ModelMapper {
    pub fn legacy_upgrade(&self, m: &ModelName) -> ModelName { ... }
    pub fn resolve(&self, m: &ModelName, catalog: &CatalogSnapshot)
        -> Vec<DeploymentId> { ... }  // intersect chain with live catalog
}
```

Rules are static (loaded from config); catalog is live. `resolve()` is the only place they meet.

### 1.6 Catalog refresher

Mirrors `TokenRefresher` from Tranche A:
- Bootstrap-or-die: first fetch failure → process exits non-zero.
- Subsequent failures: keep stale snapshot, increment failure counter; after `REFRESH_FAILURE_ERROR_THRESHOLD` consecutive failures, log at ERROR.
- Refresh interval has ±10% jitter.
- Honors the same `tokio::sync::watch` shutdown signal as `TokenRefresher`.

### 1.7 Health and RR

- `HealthState`: packed `AtomicU64` (cooldown_until_ms) + `AtomicU32` (failure_count).
- `is_healthy(now)` is wait-free.
- `record_failure` bumps count; once `>= HEALTH_FAILURE_THRESHOLD`, sets cooldown.
- `record_success` zeros both.
- `rr` is `DashMap<ModelName, AtomicUsize>`; `next_index(len)` modulo `len` with wraparound.

---

## §2 — Data flow

```
client request
  │
  ▼
routing/v1.rs ── per-route layer stamps ApiFlavor on req extensions ──► AuthLayer
  │                                                                       │
  │                                              (Tranche A AuthLayer reads flavor,
  │                                               returns flavor-shaped 401 on miss)
  ▼                                                                       ▼
handler builds RequestEnvelope { raw_body, headers, flavor, route, received_at, deadline }
  │
  ▼
Pipeline::handle(ctx, env)
  │
  ├── Validate          (parse model, stream flag, guards)
  ├── MapAndResolve     (legacy_upgrade → resolve against live catalog → candidates)
  ├── TransformRequest  (Anthropic only: drop model/stream, inject anthropic_version, clamp thinking)
  └── Forward
        │
        │   loop while attempt < RETRY_BUDGET and now < env.deadline:
        │     pick = rr_pick(candidates filtered by health, with least-cooldown tie-break)
        │     build upstream req:
        │        URL  = config.path_template.format(deployment_id=pick)
        │        body = state.transformed_body.unwrap_or(env.raw_body)
        │        strip client Authorization
        │        add  Authorization: Bearer <oauth_token>
        │        add  AI-Resource-Group: <from config>
        │     send with per-attempt timeout = REQUEST_TIMEOUT_MS
        │     on success:
        │        if non-streaming → return body
        │        if streaming     → if Anthropic, wrap stream in reframer; return Response
        │     on retryable failure (status in {408,425,429,500,502,503,504} or timeout):
        │        record_failure(pick); attempt++; backoff with full jitter; continue
        │     on non-retryable failure:
        │        record_failure(pick); return error in env.flavor shape
        │
        ▼
client response
```

**Path templates** live in config: `AICORE_OPENAI_PATH_TEMPLATE`, `AICORE_ANTHROPIC_PATH_TEMPLATE`. Forward never hardcodes paths.

**Idempotency boundary:** retries are safe up to the first byte forwarded to the client. Mid-stream disconnect → no retry; emit a flavor-shaped error frame and stop.

---

## §3 — Error handling

### 3.1 Variants

No new `Error` variants needed for Tranche B. The Tranche A set covers it:
- `Error::BadRequest` — Validate stage failures
- `Error::NotFound` — unknown model after mapping
- `Error::ServiceUnavailable` — all candidates unhealthy / retry budget exhausted
- `Error::Upstream { status, body }` — passthrough of non-retryable upstream error
- `Error::Internal` — unexpected (kept opaque to clients; Tranche F will tighten body-leak)

### 3.2 Flavor stamping

Errors are flavor-shaped at the boundary:
- Stages take `env.flavor` from the envelope and pass it when constructing `Error` -> `IntoResponse`.
- `AuthLayer` (Tranche A) and the `models_handler` are external to pipelines and stamp flavor themselves.

### 3.3 Forward retry decision tree

```
function forward(ctx, env, state):
    let mut last_err = None
    while state.attempt < RETRY_BUDGET:
        if Instant::now() >= env.deadline:
            return Error::ServiceUnavailable("total deadline exceeded", env.flavor)

        if state.candidates.is_empty():
            return Error::ServiceUnavailable("no candidates", env.flavor)

        // Prefer healthy; if none are healthy, fall back to the candidate with
        // the least cooldown remaining (better than refusing outright).
        let healthy: Vec<_> = state.candidates
            .iter()
            .filter(|id| ctx.health.get(id).map_or(true, |h| h.is_healthy(now)))
            .collect()

        let pick = if !healthy.is_empty() {
            rr_pick(&healthy, ctx.rr.entry(state.mapped_model.clone()))
        } else {
            state.candidates.iter()
                .min_by_key(|id| ctx.health.get(id)
                    .map(|h| h.cooldown_remaining(now)).unwrap_or(0))
                .copied().unwrap()
        };
        state.chosen_deployment = Some(pick)

        let req = build_upstream_request(ctx, env, state, pick)
        let res = ctx.upstream.execute(req)
            .timeout(REQUEST_TIMEOUT_MS)
            .await

        match res:
            Ok(r) if r.status().is_success():
                ctx.health.record_success(pick)
                return success_response(r, env.flavor, state.stream)

            Ok(r) if is_retryable(r.status()):
                ctx.health.record_failure(pick)
                last_err = Some(Error::Upstream { status: r.status(), body: r.bytes().await })
                state.attempt += 1
                sleep(backoff_with_full_jitter(state.attempt))
                continue

            Ok(r):  // non-retryable 4xx
                ctx.health.record_failure(pick)  // still cool down on hard errors
                return Error::Upstream { status: r.status(), body: r.bytes().await }
                    .with_flavor(env.flavor)

            Err(timeout_or_io):
                ctx.health.record_failure(pick)
                last_err = Some(timeout_or_io.into())
                state.attempt += 1
                sleep(backoff_with_full_jitter(state.attempt))
                continue

    // budget exhausted
    last_err.unwrap_or(Error::ServiceUnavailable("retry budget exhausted", env.flavor))
```

**Retryable status set:** `{408, 425, 429, 500, 502, 503, 504}`.
**Cooldown applies on every failure** (including non-retryable 4xx) — the deployment is misbehaving from our perspective regardless of retryability.
**Backoff:** `min(BASE * 2^attempt, MAX_BACKOFF)` multiplied by uniform `0.5..=1.0` (full jitter).

### 3.4 Mid-stream errors

Both flavors emit error frames from `Forward` (not from transformers, which are body-only):
- **OpenAI:** SSE error frame. Exact byte shape is locked during the implementation task by capturing real SAP AI Core upstream error behavior in an integration test fixture and freezing it as a golden file. The implementation task MUST produce that fixture; deferral ends with the task, not with the tranche.
- **Anthropic:** `event: error\ndata: {"type":"error","error":{...}}\n\n` then close.

Once any byte has been forwarded to the client, no retry — the error frame is the response.

### 3.5 Catalog refresher errors

- **Bootstrap fail** → `std::process::exit(1)` after logging.
- **Refresh fail** → keep stale `ArcSwap` snapshot, bump failure counter; log WARN per failure, ERROR after `REFRESH_FAILURE_ERROR_THRESHOLD` consecutive.
- Never panic the worker task.

---

## §4 — Testing strategy

### 4.1 Unit tests (in-module `#[cfg(test)]`)

| Module | Coverage focus |
|---|---|
| `model_mapper.rs` | legacy upgrades, fallback chain ordering, resolve against empty/partial catalog |
| `health.rs` | failure threshold, cooldown set/clear, concurrent atomic correctness |
| `rr.rs` | wraparound, per-model independence, fairness under concurrency |
| `transformers/anthropic_request.rs` | drop model/stream, inject version, clamp thinking, round-trip preservation |
| `transformers/anthropic_stream.rs` | chunk-boundary splits (1, 2, 5 chunks/frame), multi-frame chunks, partial trailing, malformed JSON, empty stream, mid-frame disconnect |

### 4.2 Integration tests (`tests/`, wiremock-backed)

Layout:
```
tests/
├── common/
│   ├── mod.rs           # spawn_app(), MockAiCore helper
│   ├── fixtures.rs      # canned OAuth/catalog/inference JSON
│   └── sse.rs           # SSE assertion helpers
├── openai_chat.rs
├── anthropic_messages.rs
├── models_endpoint.rs
├── pipeline_errors.rs
└── e2e_smoke.rs
```

**Pipeline error matrix (10 cases):**
1. Unknown model → 404 (flavor-shaped)
2. All candidates unhealthy → 503
3. Upstream 500 retried until budget exhausted → final 500 surfaced
4. Upstream 429 → retry succeeds on second deployment
5. Upstream 400 (non-retryable) → no retry, cooldown applied
6. Mid-stream disconnect after first byte → no retry, error frame in flavor
7. Per-attempt timeout retried; total deadline exceeded not retried
8. OAuth token expired mid-flight → refresher recovers
9. Catalog bootstrap failure → process exits non-zero
10. Catalog refresh failure repeated → stale snapshot served, ERROR logged

### 4.3 E2E smoke (`tests/e2e_smoke.rs`)

Single test covering OAuth → catalog → OpenAI non-stream → Anthropic stream → `/v1/models` → catalog rotation, all against a single wiremock instance.

### 4.4 Coverage targets

| Module | Target |
|---|---|
| `model_mapper.rs` | 100% line |
| `health.rs` | 100% branch |
| `rr.rs` | 100% branch |
| `anthropic_request.rs` | 100% branch |
| `anthropic_stream.rs` | 100% branch + chunk-boundary fuzzing |
| `pipeline/stages/*` | ≥85% line |
| `catalog.rs` | ≥85% line |
| `routing/v1.rs` | ≥80% line |

Aggregated ≥80% per the global testing rule.

### 4.5 CI shape

- `cargo test` (unit + integration in one invocation; wiremock is in-process)
- `cargo clippy -- -D warnings`
- `cargo fmt --check`
- No `sleep(N)`-based waits in tests; bounded poll-until-condition only.

### 4.6 Out of scope for Tranche B

- Real SAP AI Core endpoints (manual smoke documented in CONTRIBUTING)
- Bedrock-native passthrough beyond reframing
- Concurrent-load benchmarks
- TLS edge cases (rustls handles)

---

## §5 — File structure (new in Tranche B)

```
src/
├── context.rs                       (renamed from state.rs)
├── types.rs                         (ModelName, DeploymentId, ApiFlavor, RouteKind, ...)
├── model_mapper.rs
├── catalog.rs                       (CatalogSnapshot + CatalogRefresher)
├── health.rs                        (HealthState, threshold logic)
├── rr.rs                            (round-robin counter)
├── routing/
│   ├── mod.rs                       (extended: .merge(v1::router(ctx.clone())))
│   └── v1.rs                        (new)
├── pipeline/
│   ├── mod.rs                       (Pipeline trait, Pipelines struct, concrete pipelines)
│   ├── stage.rs                     (Stage trait, RequestEnvelope, PipelineState)
│   └── stages/
│       ├── validate.rs
│       ├── map_and_resolve.rs
│       ├── transform_request.rs
│       └── forward.rs
└── transformers/
    ├── anthropic_request.rs
    └── anthropic_stream.rs
```

Existing Tranche A files modified:
- `src/lib.rs` — `pub mod state;` → `pub mod context;`, plus new module declarations
- `src/routing/mod.rs` — merge in `v1::router`
- `src/main.rs` — construct `Context` (was `AppState`), spawn `CatalogRefresher`, build `Pipelines`

---

## §6 — Configuration additions

| Env var | Purpose | Default |
|---|---|---|
| `AICORE_OPENAI_PATH_TEMPLATE` | URL template for OpenAI inference, `{deployment_id}` placeholder | (required) |
| `AICORE_ANTHROPIC_PATH_TEMPLATE` | URL template for Anthropic inference | (required) |
| `AICORE_AI_RESOURCE_GROUP` | Header value | (required) |
| `AICORE_ANTHROPIC_VERSION` | Injected as `anthropic_version` field | `bedrock-2023-05-31` |
| `CATALOG_REFRESH_INTERVAL_MS` | Catalog refresh cadence | `300000` (5min) |
| `CATALOG_REFRESH_JITTER_PCT` | Jitter percentage | `10` |
| `REFRESH_FAILURE_ERROR_THRESHOLD` | Consecutive failures before ERROR log | `3` |
| `HEALTH_FAILURE_THRESHOLD` | Failures before cooldown | `3` |
| `HEALTH_COOLDOWN_MS` | Cooldown duration | `30000` |
| `RETRY_BUDGET` | Max retry attempts per request | `3` |
| `REQUEST_TIMEOUT_MS` | Per-attempt timeout | `60000` |
| `TOTAL_DEADLINE_MS` | End-to-end deadline | `120000` |
| `BACKOFF_BASE_MS` | Initial backoff | `100` |
| `BACKOFF_MAX_MS` | Backoff ceiling | `5000` |
| `MODEL_MAPPER_RULES_PATH` | JSON file with legacy_upgrades + fallbacks | (required) |

---

## §7 — Locked decisions (from brainstorm)

1. **Tranche scope:** OpenAI + Anthropic together (Option A).
2. **Envelope shape:** Single `RequestEnvelope` (read-only) + `PipelineState` (mutable).
3. **Stage trait:** All async (`#[async_trait]`).
4. **Pipelines storage:** Concrete struct, one field per route.
5. **Deadline propagation:** Field on `RequestEnvelope`.
6. **Flavor source:** Per-route layer stamps `ApiFlavor` on req extensions.
7. **Pricing/responses_framing:** Defer; add empty `Option`/field now to lock schema.
8. **Catalog jitter:** ±10% of base interval.
9. **Mid-stream errors:** Forward stage emits the frame (transformers stay body-only).
10. **Model mapper:** Rules-vs-facts split (option b).
11. **Context name:** Replaces `AppState` (rename `src/state.rs` → `src/context.rs`).
12. **Stage count:** 3 active (Validate, MapAndResolve, TransformRequest); Forward is the terminal.

---

## §8 — Non-goals

- Bedrock-native (non-Anthropic) passthrough
- Token caching beyond Tranche A's `ArcSwap<TokenSnapshot>`
- Request body schema validation beyond what `Validate` needs to extract `model`/`stream`
- Pricing surface on `/v1/models` (schema slot reserved, value deferred)
- Streaming for `/v1/models`
