# Tranche D — OpenAI Responses API Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `POST /v1/responses` translating OpenAI Responses API ↔ SAP AI Core Chat Completions, unblocking Codex CLI 0.84+.

**Architecture:** New `ApiFlavor::OpenAiResponses` + `RouteKind::OpenAiResponses` variants, new `OpenAiResponsesPipeline` reusing `Validate → MapAndResolve → TransformRequest → forward`. Three new transformer modules under `src/transformers/`: request (Responses → Chat), response (Chat → Responses non-streaming), stream (Chat SSE → Responses SSE). Forward dispatches on `(flavor, stream)` for response-side translation.

**Tech Stack:** Rust 1.x, axum 0.7, tokio 1.40, reqwest 0.12, serde_json, futures, tracing, wiremock (test).

**Spec:** `docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md`

---

## File Structure

**New files:**
- `src/transformers/openai_responses_request.rs` — Responses request → Chat Completions body
- `src/transformers/openai_responses_response.rs` — Chat Completions JSON → Responses JSON (non-streaming)
- `src/transformers/openai_responses_stream.rs` — Chat Completions SSE → Responses SSE event sequence
- `tests/responses.rs` — wiremock end-to-end integration tests

**Modified files:**
- `src/types.rs` — add `OpenAiResponses` to `ApiFlavor` and `RouteKind`
- `src/transformers/mod.rs` — `pub mod` declarations for the three new modules
- `src/pipeline/stages/transform_request.rs` — third dispatch arm for `OpenAiResponses`
- `src/pipeline/stages/forward.rs` — new dispatch arms in `send_one_attempt` (path template), `forward_non_streaming` (re-synthesize body), and `build_streaming_response` (SSE re-encoding)
- `src/pipeline/mod.rs` — add `OpenAiResponsesPipeline`, wire into `Pipelines::production`
- `src/routing/v1.rs` — add `POST /v1/responses` route + `stamp_responses` middleware
- `src/observability/access_log.rs` — display string for new flavor
- `Cargo.toml` — `[[test]] name = "responses"` block (no new deps)
- `README.md` — new "OpenAI Responses API support" section listing limitations

---

## Task 1: Type variants and routing scaffold

**Why first:** unblocks every other task by establishing the flavor + route + pipeline shell. The new pipeline initially returns `Error::Internal("not implemented")` so route mounting + access logging can be smoke-tested before any translation logic exists.

**Files:**
- Modify: `src/types.rs`
- Modify: `src/pipeline/mod.rs`
- Modify: `src/pipeline/stages/forward.rs:92-96` (path template match)
- Modify: `src/routing/v1.rs`
- Modify: `src/observability/access_log.rs` (flavor display)

- [ ] **Step 1: Write failing test for new ApiFlavor variant**

In `src/types.rs` `mod tests`, append:

```rust
#[test]
fn openai_responses_flavor_is_distinct() {
    assert_ne!(ApiFlavor::OpenAi, ApiFlavor::OpenAiResponses);
    assert_ne!(ApiFlavor::Anthropic, ApiFlavor::OpenAiResponses);
}

#[test]
fn openai_responses_route_kind_is_distinct() {
    assert_ne!(RouteKind::OpenAiChat, RouteKind::OpenAiResponses);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib types::tests::openai_responses_flavor_is_distinct`
Expected: FAIL with "no variant named `OpenAiResponses`".

- [ ] **Step 3: Add variants**

Edit `src/types.rs`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiFlavor {
    OpenAi,
    Anthropic,
    OpenAiResponses,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RouteKind {
    OpenAiChat,
    AnthropicMessages,
    Models,
    OpenAiResponses,
}
```

- [ ] **Step 4: Verify type tests pass**

Run: `cargo test --lib types::tests`
Expected: PASS.

- [ ] **Step 5: Compile-fix exhaustive matches**

`cargo check` will surface every `match` on `ApiFlavor` or `RouteKind` that needs a new arm. Expected sites:
- `src/pipeline/stages/forward.rs:92-96` — `match (env.flavor, state.stream)` for path template selection. For now, add: `(ApiFlavor::OpenAiResponses, _) => &ctx.config.openai_path_template,` (Responses translates to Chat Completions before forward, so path template stays the same).
- `src/pipeline/stages/forward.rs:334` — `match flavor` in `build_streaming_response`. Temporarily add: `ApiFlavor::OpenAiResponses => upstream.map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))).filter(|item| futures::future::ready(match item { Ok(b) => !b.is_empty(), Err(_) => true })).boxed(),` — same as `OpenAi` arm. Task 6 replaces this with the real reframer.

Run: `cargo check`
Expected: clean compile.

- [ ] **Step 6: Add stub OpenAiResponsesPipeline**

Edit `src/pipeline/mod.rs`. After `ModelsPipeline`:

```rust
pub struct OpenAiResponsesPipeline;

#[async_trait]
impl Pipeline for OpenAiResponsesPipeline {
    async fn handle(&self, _ctx: &Context, _env: RequestEnvelope) -> Result<Response, Error> {
        Err(Error::Internal(
            "OpenAiResponsesPipeline not implemented yet (Tranche D Task 5/6)".into(),
        ))
    }
}
```

In the `Pipelines` struct add:

```rust
pub openai_responses: Arc<dyn Pipeline>,
```

In `Pipelines::placeholder` and `Pipelines::production`, add:

```rust
openai_responses: Arc::new(OpenAiResponsesPipeline),  // production
openai_responses: Arc::new(NopPipeline),              // placeholder
```

- [ ] **Step 7: Add route, stamp middleware, and writer for access log flavor display**

Edit `src/routing/v1.rs`. In `router(...)`, add a route alongside existing ones:

```rust
.route(
    "/v1/responses",
    post(openai_responses).route_layer(middleware::from_fn(stamp_responses)),
)
```

Add the middleware fn:

```rust
async fn stamp_responses(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::OpenAiResponses);
    next.run(req).await
}
```

Add the handler:

```rust
async fn openai_responses(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body, ApiFlavor::OpenAiResponses).await?;
    let env = envelope(
        ApiFlavor::OpenAiResponses,
        RouteKind::OpenAiResponses,
        parts.headers,
        bytes,
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.openai_responses.clone();
    pipe.handle(&ctx, env).await
}
```

- [ ] **Step 8: Update access log flavor display**

Read `src/observability/access_log.rs` to find the flavor formatting site. Add the `OpenAiResponses` arm. The intended `flavor` field value in the log line is `"openai_responses"`.

If the display lives in `RequestMeta` (likely `src/pipeline/state_meta.rs`), update there. The match must produce the snake_case identifier.

- [ ] **Step 9: Compile and run full test suite**

Run: `cargo test`
Expected: all tests pass; new flavor/route variants are wired and stubbed pipeline returns Internal error if invoked.

- [ ] **Step 10: Commit**

```bash
git add src/types.rs src/pipeline/mod.rs src/pipeline/stages/forward.rs src/routing/v1.rs src/observability/access_log.rs src/pipeline/state_meta.rs
git commit -m "feat(types): add OpenAiResponses flavor + route scaffold"
```

---

## Task 2: Request translator — tool-call path (TDD-first per guardrail)

**Why this slice first:** tool-call mapping is the highest-risk translation surface (call_id propagation, role:"tool" for outputs, fragment accumulation). Implementing it before text gives us the strongest test foundation.

**Files:**
- Create: `src/transformers/openai_responses_request.rs`
- Modify: `src/transformers/mod.rs`

- [ ] **Step 1: Write failing test for function_call_output translation**

Create `src/transformers/openai_responses_request.rs`:

```rust
//! Translate OpenAI Responses request body → Chat Completions request body.
//!
//! Spec: docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum TransformError {
    #[error("body is not a JSON object")]
    NotAnObject,
    #[error("input must be string or array")]
    BadInput,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

