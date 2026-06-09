# AI Core Proxy

A Rust proxy that fronts SAP AI Core with OpenAI- and Anthropic-compatible APIs.
Drop-in target for Claude Code, Codex CLI, OpenAI SDK, and Anthropic SDK — they
connect to the proxy unchanged and the proxy translates to SAP AI Core's
deployment-scoped endpoints.

## Quick start

```bash
# 1. Build (Rust 1.83 is pinned via rust-toolchain.toml)
cargo build --release

# 2. Configure (.env or shell exports — minimum required vars)
cp .env.example .env && $EDITOR .env
#   AICORE_CLIENT_ID / AICORE_CLIENT_SECRET / AICORE_AUTH_URL / AICORE_BASE_URL
#   API_KEYS=[{"key":"sk-replace-me","label":"local-dev"}]
#   MODEL_MAPPER_RULES_PATH=./rules.json

# 3. Run — listens on 0.0.0.0:3030 by default
target/release/aicore-proxy

# 4. Smoke check
curl -s -H "Authorization: Bearer sk-replace-me" \
     http://localhost:3030/v1/models | jq '.data[].id'
```

## Use with Claude Code

Claude Code reads `ANTHROPIC_BASE_URL` and `ANTHROPIC_AUTH_TOKEN`. Point them at
the proxy and Claude Code's `/v1/messages` calls land on SAP AI Core's Anthropic
deployments.

```bash
# In your client shell
export ANTHROPIC_BASE_URL="http://localhost:3030"
export ANTHROPIC_AUTH_TOKEN="sk-replace-me"          # any value from API_KEYS
export ANTHROPIC_MODEL="anthropic--claude-4.6-sonnet" # optional, pin a deployment
claude
```

To make this permanent, drop the exports into your shell rc or scope them to a
project via `direnv` (`.envrc`).

## Use with Codex CLI / OpenAI SDK

Codex CLI defines its setting in the ` ~/.codex/config.toml`:

```bash
export AICORE_KEY="sk-replace-me"
```

```toml
model_provider = "aicore-proxy"
model = "gpt-5"
web_search = "disabled"

[model_providers.aicore-proxy]
name = "aicore-proxy"
base_url = "http://localhost:3030/v1"
wire_api = "responses"
env_key = "AICORE_KEY"
```

## Tests

```bash
cargo test                                       # full suite
cargo clippy --all-targets -- -D warnings        # lint gate
cargo fmt --all -- --check                       # format gate
```
