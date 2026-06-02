# aicore-proxy (Rust) — Design Spec

**Date:** 2026-05-31
**Scope:** Full feature parity with `github.tools.sap/agent-dev/ai-core-proxy` (Node.js), excluding all Gemini-related functionality. Rust-native rewrite, not a literal port.
**Status:** Approved design (brainstorming complete)

---

## 1. Goal

Provide a SAP AI Core proxy that exposes:

- OpenAI-compatible endpoints (`/v1/chat/completions`, `/v1/models`, `/v1/embeddings`, `/v1/responses`, `/v1/audio/transcriptions`, `/v1/images/generations`)
- Anthropic-compatible endpoint (`/v1/messages`)
- Cross-provider routing (Claude via OpenAI endpoint, GPT via Anthropic endpoint)
- Perplexity Sonar via OpenAI endpoint

…all backed by a single SAP AI Core tenant (OAuth2 client_credentials), with a drop-in compatible wire surface so clients written against OpenAI / Anthropic SDKs (Claude Code, OpenAI SDK, etc.) work unchanged.

**First-class CLI compatibility targets:**

| Client       | Protocol                                                | Required endpoints                                  |
|--------------|---------------------------------------------------------|-----------------------------------------------------|
| Claude Code  | Anthropic Messages                                      | `POST /v1/messages` (streaming + non-streaming)     |
| Codex        | OpenAI Responses (preferred) / Chat Completions (fallback) | `POST /v1/responses`, `POST /v1/chat/completions` |

These two surfaces are **must-pass** acceptance gates (see §10). Configuration for the user:

```bash
# Claude Code → proxy
export ANTHROPIC_BASE_URL="http://aicore-proxy:3030"
export ANTHROPIC_AUTH_TOKEN="<one of API_KEYS>"

# Codex → proxy
export OPENAI_BASE_URL="http://aicore-proxy:3030/v1"
export OPENAI_API_KEY="<one of API_KEYS>"
```

**Non-goals:** Gemini in any form, multi-subAccount load balancing (deferred), web UI, SSL termination (run behind reverse proxy).

---

## 2. Reference behavior

The Node project (`ai-core-proxy`) is the **behavior contract**. Wire shapes, env-var names, defaults, model-name mappings, and error envelopes match it. Internal architecture is rewritten the Rust way.

Specifically retained verbatim:
- Routes, request/response JSON shapes, streaming SSE format
- Env-var names: `AICORE_CLIENT_ID`, `AICORE_CLIENT_SECRET`, `AICORE_AUTH_URL`, `AICORE_BASE_URL`, `AICORE_RESOURCE_GROUP`, `AICORE_BINDING_SECRET`, `API_KEYS`, `PORT`, `HOST`, `LOG_LEVEL`, `ALLOWED_ORIGINS`, `REQUEST_TIMEOUT_MS`, `DEPLOYMENT_CACHE_TTL_MS`, `LIST_ALL_MODELS`, `AI_CLIENT_TYPE`, `ANTHROPIC_DEFAULT_MAX_TOKENS`, `ANTHROPIC_ENABLE_PROMPT_CACHING`, `ANTHROPIC_LOG_CACHE_USAGE`, `ANTHROPIC_USE_1H_CACHE_TTL`, `STRIP_MARKDOWN_FENCES`, `ANTHROPIC_STRIP_MARKDOWN_FENCES`, `ALLOWED_REASONING_MODELS`, `REASONING_{MINIMAL,LOW,MEDIUM,HIGH}_TOKENS`, `MODEL_LEGACY_UPGRADES`, `MODEL_FALLBACKS`
- New env vars (Rust additions, see §3.2 / §3.7 / §3.9 / §3.10 / §6): `LOG_FORMAT` (`pretty`|`json`, default `pretty` in dev / `json` in containers), `REFRESH_FAILURE_ERROR_THRESHOLD` (default 3), `UPSTREAM_COOLDOWN_MS` (default 30000), `UPSTREAM_MAX_RETRIES` (default 2), `UPSTREAM_RETRY_BASE_MS` (default 200), `TOTAL_DEADLINE_MS` (default 90000), `UPSTREAM_POOL_MAX_IDLE` (default 64), `MAX_REQUEST_BODY_BYTES` (default 1048576 for JSON routes), `MAX_MULTIPART_BYTES` (default 31457280), `MULTIPART_CHUNK_BYTES` (default 65536)
- Defaults: port 3030, request timeout 60s, deployment cache TTL 5min, OAuth token safety buffer 60s, max multipart 30 MB, `AI-Client-Type` prefix `SAP_AI_Proxy_`
- Model name mapping table (data, copied verbatim)
- Anthropic request transformer rules: `anthropic_version=bedrock-2023-05-31`, top-level whitelist, schema whitelist, beta-header whitelist, thinking-budget clamp at `max_tokens=1024`
- Anthropic stream reformat: raw `data: {…}` Bedrock lines → `event: <type>\ndata: <json>\n\n`

