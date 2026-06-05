# Tranche D — OpenAI Responses API support

**Branch:** `feat/tranche-d-responses-api`
**Status:** code-complete; awaiting live Codex CLI verification
**Date:** 2026-06-05

## Goal

Expose `POST /v1/responses` translating the OpenAI Responses API to SAP AI Core's Chat Completions endpoint so Codex CLI 0.84+ can use the proxy unchanged.

Spec: [`docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md`](../superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md)
Plan: [`docs/superpowers/plans/2026-06-01-aicore-proxy-tranche-d.md`](../superpowers/plans/2026-06-01-aicore-proxy-tranche-d.md)

## Architecture

```
client (Codex CLI)
  │
  │ POST /v1/responses (Responses-shaped JSON)
  ▼
routing/v1.rs ──► OpenAiResponsesPipeline::handle
                    │
                    ├─ Validate
                    ├─ MapAndResolve         # Responses model → SAP deployment
                    ├─ TransformRequest      # Responses → Chat Completions JSON
                    └─ forward_(streaming|non_streaming)
                          │
                          │ POST /chat/completions/2024-10-21 (SAP api-version)
                          ▼
                       SAP AI Core
                          │
                          ▼
                    response synthesis:
                       non-streaming: openai_responses_response::synthesize
                       streaming:     openai_responses_stream::ResponsesReframer
```

Key types:

- `ApiFlavor::OpenAiResponses` — third flavor alongside `OpenAi` and `Anthropic`; drives per-flavor dispatch in pipeline and forward stages.
- `ResponsesReframer` — state machine that converts Chat Completions SSE chunks into the Responses event sequence (`response.created → output_item.added → output_text.delta* → output_item.done → response.completed`). Buffers partial lines across chunk boundaries.
- `id_gen::random_id()` — CSPRNG-backed message and function-call IDs (replaces predictable timestamp+counter scheme).

## Scope

### Supported

- Function tools (definition, call, output) — full streaming support
- Image inputs (`input_image` content items)
- Streaming and non-streaming responses
- `instructions` field (folded into a system message)
- `text.format` (mapped to `response_format`)

### Not supported (by design — see `README.md`)

- **Reasoning** (`reasoning.{effort, summary, encrypted_content}`) — SAP api-version 2024-10-21 does not accept `reasoning_effort`; reasoning fields are dropped, no `response.reasoning_*` events emitted.
- **Stateful sessions** (`previous_response_id`, `store: true`, `include`) — proxy is stateless.
- **Non-function tool variants** (`web_search_call`, `image_generation_call`, `local_shell_call`, `custom_tool_call`).
- **`service_tier`, `prompt_cache_key`, `client_metadata`** — silently dropped.

## Hardening (results of three-lens review)

| Severity | Issue | Resolution | Commit |
|---|---|---|---|
| HIGH | Silent stream-error masking → fake HTTP 200 + synthesized `response.completed` | New `flush_with_error()` emits `response.failed`; forward stage surfaces `io::Error` to client | `2eef652` |
| HIGH | Unbounded `accumulated_text` / `accumulated_args` (per-stream OOM exposure) | 1 MiB cap + `truncated` flag → terminal flips to `status: "incomplete"` with `incomplete_details.reason` | `2eef652` |
| MED | Substring-only stream test assertions | `parse_sse_events()` helper + ordering and exact-count assertions | `2eef652` |
| MED | Sensitive headers (`authorization`, `set-cookie`, `cookie`, `www-authenticate`, `proxy-authenticate`, `x-api-key`) leaked from upstream | `is_sensitive_response_header()` applied on both streaming and non-streaming header-copy loops | `2eef652` |
| MED | Predictable IDs (timestamp + counter) | `id_gen::random_id()` using `rand::thread_rng().fill_bytes` | `2eef652` |
| MED | `serde_json::to_vec(...).unwrap_or_default()` could silently emit empty bytes | `.expect("...infallible")` justified by `json!` macro | `2eef652` |
| FOLLOWUP | `pending_args` post-add path bypassed 1 MiB cap | Cap applied at both per-chunk write and re-merge sites | `01aa448` |
| FOLLOWUP | Truncated-incomplete terminal dropped `usage` | Refactored `build_completed → build_usage`; both branches emit identical usage shape | `01aa448` |
| FOLLOWUP | `response.failed` payload missing `error.code` / `error.type` | Added `type: "server_error"`, `code: "upstream_error"` | `01aa448` |