pub fn transform(body: &[u8]) -> Result<Bytes, TransformError> {
    todo!("Task 2 step 3")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn function_call_output_becomes_tool_role() {
        let req = br#"{
            "model": "gpt-4o",
            "input": [
                {"type":"message","role":"user","content":[{"type":"input_text","text":"List files"}]},
                {"type":"function_call","id":"fc_1","call_id":"call_abc","name":"shell","arguments":"{\"command\":\"ls\"}"},
                {"type":"function_call_output","call_id":"call_abc","output":"file1.txt\nfile2.txt"}
            ]
        }"#;
        let out = transform(req).unwrap();
        let v = parse(&out);
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["tool_calls"][0]["id"], "call_abc");
        assert_eq!(msgs[1]["tool_calls"][0]["type"], "function");
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], "shell");
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["arguments"], "{\"command\":\"ls\"}");
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "call_abc");
        assert_eq!(msgs[2]["content"], "file1.txt\nfile2.txt");
    }
}
```

Add `pub mod openai_responses_request;` to `src/transformers/mod.rs`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_request::tests::function_call_output_becomes_tool_role`
Expected: FAIL — `todo!()` panics.

- [ ] **Step 3: Implement minimum logic for tool-call path**

Replace the `todo!()` body with:

```rust
let value: Value = serde_json::from_slice(body)?;
let obj = value.as_object().ok_or(TransformError::NotAnObject)?;

let mut out = Map::new();

if let Some(model) = obj.get("model") {
    out.insert("model".into(), model.clone());
}
if let Some(stream) = obj.get("stream") {
    out.insert("stream".into(), stream.clone());
}
if let Some(tc) = obj.get("tool_choice") {
    out.insert("tool_choice".into(), tc.clone());
}
if let Some(p) = obj.get("parallel_tool_calls") {
    out.insert("parallel_tool_calls".into(), p.clone());
}

let mut messages: Vec<Value> = Vec::new();

// instructions → system message (Task 3 fills this in)

// input → messages
match obj.get("input") {
    Some(Value::Array(items)) => {
        for item in items {
            translate_input_item(item, &mut messages);
        }
    }
    Some(Value::String(_)) => { /* Task 3 */ }
    Some(_) => return Err(TransformError::BadInput),
    None => {}
}

out.insert("messages".into(), Value::Array(messages));

let bytes = serde_json::to_vec(&Value::Object(out))?;
Ok(Bytes::from(bytes))
```

Add the helper:

```rust
fn translate_input_item(item: &Value, messages: &mut Vec<Value>) {
    let Some(obj) = item.as_object() else { return };
    let Some(item_type) = obj.get("type").and_then(Value::as_str) else { return };

    match item_type {
        "message" => {
            let role = obj.get("role").cloned().unwrap_or_else(|| json!("user"));
            let content = obj.get("content").cloned().unwrap_or(Value::Null);
            // Content translation is filled in Task 3 — for now passthrough as text-array
            let translated_content = translate_message_content(&content);
            messages.push(json!({"role": role, "content": translated_content}));
        }
        "function_call" => {
            let call_id = obj.get("call_id").and_then(Value::as_str).unwrap_or("");
            let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = obj.get("arguments").and_then(Value::as_str).unwrap_or("");
            messages.push(json!({
                "role": "assistant",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }]
            }));
        }
        "function_call_output" => {
            let call_id = obj.get("call_id").and_then(Value::as_str).unwrap_or("");
            let output = obj.get("output").cloned().unwrap_or(Value::Null);
            let content = match output {
                Value::String(s) => Value::String(s),
                other => Value::String(other.to_string()),
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": content
            }));
        }
        _ => {
            tracing::debug!(item_type = %item_type, "dropping unsupported responses input item");
        }
    }
}

fn translate_message_content(content: &Value) -> Value {
    // Task 3 fills in the full content translation. For now: pass through arrays
    // by mapping input_text → text so the tool-call test passes.
    match content {
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(obj) = item.as_object() {
                    let item_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    match item_type {
                        "input_text" | "output_text" => {
                            let text = obj.get("text").cloned().unwrap_or(Value::Null);
                            out.push(json!({"type": "text", "text": text}));
                        }
                        _ => {
                            // Task 3 handles input_image
                        }
                    }
                }
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --lib transformers::openai_responses_request::tests::function_call_output_becomes_tool_role`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/transformers/openai_responses_request.rs src/transformers/mod.rs
git commit -m "feat(transformers): responses request — tool-call path"
```

---

## Task 3: Request translator — text, instructions, image inputs, drops

**Files:**
- Modify: `src/transformers/openai_responses_request.rs`

- [ ] **Step 1: Write failing test for instructions + string input**

Append to `mod tests`:

```rust
#[test]
fn instructions_become_leading_system_message() {
    let req = br#"{
        "model":"gpt-4o",
        "instructions":"Be concise.",
        "input":"Hello"
    }"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    let msgs = v["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "Be concise.");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "Hello");
}

