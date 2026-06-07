# aicore-proxy

A Rust proxy that fronts SAP AI Core with OpenAI- and Anthropic-compatible APIs.
Drop-in target for clients written against OpenAI SDK, Anthropic SDK, Claude Code,
and Codex CLI — they connect to the proxy unchanged and the proxy translates to
SAP AI Core's deployment-scoped endpoints.

## Endpoints

- `GET  /health`               — liveness + version
- `GET  /v1/models`            — SAP AI Core deployment catalog (OpenAI-shaped)
- `POST /v1/chat/completions`  — OpenAI Chat Completions (streaming + non-streaming)
- `POST /v1/responses`         — OpenAI Responses API (translated to Chat Completions)
- `POST /v1/messages`          — Anthropic Messages (streaming + non-streaming)

---

## 1. Quick start

### Prerequisites

- Rust **1.83** (pinned via `rust-toolchain.toml` — `rustup` will pick it up)
- An SAP AI Core service key (client credentials) **or** a `AICORE_BINDING_SECRET`
  JSON blob (Cloud Foundry / K8s service binding shape)
- A `model_mapper` rules JSON file (see below)

### 1.1 Configure environment

Copy the example file and fill in real credentials:

```bash
cp .env.example .env
$EDITOR .env
```

Minimum required variables:

```bash
# SAP AI Core OAuth2 client credentials
AICORE_CLIENT_ID=...
AICORE_CLIENT_SECRET=...
AICORE_AUTH_URL=https://<tenant>.authentication.sap.hana.ondemand.com/oauth/token
AICORE_BASE_URL=https://api.ai.<region>.ml.hana.ondemand.com

# Client API keys (JSON array). Clients present any one of these as the bearer.
API_KEYS=[{"key":"sk-replace-me","label":"local-dev"}]

# Model mapping rules (legacy renames + fallback chains)
MODEL_MAPPER_RULES_PATH=/path/to/rules.json
```

`AICORE_BINDING_SECRET` (a single JSON blob) is an alternative to the four
`AICORE_*` credential fields and takes precedence when set.

### 1.2 Provide the model-mapper rules file

Required (`MODEL_MAPPER_RULES_PATH`). Schema:

```json
{
  "legacy_upgrades": {
    "gpt-4": "gpt-4o"
  },
  "fallbacks": {
    "gpt-4o":      ["gpt-4o"],
    "claude-3-5":  ["claude-3-5"]
  }
}
```

- `legacy_upgrades`: one-shot client-name → canonical-name renames.
- `fallbacks`: canonical-name → ordered candidate list. Resolved against the live
  catalog snapshot; entries that don't currently exist are filtered out.

### 1.3 Build and run

```bash
cargo build --release
./target/release/aicore-proxy
# server listens on 0.0.0.0:3030 by default
```

Or in development:

```bash
cargo run
```

### 1.4 Smoke test

```bash
# Liveness
curl -s http://localhost:3030/health

# Catalog (note: bearer is one of your API_KEYS, not an SAP token)
curl -s -H "Authorization: Bearer sk-replace-me" \
     http://localhost:3030/v1/models

# Chat completion
curl -s -H "Authorization: Bearer sk-replace-me" \
     -H "Content-Type: application/json" \
     -d '{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}' \
     http://localhost:3030/v1/chat/completions
```

### 1.5 Pointing CLI clients at the proxy

```bash
# Claude Code → proxy
export ANTHROPIC_BASE_URL="http://localhost:3030"
export ANTHROPIC_AUTH_TOKEN="sk-replace-me"

# Codex CLI / OpenAI SDK → proxy
export OPENAI_BASE_URL="http://localhost:3030/v1"
export OPENAI_API_KEY="sk-replace-me"
```

### 1.6 Tests

```bash
cargo test                                       # full suite (lib + integration)
cargo test --features test-helpers               # health & binary smoke tests
cargo clippy --all-targets -- -D warnings        # lint gate
cargo fmt --all -- --check                       # format gate
```

---

## 2. Troubleshooting

### Startup

| Symptom | Likely cause | Fix |
|---|---|---|
| `config load failed` (exit 78) | Missing required env var, malformed `AICORE_BINDING_SECRET`, or bad URL | Re-check `.env`; `AICORE_BINDING_SECRET` must be valid JSON; `AUTH_URL`/`BASE_URL` must parse as URLs |
| `API_KEYS pool is empty — refusing to start` | `API_KEYS` unset or empty array | Set `API_KEYS=[{"key":"sk-..."}]` |
| `required environment variable MODEL_MAPPER_RULES_PATH is not set` | Var missing | Point it at a rules JSON (schema in §1.2) |
| `bind failed` | Port already in use, or insufficient privileges (<1024) | Change `PORT`, free the port, or run with appropriate caps |

