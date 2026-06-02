# Tranche D — OpenAI Responses API Translation Layer

**Status:** Draft for review
**Author:** aicore-proxy team
**Date:** 2026-06-01
**Depends on:** Tranche A/B/C (pipeline scaffold, OpenAI/Anthropic flavors, access logs)

---

## Goal

Add a `POST /v1/responses` endpoint to the proxy that translates OpenAI Responses API requests into SAP AI Core Chat Completions requests (and vice-versa for the response side). This unblocks **Codex CLI 0.84+**, which removed support for `wire_api = "chat"` in February 2026 and now requires the Responses API.

After Tranche D ships, a developer can point Codex CLI at this proxy and have it work end-to-end against any GPT-class deployment in their SAP AI Core tenant.

## Non-Goals

The Responses API has many features that depend on capabilities SAP AI Core does not expose upstream. We are explicitly **not** implementing:

- **`reasoning` content** — request forwarding or response synthesis. SAP's `api-version=2024-10-21` does not accept `reasoning_effort`. Reasoning items are dropped on input with a debug log.
- **`previous_response_id` / `store: true`** — stateful session retrieval. Our proxy is stateless.
- **`include`** — encrypted reasoning passthrough.
- **Tool variants** — `web_search_call`, `image_generation_call`, `local_shell_call`, `custom_tool_call`. Function tools only.
- **Reasoning SSE events** — `response.reasoning_summary_part.added`, `response.reasoning_summary_text.delta`, `response.reasoning_text.delta`. Not synthesized.
- **`service_tier`, `prompt_cache_key`, `client_metadata`** — silently dropped.

When SAP AI Core exposes reasoning models or `/v1/responses` natively, this design's single-site reasoning policy makes extension a one-file change.

## Constraints from Research

Established before drafting (see prior research notes):

- **SAP AI Core upstream surface:** `/chat/completions`, `/completions`, `/embeddings`, `/audio/*`, `/images/generations`. **No `/responses`** endpoint exists upstream. Confirmed via the SAP `@sap-ai-sdk/foundation-models` `inference.json` OpenAPI spec.
- **SAP api-version:** `2024-10-21` (per SAP SDK constant). Our default `2024-12-01-preview` works against SAP's gateway and accepts `tools`/`tool_choice`/`response_format` but does not accept `reasoning_effort`.
- **Codex's actual consumed contract:** the `codex-rs/codex-api/src/sse/responses.rs` parser handles a small set of events. Load-bearing events are `response.created`, `response.output_item.added`, `response.output_text.delta`, `response.output_item.done`, `response.completed`, plus `response.custom_tool_call_input.delta` for tool argument streaming. Unhandled events fall through to a `trace!` log; skipping them is safe.

## Architecture

### Where this fits in the existing pipeline

The codebase has a per-route pipeline pattern:

```
Validate → MapAndResolve → TransformRequest → forward
```

with three concrete pipelines today (`OpenAiChatPipeline`, `AnthropicMessagesPipeline`, `ModelsPipeline`) and an `ApiFlavor::{OpenAi, Anthropic}` enum used by access logs and stages.

Tranche D adds a **fourth pipeline** for Responses, sharing every existing stage. The translation logic is concentrated in two new transformer modules; the pipeline structure remains uniform.

### Decisions

| # | Decision | Choice | Why |
|---|---|---|---|
| 1 | Scope | Codex CLI minimum (option A from brainstorm) | SAP can't fulfill anything beyond Chat Completions upstream; broader surface would be fabricated |
| 2 | Route + flavor | New `ApiFlavor::OpenAiResponses` + new `RouteKind::OpenAiResponses` | Wire format diverges enough that conflating with `OpenAi` would leak `if route == Responses` checks into shared code |
| 3 | Translation placement | Reuse existing `TransformRequest` stage with a third dispatch arm; new transformer modules under `src/transformers/` | Matches the Anthropic precedent; pipeline stays uniform |
| 4 | Streaming + non-streaming | Both, equal priority — non-streaming first | Non-streaming is cheaper to test and exercises the same `output[]` synthesis as streaming's `response.output_item.done` |
| 5 | `/v1/models` filtering | None | Honest upstream errors beat speculative annotations |
| 6 | Image inputs (`input_image`) | Include | ~10 lines + 1 test; trivial omission would be awkward |

### New modules

```
src/
├── routing/v1.rs                          # add POST /v1/responses route + stamp_responses fn
├── types.rs                               # add OpenAiResponses to ApiFlavor + RouteKind
├── pipeline/mod.rs                        # add OpenAiResponsesPipeline
└── transformers/
    ├── openai_responses_request.rs        # NEW — Responses → Chat Completions request body
    ├── openai_responses_response.rs       # NEW — Chat Completions → Responses (non-streaming)
    └── openai_responses_stream.rs         # NEW — Chat Completions SSE → Responses SSE
```

`src/pipeline/stages/transform_request.rs` and `src/pipeline/stages/forward.rs` each gain one new dispatch arm; no new stages.