#[test]
fn empty_instructions_omitted() {
    let req = br#"{"model":"gpt-4o","instructions":"","input":"Hi"}"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    let msgs = v["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["role"], "user");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib transformers::openai_responses_request::tests::instructions_become_leading_system_message`
Expected: FAIL — instructions not handled, string input not handled.

- [ ] **Step 3: Implement instructions + string input + assistant output_text**

In `transform`, before the `match obj.get("input")` block, insert:

```rust
if let Some(instr) = obj.get("instructions").and_then(Value::as_str) {
    if !instr.is_empty() {
        messages.push(json!({"role": "system", "content": instr}));
    }
}
```

Update the `input` match to handle string form:

```rust
Some(Value::String(s)) => {
    messages.push(json!({"role": "user", "content": s}));
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib transformers::openai_responses_request::tests`
Expected: both new tests PASS.

- [ ] **Step 5: Write failing test for image input**

```rust
#[test]
fn input_image_translates_to_image_url_part() {
    let req = br#"{
        "model":"gpt-4o",
        "input":[{
            "type":"message","role":"user",
            "content":[
                {"type":"input_text","text":"What is this?"},
                {"type":"input_image","image_url":"data:image/png;base64,abc","detail":"high"}
            ]
        }]
    }"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    let parts = v["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[0]["text"], "What is this?");
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,abc");
    assert_eq!(parts[1]["image_url"]["detail"], "high");
}
```

- [ ] **Step 6: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_request::tests::input_image_translates_to_image_url_part`
Expected: FAIL — input_image branch missing in `translate_message_content`.

- [ ] **Step 7: Add input_image branch**

In `translate_message_content`, add to the inner match:

```rust
"input_image" => {
    let url = obj.get("image_url").cloned().unwrap_or(Value::Null);
    let detail = obj.get("detail").cloned();
    let mut img = json!({"url": url});
    if let Some(d) = detail {
        img["detail"] = d;
    }
    out.push(json!({"type": "image_url", "image_url": img}));
}
```

- [ ] **Step 8: Run test to verify it passes**

Run: `cargo test --lib transformers::openai_responses_request::tests::input_image_translates_to_image_url_part`
Expected: PASS.

- [ ] **Step 9: Write failing test for tool definition translation**

```rust
#[test]
fn tool_definitions_become_nested_function_shape() {
    let req = br#"{
        "model":"gpt-4o",
        "input":"hi",
        "tools":[{
            "type":"function",
            "name":"shell",
            "description":"Run a command",
            "parameters":{"type":"object","properties":{"cmd":{"type":"string"}}}
        }]
    }"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    let tools = v["tools"].as_array().unwrap();
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[0]["function"]["name"], "shell");
    assert_eq!(tools[0]["function"]["description"], "Run a command");
    assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
}
```

- [ ] **Step 10: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_request::tests::tool_definitions_become_nested_function_shape`
Expected: FAIL — `tools` not copied through.

- [ ] **Step 11: Add tool translation**

In `transform`, before serializing, add:

```rust
if let Some(Value::Array(tools)) = obj.get("tools") {
    let translated: Vec<Value> = tools.iter().map(|t| {
        let Some(o) = t.as_object() else { return t.clone() };
        let mut function_obj = Map::new();
        if let Some(n) = o.get("name") { function_obj.insert("name".into(), n.clone()); }
        if let Some(d) = o.get("description") { function_obj.insert("description".into(), d.clone()); }
        if let Some(p) = o.get("parameters") { function_obj.insert("parameters".into(), p.clone()); }
        json!({"type": "function", "function": Value::Object(function_obj)})
    }).collect();
    out.insert("tools".into(), Value::Array(translated));
}
```

- [ ] **Step 12: Run test to verify it passes**

Run: `cargo test --lib transformers::openai_responses_request::tests::tool_definitions_become_nested_function_shape`
Expected: PASS.

- [ ] **Step 13: Write failing test for dropped fields and reasoning**

```rust
#[test]
fn dropped_fields_absent_from_output() {
    let req = br#"{
        "model":"gpt-4o",
        "input":"hi",
        "store":true,
        "include":["reasoning.encrypted_content"],
        "service_tier":"flex",
        "prompt_cache_key":"abc",
        "client_metadata":{"k":"v"},
        "previous_response_id":"resp_old",
        "reasoning":{"effort":"high","summary":"auto"}
    }"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    for f in ["store","include","service_tier","prompt_cache_key","client_metadata","previous_response_id","reasoning"] {
        assert!(v.get(f).is_none(), "field {f} should be dropped");
    }
}

#[test]
fn text_format_maps_to_response_format() {
    let req = br#"{
        "model":"gpt-4o",
        "input":"hi",
        "text":{"format":{"type":"json_object"}}
    }"#;
    let out = transform(req).unwrap();
    let v = parse(&out);
    assert_eq!(v["response_format"]["type"], "json_object");
    assert!(v.get("text").is_none());
}
```

- [ ] **Step 14: Run tests to verify they fail**

Run: `cargo test --lib transformers::openai_responses_request::tests::dropped_fields_absent_from_output transformers::openai_responses_request::tests::text_format_maps_to_response_format`
Expected: FAIL — `text` is leaking through (dropped fields are already absent because we whitelist).

- [ ] **Step 15: Add text.format → response_format mapping**

After tools handling in `transform`:

```rust
if let Some(text) = obj.get("text").and_then(Value::as_object) {
    if let Some(format) = text.get("format") {
        out.insert("response_format".into(), format.clone());
    }
}
```

Note: dropped fields are silently absent because we use a whitelist. Reasoning gets a debug log:

```rust
if obj.get("reasoning").is_some() {
    tracing::debug!("dropping reasoning field — SAP api-version 2024-10-21 does not accept reasoning_effort");
}
```

- [ ] **Step 16: Run all transformer tests**

Run: `cargo test --lib transformers::openai_responses_request`
Expected: all tests PASS.

- [ ] **Step 17: Commit**

```bash
git add src/transformers/openai_responses_request.rs
git commit -m "feat(transformers): responses request — text/images/tools/drops"
```

---

## Task 4: Wire request translator into TransformRequest stage and pipeline

**Files:**
- Modify: `src/pipeline/stages/transform_request.rs`
- Modify: `src/pipeline/mod.rs`

- [ ] **Step 1: Write failing test for stage dispatch**

In `src/pipeline/stages/transform_request.rs` `mod tests`, append:

```rust
#[test]
fn responses_stage_translates_to_chat_messages() {
    use crate::transformers::openai_responses_request::transform;
    let body = br#"{"model":"gpt-4o","instructions":"hi","input":"hello"}"#;
    let out = transform(body).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let msgs = v["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
}
```

- [ ] **Step 2: Run test, expect PASS** (it tests the transformer, which is already implemented; this is a smoke test before stage wiring)

Run: `cargo test --lib pipeline::stages::transform_request::tests::responses_stage_translates_to_chat_messages`
Expected: PASS.

- [ ] **Step 3: Update TransformRequest stage to dispatch on flavor**

Edit `src/pipeline/stages/transform_request.rs`. Replace the body of `Stage::run` with:

```rust
async fn run(
    &self,
    ctx: &Context,
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<(), Error> {
    use crate::types::ApiFlavor;
    match env.flavor {
        ApiFlavor::Anthropic => {
            let out = crate::transformers::anthropic_request::transform(
                &env.raw_body,
                &ctx.config.anthropic_version,
            )
            .map_err(|e| Error::BadRequest {
                message: format!("anthropic body: {e}"),
                flavor: env.flavor,
            })?;
            state.transformed_body = Some(out.body);
            state.thinking_budget = out.thinking_budget;
        }
        ApiFlavor::OpenAiResponses => {
            let body = crate::transformers::openai_responses_request::transform(&env.raw_body)
                .map_err(|e| Error::BadRequest {
                    message: format!("responses body: {e}"),
                    flavor: env.flavor,
                })?;
            state.transformed_body = Some(body);
        }
        ApiFlavor::OpenAi => {
            // No transformation — Chat Completions body passes through.
        }
    }
    Ok(())
}
```

- [ ] **Step 4: Wire OpenAiResponsesPipeline to run real stages**

Edit `src/pipeline/mod.rs`. Replace the stub `OpenAiResponsesPipeline::handle`:

```rust
#[async_trait]
impl Pipeline for OpenAiResponsesPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PS::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        TransformRequest.run(ctx, &env, &mut state).await?;
        let mut resp = if state.stream {
            forward_streaming(ctx, &env, &mut state).await?
        } else {
            forward_non_streaming(ctx, &env, &mut state).await?
        };
        resp.extensions_mut()
            .insert(RequestMeta::from_state(env.flavor, &state));
        Ok(resp)
    }
}
```

- [ ] **Step 5: Run full test suite**

Run: `cargo test`
Expected: all tests pass. The new pipeline now performs request-side translation; response side is still pass-through (Task 5/6 fix that).

- [ ] **Step 6: Commit**

```bash
git add src/pipeline/stages/transform_request.rs src/pipeline/mod.rs
git commit -m "feat(pipeline): wire responses request translator into TransformRequest"
```

---

## Task 5: Non-streaming response synthesizer

**Files:**
- Create: `src/transformers/openai_responses_response.rs`
- Modify: `src/transformers/mod.rs`
- Modify: `src/pipeline/stages/forward.rs` (`forward_non_streaming` synth call)

- [ ] **Step 1: Write failing test for text-only synthesis**

Create `src/transformers/openai_responses_response.rs`:

```rust
//! Synthesize OpenAI Responses non-streaming response from Chat Completions JSON.
//!
//! Spec: docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum SynthError {
    #[error("upstream body is not a JSON object")]
    NotAnObject,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

pub fn synthesize(chat_body: &[u8]) -> Result<Bytes, SynthError> {
    todo!("Task 5 step 3")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn text_only_completion_synthesizes_message_output() {
        let chat = br#"{
            "id": "chatcmpl-abc",
            "created": 1234567890,
            "model": "gpt-4o",
            "choices": [{
                "index": 0,
                "message": {"role":"assistant","content":"Hello, world."},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}
        }"#;
        let out = synthesize(chat).unwrap();
        let v = parse(&out);
        assert_eq!(v["object"], "response");
        assert_eq!(v["status"], "completed");
        assert_eq!(v["created_at"], 1234567890);
        assert_eq!(v["model"], "gpt-4o");
        let output = v["output"].as_array().unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0]["type"], "message");
        assert_eq!(output[0]["role"], "assistant");
        assert_eq!(output[0]["content"][0]["type"], "output_text");
        assert_eq!(output[0]["content"][0]["text"], "Hello, world.");
        assert_eq!(v["usage"]["input_tokens"], 10);
        assert_eq!(v["usage"]["output_tokens"], 3);
        assert_eq!(v["usage"]["total_tokens"], 13);
        assert_eq!(v["usage"]["input_tokens_details"]["cached_tokens"], 0);
        assert_eq!(v["usage"]["output_tokens_details"]["reasoning_tokens"], 0);
    }
}
```

Add `pub mod openai_responses_response;` to `src/transformers/mod.rs`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_response::tests::text_only_completion_synthesizes_message_output`
Expected: FAIL with `todo!()` panic.

- [ ] **Step 3: Implement text-only synthesis**

Replace `synthesize` body:

```rust
let value: Value = serde_json::from_slice(chat_body)?;
let obj = value.as_object().ok_or(SynthError::NotAnObject)?;

let id = obj.get("id").cloned().unwrap_or_else(|| json!(""));
let created = obj.get("created").cloned().unwrap_or_else(|| json!(0));
let model = obj.get("model").cloned().unwrap_or_else(|| json!(""));

let (output_items, status) = build_output_and_status(obj);
let usage = build_usage(obj.get("usage"));

let out = json!({
    "id": id,
    "object": "response",
    "created_at": created,
    "model": model,
    "status": status,
    "output": output_items,
    "usage": usage,
    "error": Value::Null,
});
let bytes = serde_json::to_vec(&out)?;
Ok(Bytes::from(bytes))
```

Add helpers:

```rust
fn build_output_and_status(obj: &Map<String, Value>) -> (Vec<Value>, &'static str) {
    let mut items = Vec::new();
    let choice = obj.get("choices").and_then(|c| c.get(0));
    let Some(choice) = choice else {
        return (items, "completed");
    };
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("stop");

    // Text content
    if let Some(content) = message.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            items.push(json!({
                "type": "message",
                "id": format!("msg_{}", uuid_like()),
                "role": "assistant",
                "content": [{"type": "output_text", "text": content}]
            }));
        }
    }

    // Tool calls (Task 5 step 5 fills this in)

    let status = match finish_reason {
        "length" => "incomplete",
        _ => "completed",
    };
    (items, status)
}