### Auth (proxy ↔ client)

| Symptom | Cause |
|---|---|
| `401 invalid_api_key` (OpenAI envelope) or `authentication_error` (Anthropic envelope) | Bearer not in `API_KEYS`; check the exact JSON shape and that `Authorization: Bearer …` is sent |
| `401 missing_api_key` | No `Authorization` / `x-api-key` header on the request |

The auth check is timing-safe (compares all candidates) and rejects per-flavor —
OpenAI/Responses routes return an OpenAI envelope, Anthropic routes return the
Anthropic shape. **Health endpoint is unauthenticated** by design.

### Auth (proxy ↔ SAP AI Core)

| Symptom | Cause | Fix |
|---|---|---|
| Repeated upstream 401 / 403 | OAuth token couldn't refresh; clientid/secret invalid; auth URL wrong | Verify creds at the SAP cockpit; check logs for `token refresh failed` |
| Endless `token refresh failed` then degraded health | Auth endpoint outage or clock skew | Check `AICORE_AUTH_URL`; system clock should match real time within seconds |

Token refresh runs in a background task with a `TOKEN_SAFETY_BUFFER_MS` (default
60 s) so requests never use a token in its last minute of validity.

### Catalog / models

| Symptom | Cause | Fix |
|---|---|---|
| `/v1/models` returns `{"data": []}` | Catalog refresher hasn't completed first fetch, or SAP returned an empty deployment list | Wait one refresh cycle (default 5 min, jittered), or check `REFRESH_FAILURE_ERROR_THRESHOLD` warnings in logs |
| `model_not_found` for a model the SAP project hosts | `MODEL_MAPPER_RULES_PATH` lacks a `fallbacks` entry covering it | Add the canonical name to `fallbacks` (even as `["self"]`) |
| Anthropic-deployment errors against `/v1/responses` | Responses translator only covers Chat-Completions-shaped backends | Send only GPT-class deployments to `/v1/responses`; use `/v1/messages` for Claude |

### Per-deployment health / cooldown

When a deployment fails `HEALTH_FAILURE_THRESHOLD` (default 3) times in a row,
it's parked for `HEALTH_COOLDOWN_MS` (default 30 s). The forwarder skips
cooled-down deployments while picking the next candidate from the fallback chain.
A successful response resets failures atomically.

If **all** candidates are cooling down, the forwarder will pick one anyway
rather than fail outright — but you'll see `upstream_error` in logs. Investigate
the underlying outage instead of bumping the cooldown blindly.

### Streaming / SSE

| Symptom | Cause |
|---|---|
| Client hangs on `/v1/responses` stream after a few events | Upstream produced a header-then-error pattern; the reframer now synthesizes a terminal `response.failed` and closes — make sure your client honors the `event: response.failed` frame |
| `incomplete_details.reason: "max_output_tokens"` (with `status: "incomplete"`) on `/v1/responses` | The 1 MiB per-stream accumulation cap was hit (defensive against runaway upstream). Slice your prompt or expect truncation |
| Anthropic stream looks like raw `data: {…}` with no `event:` line | You're hitting the underlying Bedrock SSE shape — double-check that you're calling `/v1/messages`, not the SAP URL directly |

### Request body / size

`MAX_REQUEST_BODY_BYTES` (default ~1 MiB on JSON routes) and `MAX_MULTIPART_BYTES`
(default 30 MiB on multipart routes) cap incoming payloads. `413 payload_too_large`
means you've exceeded one of these — either raise the limit explicitly or chunk
the request.

### Logs

```bash
LOG_LEVEL=debug LOG_FORMAT=json ./target/release/aicore-proxy
```

`LOG_FORMAT=json` produces structured logs suitable for ingestion. Useful filters:

- `target=aicore_proxy::pipeline` — per-stage timing & decisions
- `target=aicore_proxy::upstream` — token refresh, retries, status codes
- `target=aicore_proxy::observability` — access log line per request

---

## 3. Architecture

### 3.1 Module map

```
src/
├── main.rs              # binary entrypoint: load config, build router, serve
├── lib.rs               # re-exports (so integration tests can import)
├── auth/                # AuthLayer (tower middleware) + timing-safe key check
├── catalog.rs           # ArcSwap<CatalogSnapshot> + background refresher
├── config/              # Figment-based env loader, ApiKeyPool
├── context.rs           # AppState bootstrap (ties config, tokens, catalog, pipelines)
├── error.rs             # Typed errors, per-flavor envelope mapping
├── health.rs            # Per-deployment HealthState (lock-free atomics)
├── model_mapper.rs      # legacy_upgrades + fallbacks → ordered DeploymentId list
├── observability/       # AccessLogLayer, RequestMeta extension
├── pipeline/
│   ├── mod.rs           # Pipeline trait + per-route concrete pipelines
│   ├── stage.rs         # Stage trait, RequestEnvelope, PipelineState
│   └── stages/          # validate, map_and_resolve, transform_request, forward
├── routing/             # build_router, /v1 routes, ApiFlavor stamping
├── rr.rs                # round-robin counter for candidate selection
├── transformers/        # request/response body translators (openai↔anthropic↔responses)
├── types.rs             # newtype IDs (ModelName, DeploymentId), ApiFlavor, RouteKind
└── upstream/            # SAP AI Core client + OAuth token refresher
```