---

## 3. Architectural ideas (the "Rust way")

### 3.1 Pipelines, not handlers
Each route maps to a `Pipeline`: an immutable, pre-composed sequence of stages applied in order.

```
Stage trait:
  fn name(&self) -> &str
  // synchronous transform of an opaque RequestEnvelope -> RequestEnvelope
  // streaming stages adapt Stream<Bytes> -> Stream<Bytes>
```

Stages:
- `Validate` — type-check + sanity-check using `serde` typed structs at the boundary
- `MapModelName` — `external → internal` via `ModelMapper`
- `ResolveDeployment` — internal name → **candidate set** (`Vec<DeploymentId>`) via the catalog snapshot. Does NOT pick — selection happens in `Forward` so retries can re-pick.
- `Transform(Request)` — one of: passthrough, openai-native (reasoning filter), anthropic-native (full Bedrock-shape transformer), openai↔anthropic, anthropic↔openai
- `Forward` — owns: filter candidates by current health (§3.9), pick via round-robin counter, execute upstream call, retry with backoff, update health on outcome. Returns the upstream response (or terminal error).
- `Transform(Response)` — symmetric to request transform; for streaming, this is a stream adapter

No base classes. Stages are composed values; pipelines for each route are constructed once at startup and stored in `AppState`.

### 3.2 Lock-free caches via `ArcSwap` + background refreshers
Two pieces of state vary at runtime:
- **OAuth token** (refreshed when ~60s from expiry)
- **Deployment catalog + pricing** (refreshed every `DEPLOYMENT_CACHE_TTL_MS`, default 5min)

Both stored in `arc_swap::ArcSwap<Snapshot>`. Reads are lock-free `load_full() -> Arc<Snapshot>`. Writes only happen from a single tokio task per cache.

**Reader discipline:** use `arc_swap::ArcSwap::load()` (returns a `Guard`, no refcount bump) for in-stage reads; reserve `load_full()` for cases where the `Arc` must outlive the current scope (e.g., handed to a spawned task or to an SSE stream that survives the request handler).

**HealthState representation (lock-free).** `HealthState` is a packed atomic so concurrent failure-writers don't contend on a `Mutex`:
```
struct HealthState {
    cooldown_until_ms: AtomicU64,   // ms-since-epoch; 0 = healthy
    failure_count:     AtomicU32,
}
```
Failure writers use `compare-and-swap` to only extend cooldown (never shorten); idempotent under correlated failures.

**Catalog shape:** `Map<ModelName, Vec<DeploymentId>>` — one model can have multiple deployments (different regions, A/B versions, replicas). The snapshot is **immutable data only**: deployment IDs, model metadata, pricing. No mutable state lives inside the `Arc<Snapshot>`.

**Mutable runtime state lives separately**, alongside the snapshot in `AppState`:
- `health: Arc<DashMap<DeploymentId, HealthState>>` — interior-mutable per-deployment health (cooldown deadline, consecutive-failure count). Survives catalog refreshes. Pruning rule: after each successful catalog refresh, the refresher computes `current_ids = snapshot deployment_ids`, then removes any `health` entry whose key is not in `current_ids`. Single sweep, runs in the catalog-refresher tokio task only — no race with readers because removal is via `DashMap::remove`, which atomically replaces the entry.
- `rr: Arc<DashMap<ModelName, AtomicUsize>>` — round-robin counter per model. Persists across snapshot swaps so we don't reset on every refresh (avoids first-deployment bias). Pruned by the same sweep keyed on `model_name`.

This split resolves the contradiction of mutating data inside an "immutable snapshot": snapshots stay pure, runtime state is keyed by `DeploymentId` independently of snapshot identity.

**Refresh discipline:**
- On startup: refreshers run once before `axum::serve` is called. If the first fetch fails the binary exits with a clear error.
- Then: each refresher loops with `tokio::time::interval(refresh_interval)` where `refresh_interval = ttl - small_jitter`.
- Stale-on-failure: on refresh error, keep serving the previous snapshot; log a `WARN`. After N consecutive failures (env `REFRESH_FAILURE_ERROR_THRESHOLD`, default 3), promote to `ERROR`.

### 3.3 Strong types at the public boundary, `serde_json::Value` in the middle
Typed:
- `ChatCompletionRequest` (fields the proxy reads: `model`, `messages`, `stream`, `reasoning_effort`)
- `MessagesRequest` (fields: `model`, `messages`, `system`, `stream`, `max_tokens`, `tools`, `thinking`, `metadata`, `tool_choice`, `temperature`, `top_p`)
- `ModelsResponse`, `Model`, `Pricing`
- `Error` envelope (OpenAI-shaped vs Anthropic-shaped)