fn build_usage(usage: Option<&Value>) -> Value {
    let u = usage.and_then(Value::as_object);
    let pt = u.and_then(|m| m.get("prompt_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let ct = u.and_then(|m| m.get("completion_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let tt = u.and_then(|m| m.get("total_tokens")).and_then(Value::as_u64).unwrap_or(pt + ct);
    json!({
        "input_tokens": pt,
        "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": ct,
        "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": tt
    })
}

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos)
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --lib transformers::openai_responses_response::tests::text_only_completion_synthesizes_message_output`
Expected: PASS.

- [ ] **Step 5: Write failing test for tool-call synthesis**

Append to `mod tests`:

```rust
#[test]
fn tool_calls_become_function_call_items() {
    let chat = br#"{
        "id":"chatcmpl-abc","created":1,"model":"gpt-4o",
        "choices":[{
            "index":0,
            "message":{
                "role":"assistant",
                "content":null,
                "tool_calls":[{
                    "id":"call_xyz","type":"function",
                    "function":{"name":"shell","arguments":"{\"cmd\":\"ls\"}"}
                }]
            },
            "finish_reason":"tool_calls"
        }],
        "usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}
    }"#;
    let out = synthesize(chat).unwrap();
    let v = parse(&out);
    let output = v["output"].as_array().unwrap();
    assert_eq!(output.len(), 1, "no message item when content is null");
    assert_eq!(output[0]["type"], "function_call");
    assert_eq!(output[0]["call_id"], "call_xyz");
    assert_eq!(output[0]["name"], "shell");
    assert_eq!(output[0]["arguments"], "{\"cmd\":\"ls\"}");
    assert_eq!(v["status"], "completed");
}

#[test]
fn length_finish_reason_maps_to_incomplete() {
    let chat = br#"{
        "id":"x","created":1,"model":"m",
        "choices":[{"index":0,"message":{"role":"assistant","content":"truncated"},"finish_reason":"length"}],
        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
    }"#;
    let out = synthesize(chat).unwrap();
    let v = parse(&out);
    assert_eq!(v["status"], "incomplete");
}
```

- [ ] **Step 6: Run tests to verify they fail**

Run: `cargo test --lib transformers::openai_responses_response::tests::tool_calls_become_function_call_items`
Expected: FAIL — tool_calls not synthesized.

- [ ] **Step 7: Add tool-call synthesis**

In `build_output_and_status`, after the text block:

```rust
if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
    for tc in tool_calls {
        let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
        let function = tc.get("function").cloned().unwrap_or(Value::Null);
        let name = function.get("name").cloned().unwrap_or_else(|| json!(""));
        let arguments = function.get("arguments").cloned().unwrap_or_else(|| json!(""));
        items.push(json!({
            "type": "function_call",
            "id": format!("fc_{}", uuid_like()),
            "call_id": id,
            "name": name,
            "arguments": arguments,
        }));
    }
}
```

- [ ] **Step 8: Run tests to verify they pass**

Run: `cargo test --lib transformers::openai_responses_response::tests`
Expected: all PASS.

- [ ] **Step 9: Wire synthesizer into forward_non_streaming**

Edit `src/pipeline/stages/forward.rs`. In `forward_non_streaming`, the success branch currently is:

```rust
Ok(resp) if resp.status().is_success() => {
    ctx.health.record_success(&pick);
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.bytes().await.unwrap_or_default();
    let mut builder = Response::builder().status(status);
    for (k, v) in headers.iter() {
        if !is_hop_by_hop(k.as_str()) {
            builder = builder.header(k, v);
        }
    }
    return builder.body(Body::from(bytes)).map_err(|e| Error::Internal(e.to_string()));
}
```

Replace with:

```rust
Ok(resp) if resp.status().is_success() => {
    ctx.health.record_success(&pick);
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.bytes().await.unwrap_or_default();
    let final_bytes = if env.flavor == ApiFlavor::OpenAiResponses {
        crate::transformers::openai_responses_response::synthesize(&bytes)
            .map_err(|e| Error::Internal(format!("responses synth: {e}")))?
            .to_vec()
            .into()
    } else {
        bytes
    };
    let mut builder = Response::builder().status(status);
    for (k, v) in headers.iter() {
        if is_hop_by_hop(k.as_str()) || (env.flavor == ApiFlavor::OpenAiResponses && k.as_str().eq_ignore_ascii_case("content-length")) {
            continue;
        }
        builder = builder.header(k, v);
    }
    return builder.body(Body::from(final_bytes)).map_err(|e| Error::Internal(e.to_string()));
}
```

The `content-length` header from upstream is for the Chat Completions body; we strip it because the re-synthesized Responses body has a different length, and axum will compute it.

- [ ] **Step 10: Run full test suite**

Run: `cargo test`
Expected: all tests pass.

- [ ] **Step 11: Commit**

```bash
git add src/transformers/openai_responses_response.rs src/transformers/mod.rs src/pipeline/stages/forward.rs
git commit -m "feat(transformers): responses non-streaming synthesizer + forward wiring"
```

---

## Task 6: Streaming response transformer

**Files:**
- Create: `src/transformers/openai_responses_stream.rs`
- Modify: `src/transformers/mod.rs`
- Modify: `src/pipeline/stages/forward.rs` (`build_streaming_response` dispatch)

- [ ] **Step 1: Write failing test for minimal text streaming sequence**

Create `src/transformers/openai_responses_stream.rs`:

```rust
//! Re-encode Chat Completions SSE stream as OpenAI Responses SSE event sequence.
//!
//! Emits the minimal Codex-consumed event set (see design doc §"Streaming response synthesis").

use bytes::Bytes;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct ResponsesReframer {
    sent_created: bool,
    sent_message_added: bool,
    accumulated_text: String,
    response_id: String,
    model: String,
    /// Map from upstream tool_calls[index] → call_id (assigned on first delta).
    active_tool_calls: Vec<ActiveToolCall>,
    completed: bool,
}

#[derive(Default)]
struct ActiveToolCall {
    call_id: String,
    name: String,
    accumulated_args: String,
    item_id: String,
    added_emitted: bool,
}

impl ResponsesReframer {
    pub fn new() -> Self { Self::default() }

    /// Push a chunk of upstream SSE bytes; returns Responses-shaped SSE bytes (possibly empty).
    pub fn push(&mut self, chunk: &[u8]) -> Bytes { todo!("step 3") }