### 3.2 Request lifecycle

```
client request
  │
  ▼
axum Router  ──► /health (no auth)
  │
  ├─► /v1/* (AuthLayer: timing-safe API_KEYS check)
        │
        ▼
      route handler stamps ApiFlavor on the request extension
        │  OpenAi | Anthropic | OpenAiResponses
        ▼
      Pipeline::handle (one impl per RouteKind)
        │
        ├─ Validate           # serde-typed parse + sanity checks
        ├─ MapAndResolve      # ModelName → ordered Vec<DeploymentId>
        ├─ TransformRequest   # body translation (e.g. Responses → Chat,
        │                       Anthropic → Bedrock-shape, reasoning filter)
        └─ Forward            # streaming or non-streaming
             │
             ├─ filter candidates by HealthMap
             ├─ pick via round-robin (RR counter)
             ├─ execute upstream call w/ retry + backoff
             ├─ update HealthState on outcome
             ├─ Transform response (sync) or stream-adapter (SSE)
             └─ scrub sensitive upstream headers (authorization,
                set-cookie, x-api-key, www-authenticate, …)
```

### 3.3 Hot state (lock-free)

Two pieces of state change at runtime, both stored in `arc_swap::ArcSwap<T>`
(lock-free reads via `load()` / `load_full()`):

- **OAuth access token** — refreshed by a background task `TOKEN_SAFETY_BUFFER_MS`
  before expiry.
- **Deployment catalog** — refreshed every `CATALOG_REFRESH_INTERVAL_MS`
  (jittered by `CATALOG_REFRESH_JITTER_PCT`).

Per-deployment `HealthState` is a packed pair of atomics
(`AtomicU64 cooldown_until_ms`, `AtomicU32 failure_count`) — no `Mutex`,
no contention under correlated failures.

### 3.4 Pipelines (one per route)

| Route                      | Pipeline                    | Stage chain |
|----------------------------|-----------------------------|-------------|
| `POST /v1/chat/completions`| `OpenAiChatPipeline`        | Validate → MapAndResolve → Forward |
| `POST /v1/messages`        | `AnthropicMessagesPipeline` | Validate → MapAndResolve → TransformRequest → Forward |
| `POST /v1/responses`       | `OpenAiResponsesPipeline`   | Validate → MapAndResolve → TransformRequest → Forward (with stream reframer) |
| `GET  /v1/models`          | `ModelsPipeline`            | reads catalog snapshot directly |

Pipelines are **immutable values constructed once at startup**, stored in
`Context.pipelines`, dispatched by `RouteKind`. There is no inheritance — stages
are composed function-style.

### 3.5 Translators (`transformers/`)

- `anthropic_request.rs` / `anthropic_stream.rs` — Anthropic Messages →
  Bedrock-shape request, and Bedrock SSE → standard `event:`/`data:` framing.
- `openai_responses_request.rs` — Responses request → Chat Completions request
  (folds `instructions`, maps `text.format` → `response_format`, drops
  unsupported fields like `reasoning`, `previous_response_id`, `service_tier`).
- `openai_responses_response.rs` — Chat Completions response → Responses payload
  (one-shot, non-streaming).
- `openai_responses_stream.rs` — `ResponsesReframer` state machine: Chat SSE →
  `response.created → output_item.added → output_text.delta* → output_item.done →
  response.completed`. Buffers partial lines, caps accumulation at 1 MiB to
  prevent OOM, surfaces upstream errors as `response.failed` (no fake 200s).
- `id_gen.rs` — CSPRNG-backed message and tool-call IDs.

### 3.6 Error envelopes

`Error` is a typed enum mapped per `ApiFlavor` so OpenAI clients see OpenAI
shapes and Anthropic clients see Anthropic shapes — even when the failure
originates inside the proxy (auth rejection, validation, upstream timeout).
See `src/error.rs` for the mapping table.

### 3.7 Configuration source precedence

Lowest to highest (later layer wins):

1. Hard-coded `Defaults` in `config/mod.rs`
2. `.env` file in CWD (loaded by `dotenvy`)
3. Process environment variables
4. `AICORE_BINDING_SECRET` JSON overlay (when set)