Untyped (forwarded as-is):
- The full request body when passing through (we only **read** the fields we route on; we don't drop unknown fields).
- Provider-specific extensions inside `messages[].content[]` (image blocks, tool-use blocks, …) — represented as `serde_json::Value`.

**Hot-path: avoid double parsing.**
- Passthrough pipelines (e.g. §5.1 OpenAI native) keep the original request as `Bytes` and forward it to upstream verbatim. Only the routing fields are extracted via a typed struct using `#[serde(borrow)]` + `RawValue` so we never re-serialize the full body.
- Transforming pipelines (anthropic-native, openai↔anthropic) parse to `serde_json::Value` once, mutate, and re-serialize once. Total: one parse + one serialize on the hot path. The typed boundary struct shares this single parse via `serde::Deserialize` impls that accept `&Value` or by extracting routing fields before the full transform.

### 3.4 End-to-end streaming
- `reqwest::Response::bytes_stream()` → optional transform stream → `axum::body::Body::from_stream(...)`
- Transform streams use `futures::StreamExt::scan` to carry per-line buffers for SSE reformatting (Bedrock's `data: …\n` → proper `event: <type>\ndata: <json>\n\n`).
- Cancel-on-disconnect is automatic: dropping the response future drops the upstream `reqwest` future, closing the upstream connection.
- No `Buffer.concat`-style accumulation. `bytes::Bytes` only, ref-counted slices.

### 3.5 State holder: `AppState`, no outer `Arc`
```
#[derive(Clone)]
struct AppState {
    config:    Arc<Config>,           // immutable after startup
    mapper:    Arc<ModelMapper>,      // immutable (table-driven)
    upstream:  reqwest::Client,       // already Arc<…> internally
    tokens:    Arc<ArcSwap<TokenSnapshot>>,
    catalog:   Arc<ArcSwap<CatalogSnapshot>>,  // immutable data only
    health:    Arc<DashMap<DeploymentId, HealthState>>,    // §3.2 sibling
    rr:        Arc<DashMap<ModelName, AtomicUsize>>,       // §3.2 sibling
    pipelines: Arc<Pipelines>,        // pre-composed per route
}
```
axum clones `AppState` per request — cheap (each field clone is an atomic increment). No `Arc<AppState>` wrapper.

### 3.6 Errors
Single `thiserror::Error` enum:
```
enum ApiFlavor { OpenAI, Anthropic }   // selects the response error envelope shape

enum Error {
    Config(String),
    Auth(AuthFailure),
    ModelNotFound(String),
    Upstream { status: StatusCode, body: Bytes, source: ApiFlavor },
    Transform(String),
    Timeout(Duration),
    BadRequest(String),
    Internal(String),
}
```
`impl IntoResponse for Error` chooses the OpenAI-shaped envelope or the Anthropic-shaped envelope based on the originating route (carried in a request extension). One central place to format errors; no global Express handler ordering footgun.

### 3.6.1 Auth header acceptance
The `AuthLayer` accepts API keys from any of these headers, in this precedence:

1. `Authorization: Bearer <key>` (OpenAI SDK / Codex convention)
2. `x-api-key: <key>` (Anthropic SDK / Claude Code convention)
3. `anthropic-auth-token: <key>` (alternate Claude Code header)

**Hot-path discipline:** only the **highest-precedence header that is present** is checked — absent headers are not compared. Once the candidate header is selected, the value runs against each entry in `API_KEYS` with constant-time comparison until match or exhaustion. This bounds per-request auth cost to `O(N_keys)`, not `O(3 × N_keys)`. All three headers are checked against the same `API_KEYS` pool (single-pool design — keys are not scoped per provider). The CLI compatibility table in §1 only works if all three forms are accepted on every authenticated route.

### 3.7 Logging
`tracing` + `tracing-subscriber`:
- Span per request: fields `request_id`, `route`, `model`, `deployment_id`, `upstream_url`, `status`, `latency_ms`.
- `LOG_LEVEL` env mapped to `EnvFilter` (silent / error / warn / info / debug).
- `LOG_FORMAT={pretty|json}` toggle; default pretty in dev, json in containers.

### 3.8 Configuration
`figment` providers in this order (highest precedence first):
1. `AICORE_BINDING_SECRET` JSON (K8s service binding)
2. Individual env vars (`AICORE_CLIENT_ID`, …)
3. Defaults

Result deserializes into a single `Config` struct; if invalid, the binary fails fast with a precise `serde` error path.

### 3.9 Upstream resilience

Lessons from `sap-ai-core-llm-proxy`. These are baked into the `Forward` stage so individual pipelines don't reimplement them.

**Per-deployment health & cooldown.** When `Forward` returns `429` or `5xx`, the corresponding deployment's `HealthState` (§3.2 sibling map) is marked unhealthy with a cooldown deadline. Subsequent requests filter unhealthy deployments first. If all candidates are cooling down, pick the one with the **smallest remaining cooldown** (`cooldown_until - now`) and try anyway — defined deterministically to avoid thundering-herd onto a single deployment under skewed traffic. Cooldown window: env `UPSTREAM_COOLDOWN_MS` (default 30s) for 5xx; for 429, honor `Retry-After` (parsed as either decimal seconds OR HTTP-date per RFC 9110, capped at 5 min).

**Deployment selection.** When the candidate set has ≥1 healthy entry, pick via round-robin from the per-model `AtomicUsize` counter in `AppState.rr` (§3.2). On retry, **always advance the counter** to pick a different deployment if one exists.

**Idempotent-retry assumption.** POSTs to chat/messages/responses are NOT inherently idempotent at the HTTP level, but they ARE safe to retry **if no response bytes have been forwarded to the client yet**. We treat "first body byte sent to the client" as the irreversibility boundary. Retry semantics:

| State | Retry allowed? |
|---|---|
| Connection error before headers | yes |
| 429 / 5xx response, status received, no body forwarded | yes |
| 200 response, headers forwarded, no body bytes yet | no (already committed to client) |
| Streaming, ≥1 body byte forwarded, upstream then errors mid-stream | no — emit framed error event matching the route flavor (`event: error\ndata: {...}\n\n` for Anthropic, `response.failed` for Responses, `data: {error:...}\n\ndata: [DONE]\n\n` for Chat Completions). Log at WARN with `request_id`. |
| 200 with immediate SSE error frame, before any forward | no — pass through; client sees the error |

Retry budget: `UPSTREAM_MAX_RETRIES` (default 2). Backoff: exponential starting at `UPSTREAM_RETRY_BASE_MS` (default 200ms), with full jitter.

**Timeout semantics — two distinct knobs:**
- `REQUEST_TIMEOUT_MS` (default 60000) — per-attempt timeout passed to `reqwest::Client::timeout()`. Bounds a single upstream call.
- `TOTAL_DEADLINE_MS` (default 90000) — total wall-clock budget across all retries for one client request. The retry loop checks remaining budget before each attempt and aborts early if backoff would exceed it.

These were a single value in earlier drafts; splitting them removes the "one value can't be both per-attempt and total" ambiguity.

**Fail-all-cooling-down case.** If the "smallest remaining cooldown" pick also returns 429/5xx after retries are exhausted, surface upstream's response unchanged (status + body + headers). We do not synthesize a 503 — clients should see the real upstream signal.

**Thundering-herd mitigation when all cooling down.** Among entries with smallest remaining cooldown (often a tie), use the same per-model round-robin counter (§3.2) to break the tie, plus ±10% jitter applied to each cooldown deadline at write time. Avoids all concurrent requests piling onto one deployment.

**Rate-limit header pass-through.** Forward `x-ratelimit-*`, `retry-after`, and provider-specific quota headers (e.g. `anthropic-ratelimit-*`) from upstream to client unchanged. Claude Code and Codex react to these — silently dropping them degrades client behavior.

### 3.10 Body limits and multipart handling

- **Default per-request body limit:** 1 MB for JSON routes, applied via `tower-http::limit::RequestBodyLimitLayer` mounted globally with per-route overrides.
- **Multipart routes** (`/v1/audio/transcriptions`): 30 MB cap retained from the Node project. Multipart parsing is **bounded streaming**, not full-buffer: parts are streamed into the upstream request body as they arrive (`reqwest::multipart::Form` driven by an async stream of parts). Memory ceiling per request is the size of one field metadata + one rolling chunk buffer (`MULTIPART_CHUNK_BYTES`, default 65536). Upstream POST uses chunked transfer encoding (no `Content-Length` precomputation).
- **Back-pressure:** if the upstream is slower than the client, axum's body stream applies natural back-pressure; we don't accumulate the inbound multipart in memory while waiting.

---

## 4. Module / crate layout

Single binary crate. Internal modules; no internal sub-crates yet (split later if needed).

```
src/
├── main.rs                      // cli, dotenv, tracing init, build state, axum::serve
├── config/
│   ├── mod.rs                   // Config struct + figment loader
│   └── api_keys.rs              // API_KEYS env parsing
├── error.rs                     // Error enum + IntoResponse
├── auth/
│   ├── mod.rs                   // AuthLayer (tower middleware)
│   └── timing_safe.rs           // constant-time comparison
├── upstream/
│   ├── mod.rs                   // reqwest::Client builder, headers, URLs
│   ├── token.rs                 // TokenSnapshot, TokenRefresher
│   ├── catalog.rs               // CatalogSnapshot, CatalogRefresher, pricing fetch
│   └── inference_url.rs         // build_openai_url / build_anthropic_url
├── routing/
│   ├── mod.rs                   // axum Router builder
│   └── model_family.rs          // detect_family(model_name) -> Family enum
├── pipelines/
│   ├── mod.rs                   // Stage trait, Pipeline, registry
│   ├── openai_native.rs
│   ├── anthropic_native.rs
│   ├── openai_via_anthropic.rs
│   ├── anthropic_via_openai.rs
│   ├── perplexity.rs
│   ├── embeddings.rs
│   ├── responses.rs
│   ├── whisper.rs               // multipart parse + re-encode
│   └── images.rs
├── transformers/
│   ├── mod.rs
│   ├── anthropic_request.rs     // Bedrock-shape transformer + clamp_thinking + tool sanitization
│   ├── anthropic_stream.rs      // Bedrock SSE → event-SSE
│   ├── openai_to_anthropic_request.rs
│   ├── openai_to_anthropic_response.rs
│   ├── openai_to_anthropic_stream.rs
│   ├── anthropic_to_openai_request.rs
│   ├── anthropic_to_openai_response.rs
│   ├── anthropic_to_openai_stream.rs
│   ├── openai_message_validator.rs
│   ├── anthropic_message_validator.rs
│   ├── reasoning.rs             // ALLOWED_REASONING_MODELS filter, REASONING_*_TOKENS
│   ├── responses_request.rs     // /v1/responses request shape (§5.4): reasoning filter, input pass-through
│   ├── responses_stream.rs      // /v1/responses SSE event-type validation
│   ├── chat_to_responses.rs     // OPTIONAL fallback path if SAP AI Core lacks native responses for a model
│   ├── responses_to_chat.rs     // OPTIONAL inverse
│   ├── stop_sequences.rs        // shape normalization
│   └── json_schema.rs           // $ref resolver, key whitelist
├── model_mapper/
│   ├── mod.rs                   // toExternal / toInternal
│   ├── mappings.rs              // static MODEL_NAME_MAPPINGS table (no Gemini)
│   └── overrides.rs             // legacy_upgrades + fallbacks (env-driven)
├── multipart.rs                 // tiny multipart codec for whisper
├── state.rs                     // AppState struct
└── types/
    ├── mod.rs
    ├── openai.rs
    ├── anthropic.rs
    └── models.rs
```

---

## 5. Data flow walkthroughs

### 5.1 Streaming `POST /v1/chat/completions` with model `gpt-4o`

1. Tower `AuthLayer` validates Bearer/x-api-key (timing-safe).
2. Handler parses JSON to `ChatCompletionRequest`. Detects family `OpenAI`. Selects `openai_native` pipeline.
3. `Validate` checks message shapes.
4. `MapModelName`: `gpt-4o` is its own internal name (table identity).
5. `ResolveDeployment`: read `catalog.load_full()` (lock-free), find healthy deployments for `gpt-4o`. If none → `Error::ModelNotFound`. Pick one via round-robin over the healthy subset (§3.9).
6. `Transform(Request)`: apply reasoning filter (drop `reasoning_effort` if model not in allow-list).
7. `Forward`: build URL `…/v2/inference/deployments/{id}/chat/completions?api-version=2024-12-01-preview`. Get token via `tokens.load_full()`. POST body to upstream.
8. `Transform(Response)`: passthrough.
9. Return `Body::from_stream(response.bytes_stream())`.
10. Span closes; `latency_ms`, `status`, `model`, `deployment_id` recorded.

### 5.2 Streaming `POST /v1/messages` with model `claude-sonnet-4-5-20250929`

1. Auth.
2. Handler parses to `MessagesRequest`. Family `Anthropic`. Selects `anthropic_native` pipeline.
3. `Validate` runs `AnthropicMessageValidator` (block-shape rules).
4. `MapModelName`: external `claude-sonnet-4-5-20250929` → internal `anthropic--claude-4.5-sonnet` (apply legacy_upgrades + fallbacks first).
5. `ResolveDeployment`: find deployment id.
6. `Transform(Request)`: full Anthropic request transformer:
   - drop `model`, `stream`
   - inject `anthropic_version: "bedrock-2023-05-31"`
   - whitelist top-level keys + sanitize `metadata` to `{user_id}`
   - sanitize tools (`tool_search_*` kept as `{type, name}`; standard tools whitelisted to `{name, description, input_schema}` with recursive JSON-Schema key whitelist)
   - cache control: keep & normalize if caching enabled, strip otherwise; 1h TTL only on Claude 4.5+
   - clamp thinking: drop if `max_tokens < 1024`; reduce budget to `max_tokens-1` if too large
   - collect beta headers (tool-search if applicable) intersected with Bedrock-supported set
7. `Forward`: URL `…/invoke-with-response-stream`. Headers include `Authorization`, `Content-Type: application/json`, `AI-Resource-Group`, `AI-Client-Type`.
8. `Transform(Response)`: stream adapter — buffers per line; on each `data: {json}` line, emits `event: {json.type}\ndata: {json}\n\n`.
9. Stream into the axum response.

### 5.3 `POST /v1/messages` with model `gpt-5` (cross-provider)

Pipeline: `openai_via_anthropic`. The Anthropic Messages shape is converted to OpenAI Chat Completions, forwarded, and the response converted back. The Node reference (`anthropic-to-openai-{request,response,stream}.js`) is the contract; rule list below.

**Request transform (Anthropic → OpenAI Chat Completions):**
1. **System prompt:** Anthropic `system` (string OR array of `{type:"text", text}` blocks, optionally with `cache_control`) → flatten to one OpenAI `messages[0]` with `role:"system"`, content = concatenated text. Cache markers are dropped on the OpenAI side (no equivalent).
2. **Messages array:** for each Anthropic message:
   - `role:"user"` with string content → `{role:"user", content: <string>}`
   - `role:"user"` with content blocks → walk blocks:
     - `{type:"text", text}` → `{type:"text", text}`
     - `{type:"image", source:{type:"base64", media_type, data}}` → `{type:"image_url", image_url:{url: "data:<media_type>;base64,<data>"}}`
     - `{type:"tool_result", tool_use_id, content}` → emits a separate OpenAI message `{role:"tool", tool_call_id: <tool_use_id>, content: <stringified content>}`
   - `role:"assistant"` with content blocks:
     - `text` blocks → concatenated into `content` string
     - `tool_use` blocks → emitted as `tool_calls: [{id, type:"function", function:{name, arguments: JSON.stringify(input)}}]`
3. **Top-level params mapping:**
   - `max_tokens` → `max_completion_tokens` (for reasoning models) or `max_tokens` (legacy)
   - `temperature`, `top_p`, `stop_sequences→stop` → straight rename
   - `stream` → straight passthrough
   - `tools: [{name, description, input_schema}]` → `tools: [{type:"function", function:{name, description, parameters: input_schema}}]`
   - `tool_choice`: `{type:"auto"}`/`{type:"any"}`/`{type:"tool", name}` → `"auto"`/`"required"`/`{type:"function", function:{name}}`
   - `thinking`/`metadata`/`anthropic_version` → dropped (no OpenAI equivalent)
4. **Reasoning effort:** if model is in `ALLOWED_REASONING_MODELS`, derive `reasoning_effort` from `thinking.budget_tokens` using `REASONING_{MINIMAL,LOW,MEDIUM,HIGH}_TOKENS` thresholds.

**Response transform (OpenAI Chat Completions → Anthropic Messages):**
1. `choices[0].message.content` (string) → Anthropic `content: [{type:"text", text}]`
2. `choices[0].message.tool_calls[]` → append `{type:"tool_use", id: tc.id, name: tc.function.name, input: JSON.parse(tc.function.arguments)}` to content array
3. `usage.{prompt_tokens, completion_tokens}` → `usage.{input_tokens, output_tokens}`
4. `finish_reason` mapping: `stop`→`end_turn`, `length`→`max_tokens`, `tool_calls`→`tool_use`, `content_filter`→`stop_sequence`
5. Synthesize Anthropic envelope: `{id, type:"message", role:"assistant", model: <original_external_name>, content, stop_reason, stop_sequence:null, usage}`

**Streaming transform (OpenAI SSE → Anthropic event-SSE):** state machine reconstructs Anthropic's event sequence:
- First chunk → emit `message_start` (synthesized from chunk's `id`, `model`)
- For each new content type (text or tool_call): emit `content_block_start`
- For each delta: emit `content_block_delta` with `text_delta` or `input_json_delta`
- On content type change or finish: emit `content_block_stop`
- Final chunk → emit `message_delta` (with `stop_reason`, `usage`) + `message_stop`

**Inverse pipeline `anthropic_via_openai`** (e.g. `POST /v1/chat/completions` with `claude-sonnet-*`): mirror image — apply the inverse rules at each step. Rule list lives in `transformers/openai_to_anthropic_{request,response,stream}.rs` (§4).

**Rule fidelity:** for each rule above, a snapshot test in `tests/snapshots/cross_provider/` pins the input → output mapping. New corner cases get added as snapshots, not as ad-hoc patches.

### 5.4 Streaming `POST /v1/responses` (Codex)

Codex prefers the Responses API. The pipeline is `responses` (§4 → `pipelines/responses.rs`).

1. Auth (§3.6.1 — accepts `Authorization: Bearer`, `x-api-key`, or `anthropic-auth-token`).
2. Handler parses to `ResponsesRequest` (typed boundary fields: `model`, `input`, `stream`, `tools`, `tool_choice`, `reasoning`, `previous_response_id`, `store`, `instructions`, `temperature`, `top_p`, `max_output_tokens`).
3. `MapModelName` (e.g. `gpt-5` → `gpt-5`, `o3` → `o3`).
4. `ResolveDeployment` returns candidate set.
5. `Transform(Request)`:
   - Reasoning filter (§4 → `transformers/reasoning.rs`): drop `reasoning` if model not in `ALLOWED_REASONING_MODELS`.
   - Pass-through for `input` array — Responses API uses typed input items (`message`, `function_call`, `function_call_output`, `reasoning`); we forward unchanged. Reasoning items with encrypted content survive round-trip when `store=false` (Codex relies on this).
   - Tool spec pass-through; we don't re-shape the OpenAI tool format.
6. `Forward` (§3.9): build URL `…/v2/inference/deployments/{id}/responses?api-version=…`. Standard headers (Authorization, AI-Resource-Group, AI-Client-Type).
7. `Transform(Response)`: **byte-passthrough by default**. SAP AI Core is *expected* to emit Responses-API SSE in canonical OpenAI framing (`event: <type>\ndata: <json>\n\n`); we forward `bytes_stream()` unchanged into `Body::from_stream(...)`. No line buffering, no per-event parse on the streaming hot path.

   **Framing detection (handles the assumption explicitly):** at startup, the `CatalogRefresher` issues one tiny probe request against any deployment exposing `/responses` (a 1-token `input` with `stream:true`) and inspects the first chunk:
   - If the first non-empty line begins with `event:` → set `responses_framing = Canonical`, use byte-passthrough (default)
   - If it begins with raw `data:` → set `responses_framing = BedrockRaw`, attach the same reframer used in `transformers/anthropic_stream.rs`
   - On probe failure → log WARN, default to `Canonical`, retry probe on next catalog refresh

   The probe result lives on the `CatalogSnapshot`; the pipeline reads it once and selects the adapter. This converts the previous "assumption that breaks until a smoke test runs" into runtime self-detection.
8. Stream into the axum response. Reasoning items are forwarded to the client verbatim (Codex stores them by `previous_response_id` for the next turn).

**Critical for Codex parity:** the `reasoning` field on outgoing requests, encrypted reasoning items in the response stream, and `previous_response_id` continuity must all survive. These are the most common compatibility breakage points.

---

## 6. Concurrency / lifecycle

- `main.rs`:
  1. `dotenvy::dotenv()` (CWD)
  2. Init `tracing-subscriber`
  3. Load `Config`
  4. Build `reqwest::Client` with: rustls-tls, `connect_timeout` (default 5s), per-attempt `timeout` = `REQUEST_TIMEOUT_MS`, `pool_max_idle_per_host` (env `UPSTREAM_POOL_MAX_IDLE`, default 64), HTTP/2 keepalive enabled, `tcp_nodelay`. The total per-request deadline (`TOTAL_DEADLINE_MS`, §3.9) is enforced separately by the retry loop, not by reqwest.
  5. `TokenRefresher::bootstrap(&config, &http).await?` → seeds the `ArcSwap<TokenSnapshot>`
  6. `CatalogRefresher::bootstrap(&config, &http, &tokens).await?` → seeds the `ArcSwap<CatalogSnapshot>`
  7. Spawn `tokio::spawn(token_refresher.run())` and `tokio::spawn(catalog_refresher.run())`
  8. Build `Router::new().with_state(app_state)`
  9. Bind, `axum::serve(listener, router).with_graceful_shutdown(shutdown_signal()).await`

- Graceful shutdown: SIGTERM/SIGINT trigger `with_graceful_shutdown`. Background refreshers stop on shutdown via `tokio::select!` against a watch channel.

---

## 7. Testing strategy

### 7.1 Layers
- **Unit** — pure transformers (request, response, stream). Property-test JSON-Schema sanitization with `proptest`. Snapshot-test the Bedrock-shape output of `anthropic_request::transform` against a corpus of recorded inputs.
- **Component** — `Pipeline` end-to-end with the upstream stubbed (a `reqwest::Client` pointed at a `wiremock` server).
- **Integration** — full binary against `wiremock`; smoke-test all routes including streaming (assert SSE event shape, assert cancel-on-disconnect actually closes the upstream connection).
- **Contract** — replay a recorded interaction trace from the Node proxy (request → upstream-mock → response) and assert byte-equal output where possible.
- **CLI compatibility** — record live sessions from Claude Code (`/v1/messages`) and Codex (`/v1/responses` and `/v1/chat/completions`) against the official upstreams, replay them against the proxy with upstream stubbed, and assert the client treats responses as valid. Covers: streaming SSE event ordering, tool-call round-trips, reasoning items (Codex `o3`/`gpt-5`), prompt-caching headers (Claude Code), and cancel-on-disconnect.

### 7.2 Tooling
- `cargo test` for unit/component
- `cargo nextest` for parallel integration runs in CI
- `wiremock` crate for HTTP stubs
- `insta` for snapshot tests on transformer output
- `proptest` for schema sanitization fuzzing

### 7.3 Coverage targets
- Transformers: ≥90% line, ≥80% branch
- Pipelines: ≥80% line
- Routes: smoke-tested 100%

---

## 8. Build / runtime / deployment

- `cargo build --release` produces a single binary
- `Dockerfile` — multi-stage, distroless final image (~15 MB)
- Health endpoint: `GET /` returns 200 with version + commit (used as the "home" endpoint replacing the Node `home-routes.js`)
- Config errors → exit code 78 (`EX_CONFIG`) for clarity
- No SSL termination in-process (use a sidecar reverse proxy / ingress)

---

## 9. Open questions deliberately deferred

- Multi-subAccount load balancing (Project B's signature feature) — not in scope for v1; structure pipelines + `Upstream` so that adding a tenant-router stage later is non-breaking.
- A web UI / homepage template — out of scope.
- Prompt-caching usage analytics — log only; no metrics export in v1.
- Prometheus metrics — defer; `tracing` provides enough for v1.

---

## 10. Acceptance criteria

A v1 release is complete when:
- All endpoints in §1 respond correctly to a corpus of recorded real-world client requests (Claude Code, OpenAI SDK, curl smoke tests).
- **Claude Code CLI compatibility — concrete pass criteria:**
  - A real Claude Code session points at the proxy via `ANTHROPIC_BASE_URL` and completes: (a) plain chat, (b) at least one tool-use round-trip with `tool_use` + `tool_result` blocks, (c) a cancelled mid-stream request closes the upstream `reqwest` connection within 500 ms (verified via wiremock connection-close hook).
  - SSE event sequence for a tool-use round-trip matches Anthropic's published order: `message_start` → `content_block_start` → `content_block_delta`* → `content_block_stop` → `message_delta` → `message_stop`. Asserted byte-equivalent against a recorded `api.anthropic.com` capture (modulo `id`, `created_at`, `model`).
  - `anthropic-ratelimit-*` and `retry-after` headers from upstream are visible in the client-side response.
  - Prompt-caching: with `ANTHROPIC_ENABLE_PROMPT_CACHING=true`, `cache_control` blocks survive request transformation AND survive a forced retry path (verified by injecting a transient 502 in wiremock and asserting the second attempt still carries `cache_control`).
- **Codex CLI compatibility — concrete pass criteria:**
  - A real Codex session points at the proxy via `OPENAI_BASE_URL` and completes: (a) Responses-API mode with `o3` or `gpt-5`-class model, including encrypted reasoning items round-trip across two turns via `previous_response_id`; (b) Chat-Completions fallback mode for non-reasoning models; (c) tool calls with streaming `function_call_arguments.delta` events.
  - SSE event sequence for `/v1/responses` matches OpenAI's documented event types (§5.4) byte-equivalent against a recorded `api.openai.com` capture.
  - `x-ratelimit-*` headers from upstream are visible client-side.
- Streaming works end-to-end for OpenAI and Anthropic native + cross-provider modes.
- `/v1/models` matches the Node proxy's output for the same SAP AI Core tenant (modulo Gemini entries).
- Token + catalog refreshers handle a transient upstream failure (we keep serving the previous snapshot, log a warning, recover on the next interval).
- Per-deployment health: an injected upstream 503 on one deployment causes subsequent requests to skip it for `UPSTREAM_COOLDOWN_MS`; a healthy alternate (when present) is selected; the unhealthy one is retried after the cooldown.
- API key auth rejects bad keys in constant time. All three auth header forms (§3.6.1) are accepted on every authenticated route.
- Unit + component + integration + CLI-compatibility test suites all green in CI.
- Docker image < 30 MB. Cold-start defined as `binary exec → first 200 OK on `/health`` (excludes blocking bootstrap fetches in §6 because those depend on upstream latency); target < 200 ms on a developer laptop with bootstrap mocked.

---

## 11. Capacity targets & load model

The defaults in §3.9 / §3.10 / §6 are sized against this expected workload. If actual workload differs by >2×, retune.

| Dimension | v1 target |
|---|---|
| Concurrent in-flight requests (per instance) | 200 |
| Sustained request rate | 50 RPS |
| Burst peak | 200 RPS for 30s |
| P50 added proxy latency (excl. upstream) | < 5 ms |
| P99 added proxy latency (excl. upstream) | < 25 ms |
| Streaming requests as % of total | ≥ 80% |
| Largest expected request body (JSON) | 256 KiB typical, 1 MiB cap |
| Largest expected request body (multipart) | 30 MiB |
| Memory ceiling (resident) | 256 MiB under burst |
| CPU ceiling | 1 vCPU sustained, 2 vCPU under burst |

**Why these defaults follow:**
- `UPSTREAM_POOL_MAX_IDLE=64` is sized for ~200 concurrent in-flight against one upstream host (HTTP/2 multiplexing carries the rest)
- `TOTAL_DEADLINE_MS=90000` accommodates `REQUEST_TIMEOUT_MS=60000` per attempt + 2 retries with backoff
- `MULTIPART_CHUNK_BYTES=65536` keeps per-multipart-request memory at ~64 KiB regardless of file size; 200 concurrent multipart uploads = ~13 MiB total upload buffering

**Validation:** §7 integration suite includes a load test (`tests/load/`) using `goose` or equivalent, asserting:
1. 200 RPS sustained for 60s with 0% proxy-induced 5xx
2. P99 added latency < 25 ms with upstream stubbed at 100 ms response time
3. RSS stable (no leaks) over 10-minute soak

Failing this gate is a release blocker.

---