### Request translation rules (`Responses → Chat Completions`)

Implemented in `transformers/openai_responses_request.rs`:

| Responses field | Action |
|---|---|
| `model` | Pass through |
| `instructions` | If non-empty, prepend `{"role":"system","content":"<instructions>"}` to messages |
| `input` (string form) | Wrap as single `{"role":"user","content":"<string>"}` message |
| `input` (array form) | Per-item conversion (see table below) |
| `tools[]` | Each `{type, name, description, parameters}` → `{type, function:{name, description, parameters}}` |
| `tool_choice` | Pass through (same string vocabulary) |
| `parallel_tool_calls` | Pass through |
| `stream` | Pass through |
| `text.format` | Map to `response_format` |
| `reasoning` | **Drop** with `tracing::debug!("dropping reasoning field — SAP api-version 2024-10-21 does not accept reasoning_effort")` |
| `store`, `include`, `service_tier`, `prompt_cache_key`, `client_metadata` | Drop silently |
| `previous_response_id` | Drop with debug log (stateful sessions unsupported) |

**`input[]` item conversion:**

| Item `type` | Conversion |
|---|---|
| `message` (role=user, content=[{type:input_text}]) | `{"role":"user","content":"<text>"}` or content-array form |
| `message` (role=user, content with `input_image`) | `{"role":"user","content":[{"type":"text",...},{"type":"image_url","image_url":{"url":...,"detail":...}}]}` |
| `message` (role=assistant, content=[{type:output_text}]) | `{"role":"assistant","content":"<text>"}` |
| `function_call` | Reconstruct as assistant message with `tool_calls:[{id:<call_id>, type:"function", function:{name, arguments}}]` |
| `function_call_output` | `{"role":"tool","tool_call_id":<call_id>,"content":<output>}` |
| `reasoning`, `compaction`, `context_compaction` | Drop with debug log |
| Other tool-call variants | Drop with debug log |

### Non-streaming response synthesis (`Chat Completions → Responses`)

Implemented in `transformers/openai_responses_response.rs`:

```json
// Chat Completions input
{
  "id": "chatcmpl-abc",
  "created": 1234567890,
  "model": "gpt-4o",
  "choices": [{"message": {"role":"assistant","content":"Hello","tool_calls":[...]}, "finish_reason":"stop"}],
  "usage": {"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}
}

// Responses output
{
  "id": "chatcmpl-abc",
  "object": "response",
  "created_at": 1234567890,
  "model": "gpt-4o",
  "status": "completed",
  "output": [
    {"type":"message","id":"msg_<uuid>","role":"assistant","content":[{"type":"output_text","text":"Hello"}]},
    {"type":"function_call","id":"fc_<uuid>","call_id":"<original>","name":"...","arguments":"..."}
  ],
  "usage": {
    "input_tokens": 10, "input_tokens_details": {"cached_tokens": 0},
    "output_tokens": 3, "output_tokens_details": {"reasoning_tokens": 0},
    "total_tokens": 13
  },
  "error": null
}
```

`status` mapping: `finish_reason="stop"|"tool_calls"` → `"completed"`; `"length"` → `"incomplete"`; error → `"failed"`.

### Streaming response synthesis

Implemented in `transformers/openai_responses_stream.rs`. Consumes upstream Chat Completions SSE and emits the minimal Responses event sequence:

```
response.created                  (once, at first upstream chunk)
response.output_item.added        (once, when first content delta arrives)
response.output_text.delta        (per upstream content delta)
…
response.output_item.done         (when finish_reason fires; payload contains accumulated text)
response.completed                (terminal, with usage)
```

For tool-call streaming:

```
response.output_item.added        (item.type = function_call)
response.custom_tool_call_input.delta   (per tool_calls[].function.arguments fragment)
response.output_item.done         (function_call item with full arguments)
response.completed
```

`response.completed` is the **hard terminator** — Codex's SSE loop exits on it. We must always emit it.