---

## 4. Other important notes

### 4.1 Statelessness

The proxy is fully stateless across requests. No request body, no response, no
session is persisted. This is why **`/v1/responses` does not support**
`previous_response_id`, `store: true`, or `include` — there's nothing to
remember between calls.

### 4.2 OpenAI Responses API limits

`POST /v1/responses` is for compatibility with clients (notably Codex CLI 0.84+)
that require the Responses shape. Translation is **lossy by design** for the
fields SAP AI Core's Chat Completions endpoint can't represent at the current
api-version (`2024-10-21`):

- **Reasoning** (`reasoning.effort`, `reasoning.summary`,
  `reasoning.encrypted_content`) — silently dropped; no `response.reasoning_*`
  events emitted.
- **Stateful sessions** (`previous_response_id`, `store: true`, `include`) — not
  supported.
- **Non-function tool variants** (`web_search_call`, `image_generation_call`,
  `local_shell_call`, `custom_tool_call`) — only `function` tools are translated.
- **`service_tier`, `prompt_cache_key`, `client_metadata`** — silently dropped.

**Supported:** function tools (definition, call, output), `input_image` content,
streaming + non-streaming, `instructions` (folded into a system message),
`text.format` → `response_format`.

**Stream safety:** the reframer caps accumulated text and tool-call args at
1 MiB to bound memory; on cap-hit the terminal frame switches to
`status: "incomplete"` with `incomplete_details.reason: "max_output_tokens"`
and preserves usage. Upstream errors mid-stream emit a real `response.failed`
event (with `error.type = server_error`, `error.code = upstream_error`) — no
fake HTTP 200s.

### 4.3 Model selection on `/v1/responses`

`/v1/models` returns the **full** SAP catalog. Send only Chat-Completions-shaped
deployments (typically GPT-class) to `/v1/responses` — Anthropic deployments
will produce an upstream error. Use `/v1/messages` for Claude.

### 4.4 No SSL termination

The proxy speaks plain HTTP. Run it behind a reverse proxy (nginx, Envoy,
ingress controller) for TLS, HSTS, and rate-limiting.

### 4.5 Sensitive headers are scrubbed from upstream responses

`authorization`, `set-cookie`, `cookie`, `www-authenticate`, `proxy-authenticate`,
and `x-api-key` are stripped from upstream responses on both streaming and
non-streaming paths, so SAP-tenant credentials never leak to clients.

### 4.6 Tuning knobs (env vars worth knowing)

| Var | Default | Effect |
|---|---|---|
| `PORT` / `HOST` | `3030` / `0.0.0.0` | Listener address |
| `LOG_LEVEL` / `LOG_FORMAT` | `info` / `pretty` | Set `LOG_FORMAT=json` in containers |
| `REQUEST_TIMEOUT_MS` | `60000` | Per-upstream-request deadline |
| `TOTAL_DEADLINE_MS` | `90000` | End-to-end deadline incl. retries |
| `DEPLOYMENT_CACHE_TTL_MS` | `300000` | How long a catalog snapshot is cached |
| `CATALOG_REFRESH_INTERVAL_MS` / `_JITTER_PCT` | `300000` / `10` | Background refresh cadence + jitter |
| `TOKEN_SAFETY_BUFFER_MS` | `60000` | Refresh OAuth token this far before expiry |
| `RETRY_BUDGET` | `3` | Retry attempts per request |
| `BACKOFF_BASE_MS` / `BACKOFF_MAX_MS` | `100` / `5000` | Retry backoff (exponential, clamped) |
| `HEALTH_FAILURE_THRESHOLD` | `3` | Failures before a deployment cools down |
| `HEALTH_COOLDOWN_MS` | `30000` | How long a cooled-down deployment is skipped |
| `AICORE_OPENAI_PATH_TEMPLATE` | see `Defaults` | Override the Chat Completions path (incl. `api-version`) |
| `AICORE_ANTHROPIC_PATH_TEMPLATE` / `_STREAMING_PATH_TEMPLATE` | see `Defaults` | Override the Bedrock invoke paths |

### 4.7 Tooling

- Format: `cargo fmt --all`
- Lint:   `cargo clippy --all-targets -- -D warnings`
- Test:   `cargo test`
- Release build: `cargo build --release` (LTO + symbol-strip enabled in `Cargo.toml`)

### 4.8 Where to look for design context

- `docs/specs/` — design docs per tranche (A foundation, B SAP wiring,
  C Anthropic, D Responses)
- `docs/development-notes/` — post-implementation notes incl. severity-rated
  review fixes
- `tests/` — integration tests per route, plus `tests/common/fixtures.rs` for
  example rules JSON and SSE helpers