    /// Called at end-of-stream; emits any final events (response.completed if not yet).
    pub fn flush(&mut self) -> Bytes { todo!("step 3") }
}

fn nano_id() -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}", n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(chunks: &[Bytes]) -> String {
        let mut s = String::new();
        for c in chunks { s.push_str(std::str::from_utf8(c).unwrap()); }
        s
    }

    #[test]
    fn minimal_text_turn_emits_five_events() {
        let mut r = ResponsesReframer::new();
        let mut out = Vec::new();
        // Chat Completions SSE chunks (typical):
        out.push(r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

"#));
        out.push(r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}

"#));
        out.push(r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{"content":", world"},"finish_reason":null}]}

"#));
        out.push(r.push(br#"data: {"id":"chatcmpl-1","model":"gpt-4o","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}

"#));
        out.push(r.push(b"data: [DONE]\n\n"));
        out.push(r.flush());
        let s = join(&out);
        assert!(s.contains("\"type\":\"response.created\""), "missing response.created\n{s}");
        assert!(s.contains("\"type\":\"response.output_item.added\""), "missing output_item.added");
        assert!(s.contains("\"type\":\"response.output_text.delta\""));
        assert!(s.contains("\"delta\":\"Hello\""));
        assert!(s.contains("\"delta\":\", world\""));
        assert!(s.contains("\"type\":\"response.output_item.done\""));
        assert!(s.contains("\"text\":\"Hello, world\""));
        assert!(s.contains("\"type\":\"response.completed\""));
        assert!(s.contains("\"input_tokens\":5"));
        assert!(s.contains("\"output_tokens\":3"));
    }
}
```

Add `pub mod openai_responses_stream;` to `src/transformers/mod.rs`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_stream::tests::minimal_text_turn_emits_five_events`
Expected: FAIL with `todo!()` panic.

- [ ] **Step 3: Implement push() and flush() for text streaming**

Replace `push` and `flush`:

```rust
pub fn push(&mut self, chunk: &[u8]) -> Bytes {
    if self.completed { return Bytes::new(); }
    let mut out = Vec::new();
    let text = std::str::from_utf8(chunk).unwrap_or("");
    for line in text.split('\n') {
        let line = line.trim();
        if !line.starts_with("data:") { continue; }
        let payload = line[5..].trim();
        if payload.is_empty() { continue; }
        if payload == "[DONE]" {
            self.emit_terminal(&mut out, None);
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else { continue };
        self.process_chat_chunk(&v, &mut out);
    }
    Bytes::from(out)
}

pub fn flush(&mut self) -> Bytes {
    if self.completed { return Bytes::new(); }
    let mut out = Vec::new();
    self.emit_terminal(&mut out, None);
    Bytes::from(out)
}

impl ResponsesReframer {
    fn emit_event(out: &mut Vec<u8>, event: &Value) {
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(&serde_json::to_vec(event).unwrap_or_default());
        out.extend_from_slice(b"\n\n");
    }

    fn ensure_created(&mut self, out: &mut Vec<u8>, v: &Value) {
        if self.sent_created { return; }
        if self.response_id.is_empty() {
            self.response_id = v.get("id").and_then(Value::as_str).unwrap_or("resp_unknown").to_string();
        }
        if self.model.is_empty() {
            self.model = v.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        }
        Self::emit_event(out, &json!({
            "type": "response.created",
            "response": {"id": self.response_id, "object": "response", "model": self.model}
        }));
        self.sent_created = true;
    }

    fn process_chat_chunk(&mut self, v: &Value, out: &mut Vec<u8>) {
        self.ensure_created(out, v);

        let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else { return };
        let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
        let finish = choice.get("finish_reason").and_then(Value::as_str);

        // Text delta
        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            if !content.is_empty() {
                if !self.sent_message_added {
                    Self::emit_event(out, &json!({
                        "type":"response.output_item.added",
                        "item":{"type":"message","role":"assistant","content":[]}
                    }));
                    self.sent_message_added = true;
                }
                Self::emit_event(out, &json!({"type":"response.output_text.delta","delta":content}));
                self.accumulated_text.push_str(content);
            }
        }

        // Tool-call deltas (step 5)

        // Usage may arrive on this same chunk or in finish_reason chunk
        if finish.is_some() {
            let usage = v.get("usage").cloned();
            self.emit_terminal(out, usage);
        }
    }

    fn emit_terminal(&mut self, out: &mut Vec<u8>, usage: Option<Value>) {
        if self.completed { return; }
        if self.sent_message_added {
            Self::emit_event(out, &json!({
                "type":"response.output_item.done",
                "item":{
                    "type":"message",
                    "id": format!("msg_{}", nano_id()),
                    "role":"assistant",
                    "content":[{"type":"output_text","text": self.accumulated_text.clone()}]
                }
            }));
        }
        // Tool-call done events (step 5)

        let usage_obj = match usage.as_ref().and_then(Value::as_object) {
            Some(u) => json!({
                "input_tokens": u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
            }),
            None => json!({
                "input_tokens": 0,
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": 0,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 0,
            }),
        };
        Self::emit_event(out, &json!({
            "type":"response.completed",
            "response":{"id": self.response_id, "usage": usage_obj, "end_turn": true}
        }));
        self.completed = true;
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --lib transformers::openai_responses_stream::tests::minimal_text_turn_emits_five_events`
Expected: PASS.

- [ ] **Step 5: Write failing test for tool-call streaming**

Append to `mod tests`:

```rust
#[test]
fn tool_call_streaming_emits_input_deltas() {
    let mut r = ResponsesReframer::new();
    let mut out = Vec::new();
    out.push(r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"shell","arguments":"{\"c"}}]},"finish_reason":null}]}

"#));
    out.push(r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"md\":\"ls\"}"}}]},"finish_reason":null}]}

"#));
    out.push(r.push(br#"data: {"id":"c","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}

"#));
    out.push(r.flush());
    let s = join(&out);
    assert!(s.contains("\"type\":\"response.output_item.added\""));
    assert!(s.contains("\"type\":\"function_call\""));
    assert!(s.contains("\"call_id\":\"call_1\""));
    assert!(s.contains("\"type\":\"response.custom_tool_call_input.delta\""));
    assert!(s.contains("\"delta\":\"{\\\"c\""));
    assert!(s.contains("\"delta\":\"md\\\":\\\"ls\\\"}\""));
    assert!(s.contains("\"type\":\"response.output_item.done\""));
    assert!(s.contains("\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\""));
    assert!(s.contains("\"type\":\"response.completed\""));
}
```

