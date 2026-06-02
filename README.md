# aicore-proxy

A Rust proxy that fronts SAP AI Core with OpenAI- and Anthropic-compatible APIs.

## Endpoints

- `GET  /v1/models` — SAP AI Core deployment catalog (OpenAI-shaped)
- `POST /v1/chat/completions` — OpenAI Chat Completions (streaming + non-streaming)
- `POST /v1/responses` — OpenAI Responses API (translated to Chat Completions)
- `POST /v1/messages` — Anthropic Messages (streaming + non-streaming)

## OpenAI Responses API support

The proxy exposes `POST /v1/responses` for compatibility with clients that require the OpenAI Responses API (notably Codex CLI 0.84+). Requests are translated to SAP AI Core's Chat Completions endpoint.

**Supported:**

- Function tools (definition, call, output)
- Image inputs (`input_image` content items)
- Both streaming (`stream: true`) and non-streaming responses
- `instructions` field (folded into a system message)
- `text.format` (mapped to `response_format`)

**Not supported (silently dropped or unsupported by upstream):**

- **Reasoning** (`reasoning: {effort, summary}` and `reasoning.encrypted_content`) — SAP AI Core's Chat Completions endpoint does not accept `reasoning_effort` parameters at the current api-version. Reasoning fields are dropped and no `response.reasoning_*` events are emitted.
- **Stateful sessions** (`previous_response_id`, `store: true`, `include`) — the proxy is stateless; each request is independent.
- **Non-function tool variants** (`web_search_call`, `image_generation_call`, `local_shell_call`, `custom_tool_call`) — only function tools are translated.
- **`service_tier`, `prompt_cache_key`, `client_metadata`** — silently dropped.

**Model selection:** `/v1/models` returns the full SAP catalog. Send only Chat-Completions-compatible models (typically GPT-class deployments) to `/v1/responses` — Anthropic deployments will produce an upstream error.