## Test posture

- **135 tests passing** (130 baseline + 5 new for this tranche)
- New unit tests in `src/transformers/openai_responses_stream.rs`:
  - `flush_with_error_emits_response_failed` (terminal shape on stream error, idempotency)
  - `accumulated_text_cap_triggers_truncated_status` (1 MiB cap → status=incomplete + usage preserved)
  - `tool_call_pending_args_cap_after_added` (post-add cap on tool args)
  - Plus extended ordering / count assertions on `minimal_text_turn_emits_five_events` and `tool_call_streaming_emits_input_deltas`
- New integration tests in `tests/responses.rs` (wiremock-backed):
  - `non_streaming_text_round_trip`
  - `streaming_text_round_trip`
  - `unauthorized_without_api_key`
- New unit tests in `src/pipeline/stages/forward.rs`:
  - `sensitive_response_headers_are_stripped`
- New unit test in `src/transformers/id_gen.rs`:
  - id uniqueness over 1000 ids + 24-char hex format

## Operational notes

### What to monitor in production

- **`tracing::error!` log line: `upstream stream error — flushing reframer terminal events`** — this fires on mid-stream upstream failures. Previously these were silently masked as successful completions; if you see a sudden uptick after deploy that's not a regression, it's visibility you didn't have before.
- **`tracing::warn!`: `responses reframer truncated accumulated content`** — fires when a single stream pushes >1 MiB into accumulated text or tool args. Should be rare; investigate if seen.
- **Health-check cooldown behavior** — the streaming path records failure on retryable status codes the same way the OpenAI streaming path does. Same ops dashboards apply.

### Codex CLI integration assumptions

- Codex 0.84+ exits its SSE loop on `response.completed` or `response.failed`. The reframer always emits one of these — even on header-then-error upstream failures, `flush()` synthesizes a minimal `response.created → response.completed` sequence so Codex never hangs.
- Function-call streaming uses `response.custom_tool_call_input.delta` events rather than the older `response.function_call_arguments.delta`. This matches the Codex 0.84 expectation.
- Non-streaming path returns a single Responses-shaped JSON body with the upstream `usage` mapped into Responses' `input_tokens` / `output_tokens` / `total_tokens` / `*_details` shape.

## Pre-release checklist

- [ ] Push branch to remote (no remote configured at time of writing — work-loss exposure)
- [ ] Live Codex CLI 0.84+ smoke test against real SAP deployment:
  - [ ] Plain text turn completes
  - [ ] Tool-call turn streams args and round-trips a tool result
  - [ ] Mid-stream Ctrl-C does not leave zombie connections
  - [ ] Long output (>10 KB) round-trips without truncation
- [ ] Open PR; description should call out the two HIGH-severity hardening fixes (silent error masking, unbounded accumulation)

## Out-of-tranche items (deferred)

- **Upstream error body passthrough on non-streaming path** (HIGH, pre-existing seam from `ApiFlavor::OpenAi` — operators see status code but not the upstream body). Plan explicitly deferred to a future tranche to keep scope tight.
- **Stateful sessions** (`previous_response_id`, `store: true`, `include`) — would require a session store; not on the roadmap.
- **Non-function tool variants** — track per Codex's actual usage; add only when needed.

## Commit log (this tranche)

```
01aa448 fix(responses): close 3 critic follow-ups on stream reframer
2eef652 fix(responses): address three-lens review findings (2 HIGH + 4 MEDIUM)
f329ef7 fix(responses): synthesize terminal sequence on header-then-error + force JSON content-type
77e8d99 docs: document OpenAI Responses API support and limitations
78e317d test(integration): wiremock-backed responses endpoint round-trip
9c16a02 feat(transformers): responses streaming reframer + forward wiring
544d07e fix(transformers): address review feedback on responses synthesizer
```