- [ ] **Step 6: Run test to verify it fails**

Run: `cargo test --lib transformers::openai_responses_stream::tests::tool_call_streaming_emits_input_deltas`
Expected: FAIL — tool-call branch missing.

- [ ] **Step 7: Implement tool-call streaming**

In `process_chat_chunk`, after the text-delta block, add:

```rust
if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
    for tc in tool_calls {
        let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        while self.active_tool_calls.len() <= idx {
            self.active_tool_calls.push(ActiveToolCall::default());
        }
        let active = &mut self.active_tool_calls[idx];
        if let Some(id) = tc.get("id").and_then(Value::as_str) {
            if active.call_id.is_empty() { active.call_id = id.to_string(); }
        }
        if let Some(func) = tc.get("function").and_then(Value::as_object) {
            if let Some(name) = func.get("name").and_then(Value::as_str) {
                if active.name.is_empty() { active.name = name.to_string(); }
            }
            if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                if !active.added_emitted {
                    active.item_id = format!("fc_{}", nano_id());
                    Self::emit_event(out, &json!({
                        "type":"response.output_item.added",
                        "item":{
                            "type":"function_call",
                            "id": active.item_id,
                            "call_id": active.call_id,
                            "name": active.name,
                            "arguments": ""
                        }
                    }));
                    active.added_emitted = true;
                }
                if !args.is_empty() {
                    Self::emit_event(out, &json!({
                        "type":"response.custom_tool_call_input.delta",
                        "item_id": active.item_id,
                        "call_id": active.call_id,
                        "delta": args
                    }));
                    active.accumulated_args.push_str(args);
                }
            }
        }
    }
}
```

In `emit_terminal`, after the message done block, before usage:

```rust
for active in std::mem::take(&mut self.active_tool_calls) {
    if !active.added_emitted { continue; }
    Self::emit_event(out, &json!({
        "type":"response.output_item.done",
        "item":{
            "type":"function_call",
            "id": active.item_id,
            "call_id": active.call_id,
            "name": active.name,
            "arguments": active.accumulated_args
        }
    }));
}
```

- [ ] **Step 8: Run all stream tests**

Run: `cargo test --lib transformers::openai_responses_stream::tests`
Expected: all PASS.

- [ ] **Step 9: Wire reframer into build_streaming_response**

Edit `src/pipeline/stages/forward.rs`. In `build_streaming_response`, replace the temporary `OpenAiResponses` arm (added in Task 1 step 5) with the real reframer wiring, mirroring the Anthropic pattern:

```rust
ApiFlavor::OpenAiResponses => {
    let reframer = std::sync::Arc::new(tokio::sync::Mutex::new(
        crate::transformers::openai_responses_stream::ResponsesReframer::new(),
    ));
    let reframer_for_flush = reframer.clone();
    let mapped = upstream.then(move |chunk_res| {
        let reframer = reframer.clone();
        async move {
            match chunk_res {
                Ok(chunk) => {
                    let mut g = reframer.lock().await;
                    Ok(g.push(&chunk))
                }
                Err(e) => Err(std::io::Error::new(std::io::ErrorKind::Other, e)),
            }
        }
    });
    let tail = stream::once(async move {
        let mut g = reframer_for_flush.lock().await;
        Ok(g.flush())
    });
    mapped
        .chain(tail)
        .filter(|item| futures::future::ready(match item { Ok(b) => !b.is_empty(), Err(_) => true }))
        .boxed()
}
```

- [ ] **Step 10: Run full test suite**

Run: `cargo test`
Expected: all tests pass.

- [ ] **Step 11: Commit**

```bash
git add src/transformers/openai_responses_stream.rs src/transformers/mod.rs src/pipeline/stages/forward.rs
git commit -m "feat(transformers): responses streaming reframer + forward wiring"
```

---

## Task 7: End-to-end integration test

**Files:**
- Create: `tests/responses.rs`
- Modify: `Cargo.toml`

- [ ] **Step 1: Add test binary entry**

Edit `Cargo.toml`. Add (or extend the `[[test]]` block list):

```toml
[[test]]
name = "responses"
path = "tests/responses.rs"
```