State the stream transformer maintains:
- Whether `response.created` has been sent.
- Accumulated text (for `output_item.done` payload).
- Active function_call items keyed by index, with accumulated arguments.
- Final usage block (taken from upstream's `usage` chunk if present, else from headers).

### Forward stage dispatch

`forward.rs` already branches on flavor for Anthropic streaming. New arms:

```rust
match (env.flavor, state.stream) {
    (ApiFlavor::Anthropic, true)        => anthropic_stream::reencode(...),
    (ApiFlavor::OpenAiResponses, true)  => openai_responses_stream::reencode(...),
    (ApiFlavor::OpenAiResponses, false) => openai_responses_response::synthesize(...),
    _                                    => pass through unchanged,
}
```

Crucially, the non-streaming Responses arm **must** buffer the upstream Chat Completions body, parse it, and re-serialize as Responses-shaped JSON. Unlike OpenAI/Anthropic non-streaming (which streams the upstream body straight back to the client), Responses non-streaming requires full parse + synthesize because the wire shape changes (`choices[]` → `output[]`, `usage` field renames, `id` prefix, `object` value, etc.). This adds a buffer-size constraint already enforced by `request_timeout` + `total_deadline`; no new limits introduced.

### Auth, access logs, error mapping

Inherited unchanged:
- Auth: `/v1/responses` mounts under the same v1 router, picks up the existing `API_KEYS` AuthLayer.
- Access logs: `RequestMeta::from_state(env.flavor, &state)` on the response carries `flavor=openai_responses`. The existing `AccessLogLayer` emits one log line per request.
- Errors: existing `Error` enum mapped through existing flavor-aware error formatter. We add no new error variants — translation failures map to `Error::BadRequest { flavor: ApiFlavor::OpenAiResponses }`.

## Documented Limitations

These will appear verbatim in `README.md` under a new "OpenAI Responses API support" section:

- **Reasoning content is unsupported.** Requests with `reasoning: {effort, summary}` are accepted, but the field is dropped before forwarding and no `response.reasoning_*` events are emitted. SAP AI Core's Chat Completions endpoint does not accept reasoning parameters at the current api-version.
- **Stateful sessions are unsupported.** `previous_response_id`, `store: true`, and `include: ["reasoning.encrypted_content"]` are silently dropped. Each request is independent.
- **Only function tools are supported.** `web_search_call`, `image_generation_call`, `local_shell_call`, and `custom_tool_call` items are dropped.
- **Image inputs require a Chat-Completions-compatible vision model deployment in SAP.** Mechanical translation is implemented; the upstream model must accept `image_url` content.
- **Model picking is the user's responsibility.** `/v1/models` returns the full SAP catalog (including Anthropic deployments). Sending an Anthropic model to `/v1/responses` will produce an upstream error.

## Test Strategy

Coverage target: parity with existing transformer modules (≥80% line coverage).

**Unit tests in each transformer module:**
- `openai_responses_request.rs`:
  - Instructions fold to system message
  - String `input` becomes single user message
  - Message array with `input_text` / `output_text`
  - Message array with `input_image` (image_url + detail propagation)
  - `function_call` reconstructed as assistant tool_calls
  - `function_call_output` becomes `role:"tool"` with `tool_call_id`
  - Tool definitions translated (top-level `name` → nested `function.name`)
  - Reasoning field dropped (with assertion on debug log)
  - All other dropped fields silently absent from output
- `openai_responses_response.rs`:
  - Text-only completion → single message item
  - Completion with tool_calls → message + function_call items
  - `finish_reason="length"` → `status:"incomplete"`
  - Usage block translated with cached_tokens/reasoning_tokens stubs
- `openai_responses_stream.rs`:
  - Minimal text turn emits the 5-event sequence
  - Tool-call turn emits `custom_tool_call_input.delta` per arg fragment
  - `[DONE]` upstream → `response.completed` terminator
  - Mid-stream upstream error → `response.failed`
  - Empty content chunks don't emit empty deltas

**Integration tests** (`tests/responses.rs`, wiremock-backed):
- Non-streaming end-to-end: POST `/v1/responses` → wiremock returns Chat Completions JSON → assert Responses-shaped output.
- Streaming end-to-end: POST with `stream:true` → wiremock streams Chat Completions SSE → assert Responses event sequence.
- Tool-call round trip: send `function_call_output` in input, receive `function_call` in output.
- Auth: requests without `API_KEYS` token return 401.
- Access log: one log line per request with `flavor=openai_responses`.

**Live verification (manual, after merge):**
- Configure Codex CLI 0.84+ to point at the proxy, run a non-tool prompt against a SAP-backed `gpt-4o` deployment.
- Run a tool-using prompt (e.g. shell command via Codex's built-in tools).
- Confirm access logs show `flavor=openai_responses` for each turn.

## Risks

| Risk | Mitigation |
|---|---|
| Codex updates its consumed event set without notice | Keep the unhandled-event policy lenient (don't crash on unknown events); pin `codex` source URL in design doc for future consults |
| Tool-call argument streaming is the most error-prone path | TDD-first per guardrail #2; explicit test for multi-fragment argument accumulation |
| Reasoning models exposed by SAP later make our "always drop" choice user-hostile | Single-site policy (guardrail #1) — extension is a one-file change |
| `response.completed` not emitted on error paths leaves Codex's SSE loop hung | Stream transformer always emits a terminator (either `completed` or `failed`); test both paths |

## Open Questions

None — all design questions resolved during brainstorm.

## Implementation order (preview)

The implementation plan (separate doc) will sequence as:
1. Types + routing scaffold (`ApiFlavor::OpenAiResponses`, route, stamp middleware, pipeline shell).
2. Request translation: function_call_output / tool path first (TDD), then text path, then images, then drops.
3. Non-streaming response synthesis.
4. Streaming response synthesis (text turn, then tool-call streaming, then error paths).
5. Wiremock integration test.
6. README documentation block.
7. Live Codex CLI verification.