- [ ] **Step 2: Write integration test scaffold (failing — file doesn't exist)**

Create `tests/responses.rs`. Mirror the structure of `tests/access_log.rs`. Include:

```rust
//! Integration tests for the OpenAI Responses API endpoint.

use serde_json::{json, Value};
use serial_test::serial;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// Helper that boots the proxy bound to a wiremock upstream.
// Mirror test setup pattern from existing tests/*.rs files.
async fn boot_proxy_with_upstream() -> (axum_test::TestServer, MockServer) {
    todo!("port the boot helper from existing integration tests, e.g. tests/access_log.rs")
}

#[tokio::test]
#[serial]
async fn non_streaming_text_round_trip() {
    let (proxy, upstream) = boot_proxy_with_upstream().await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-gpt4o/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-test",
            "created": 100,
            "model": "gpt-4o",
            "choices": [{"index":0,"message":{"role":"assistant","content":"Hi"},"finish_reason":"stop"}],
            "usage": {"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        })))
        .mount(&upstream)
        .await;

    let resp = proxy.post("/v1/responses")
        .add_header("Authorization", "Bearer test-key")
        .json(&json!({"model":"gpt-4o","input":"hi"}))
        .await;
    resp.assert_status_ok();
    let v: Value = resp.json();
    assert_eq!(v["object"], "response");
    assert_eq!(v["status"], "completed");
    assert_eq!(v["output"][0]["content"][0]["text"], "Hi");
}

#[tokio::test]
#[serial]
async fn streaming_text_round_trip() {
    // Wiremock with SSE body — mirror existing streaming integration test pattern.
    todo!("write SSE streaming round-trip test")
}

#[tokio::test]
#[serial]
async fn unauthorized_without_api_key() {
    let (proxy, _upstream) = boot_proxy_with_upstream().await;
    let resp = proxy.post("/v1/responses")
        .json(&json!({"model":"gpt-4o","input":"hi"}))
        .await;
    resp.assert_status(axum::http::StatusCode::UNAUTHORIZED);
}
```

- [ ] **Step 3: Inspect existing integration tests for the boot helper pattern**

Run: `cargo test --test access_log -- --list 2>&1 | head` — confirm the test compiles.
Read `tests/access_log.rs` and any `tests/common/mod.rs` to find the canonical proxy + wiremock boot helper.

If a shared helper exists in `tests/common/mod.rs`, import and use it. If not, copy the bootstrap code from the existing integration test that's most similar.

- [ ] **Step 4: Replace todo!() boots with real implementation**

Use the boot helper found in step 3. Set `MODEL_MAPPER_RULES_PATH` to a temp file mapping `"gpt-4o"` to deployment id `"dep-gpt4o"` and the upstream's mock path. Set `API_KEYS=[{"key":"test-key","label":"smoke"}]`.

- [ ] **Step 5: Run integration tests**

Run: `cargo test --test responses`
Expected: `non_streaming_text_round_trip` and `unauthorized_without_api_key` PASS. `streaming_text_round_trip` is implemented in step 6.

- [ ] **Step 6: Implement streaming integration test**

Replace the streaming `todo!()`. Mock the upstream with an SSE body:

```rust
let sse_body = "data: {\"id\":\"c\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"c\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\ndata: [DONE]\n\n";

Mock::given(method("POST"))
    .and(path("/v2/inference/deployments/dep-gpt4o/chat/completions"))
    .respond_with(
        ResponseTemplate::new(200)
            .insert_header("Content-Type", "text/event-stream")
            .set_body_raw(sse_body.as_bytes(), "text/event-stream"),
    )
    .mount(&upstream)
    .await;

let resp = proxy.post("/v1/responses")
    .add_header("Authorization", "Bearer test-key")
    .json(&json!({"model":"gpt-4o","input":"hi","stream":true}))
    .await;
resp.assert_status_ok();
let body = resp.text();
assert!(body.contains("\"type\":\"response.created\""));
assert!(body.contains("\"type\":\"response.output_item.added\""));
assert!(body.contains("\"delta\":\"Hi\""));
assert!(body.contains("\"type\":\"response.completed\""));
```

- [ ] **Step 7: Run full integration test suite**

Run: `cargo test --test responses`
Expected: all three tests PASS.

- [ ] **Step 8: Run full test suite + lints**

Run in parallel:
```bash
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```
Expected: all green.

- [ ] **Step 9: Commit**

```bash
git add tests/responses.rs Cargo.toml
git commit -m "test(integration): wiremock-backed responses endpoint round-trip"
```

---

## Task 8: README documentation block

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Read current README to find the right insertion point**

Read `README.md` in full. Identify a "Supported endpoints" or "API surface" section, or insert near the existing OpenAI/Anthropic mention.

- [ ] **Step 2: Add the documentation section**

Insert this section verbatim (taken from spec §"Documented Limitations"):

```markdown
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
```

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document OpenAI Responses API support and limitations"
```

---

## Task 9: Live verification with Codex CLI 0.84+

**This task is manual — no code changes. Document outcomes in the commit message of any follow-up fix.**

- [ ] **Step 1: Boot the proxy locally with intprod-eu12 binding**

Run the proxy with the same env-var configuration used in Tranche C live validation (full `AICORE_*` vars + `API_KEYS` + `MODEL_MAPPER_RULES_PATH` + `RUST_LOG=info,aicore_proxy=info`).

- [ ] **Step 2: Configure Codex CLI to point at the proxy**

In `~/.codex/config.toml` (or appropriate Codex config file), set:

```toml
[providers.aicore]
base_url = "http://127.0.0.1:3030/v1"
api_key = "<the API_KEYS value>"
wire_api = "responses"
model = "<a SAP gpt-4o-class deployment alias>"
```

- [ ] **Step 3: Run a non-tool prompt**

```
codex exec "What is 2 + 2?"
```

Expected:
- Codex receives a response.
- Proxy access log shows one line with `flavor=openai_responses model=<id> chosen_deployment=<dep>`.

- [ ] **Step 4: Run a tool-using prompt**

```
codex exec "List the files in the current directory using the shell tool."
```

Expected:
- Codex executes the tool round-trip.
- Proxy log shows two access lines (one for the tool-call response, one for the synthesis turn).

- [ ] **Step 5: Document any findings**

If everything works: short note in chat.
If any bug surfaces: file follow-up issue with the failing prompt + log excerpt + Codex version. Do **not** roll into Tranche D — keep the tranche scope tight.

---

## Final review checklist

After all tasks complete:

- [ ] `cargo test` — all passing
- [ ] `cargo clippy -- -D warnings` — clean
- [ ] `cargo fmt --check` — clean
- [ ] All commits land on the branch with conventional-commit messages
- [ ] README block accurately reflects what was built
- [ ] Codex CLI live verification succeeded
- [ ] Spec file at `docs/superpowers/specs/2026-06-01-aicore-proxy-tranche-d-design.md` is consistent with what shipped — update if any decision changed during implementation

---

## Notes for the implementer

- **Mutation discipline:** Per `~/.claude/rules/coding-style.md`, prefer returning new values. The reframer is necessarily stateful (streaming state machine) — that's the right place for `&mut self`. Stage code accepting `&mut PipelineState` follows the existing pipeline pattern.
- **Borrowing discipline:** Transformer functions take `&[u8]` and return `Bytes`. Don't take `Bytes` by value at the boundary — caller may need it.
- **Error handling:** Use `thiserror` for transformer errors (matches existing `anthropic_request::TransformError` pattern). Map at the stage boundary into `Error::BadRequest`.
- **Dropped-field policy:** Single `tracing::debug!` site for reasoning. Other drops (store, include, etc.) are silent — they're a normal part of the wire shape and don't warrant a log every request.
- **Streaming state machine:** The reframer's only nontrivial invariant is that `response.completed` is emitted exactly once. Both `[DONE]` and end-of-stream `flush()` paths funnel through `emit_terminal`, which sets `self.completed` to short-circuit. Tests cover both paths.
- **Forward.rs caution:** Task 1 step 5 introduces a temporary `OpenAiResponses` arm in `build_streaming_response`. Task 6 step 9 replaces it. Don't forget the swap.

---

## Execution

Plan complete and saved to `docs/superpowers/plans/2026-06-01-aicore-proxy-tranche-d.md`.

Two execution options:

1. **Subagent-Driven (recommended)** — fresh subagent per task, two-stage review per task, fast iteration in this session.
2. **Inline Execution** — execute tasks in this session using `superpowers:executing-plans`, batched checkpoints.

Which approach?
