# Tranche B Implementation Plan — OpenAI + Anthropic Pipeline

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire the Tranche A foundation into a working inference proxy that serves OpenAI Chat Completions and Anthropic Messages backed by SAP AI Core, with model mapping, health-aware routing, retries with deadlines, and SSE reframing.

**Architecture:** A request enters via `routing/v1.rs`, gets stamped with its `ApiFlavor` by a per-route layer, runs through `AuthLayer`, then through a `Pipeline` of three pre-Forward stages (Validate → MapAndResolve → TransformRequest) and a terminal `Forward` stage that owns I/O, retries, and SSE reframing. Shared state lives in `Context` (renamed from `AppState`) with `ArcSwap` snapshots for tokens and catalog.

**Tech Stack:** Rust 1.83, axum 0.7, tokio 1.40, reqwest 0.12 (rustls), arc_swap, dashmap, async-trait, serde_json, bytes, futures, wiremock (test).

**Spec:** `docs/specs/2026-05-31-aicore-proxy-tranche-b-design.md`

---

## Task 1: Rename `AppState` → `Context`

**Files:**
- Rename: `src/state.rs` → `src/context.rs`
- Modify: `src/lib.rs`
- Modify: every consumer of `AppState` (currently `src/main.rs`, `src/routing/mod.rs`, `src/auth/mod.rs` if present)

- [ ] **Step 1: Rename the file**

```bash
git mv src/state.rs src/context.rs
```

- [ ] **Step 2: Rename the type inside `src/context.rs`**

Open `src/context.rs` and replace every occurrence of `AppState` with `Context`. The struct, its `impl` blocks, and any `Self` references stay; only the identifier changes.

- [ ] **Step 3: Update `src/lib.rs` module declaration**

Replace `pub mod state;` with `pub mod context;`. If there is a `pub use state::AppState;` re-export, replace it with `pub use context::Context;`.

- [ ] **Step 4: Update all callers**

```bash
grep -rln "AppState" src/ | xargs sed -i '' 's/AppState/Context/g'
grep -rln "crate::state" src/ | xargs sed -i '' 's/crate::state/crate::context/g'
grep -rln "use crate::state" src/ | xargs sed -i '' 's/use crate::state/use crate::context/g'
```

- [ ] **Step 5: Build and test**

Run: `cargo build && cargo test`
Expected: green. Tranche A's 21 tests still pass; no behavior changed.

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "refactor: rename AppState to Context, src/state.rs to src/context.rs"
```

---

## Task 2: Add new types module (`ApiFlavor`, `RouteKind`, `ModelName`, `DeploymentId`)

**Files:**
- Create: `src/types.rs`
- Modify: `src/lib.rs`

If `ApiFlavor` already exists from Tranche A, **move** it from its current home into `src/types.rs` and update imports — do not duplicate.

- [ ] **Step 1: Write the failing test**

Append to `src/types.rs` (create the file with this content):

```rust
//! Shared domain types used across pipelines, routing, and state.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiFlavor {
    OpenAi,
    Anthropic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RouteKind {
    OpenAiChat,
    AnthropicMessages,
    Models,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModelName(pub String);

impl ModelName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeploymentId(pub String);

impl DeploymentId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeploymentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_name_round_trip() {
        let m = ModelName::new("gpt-4o");
        assert_eq!(m.as_str(), "gpt-4o");
        assert_eq!(m.to_string(), "gpt-4o");
    }

    #[test]
    fn deployment_id_round_trip() {
        let d = DeploymentId::new("dep-123");
        assert_eq!(d.as_str(), "dep-123");
        assert_eq!(d.to_string(), "dep-123");
    }

    #[test]
    fn api_flavor_eq() {
        assert_eq!(ApiFlavor::OpenAi, ApiFlavor::OpenAi);
        assert_ne!(ApiFlavor::OpenAi, ApiFlavor::Anthropic);
    }
}
```

- [ ] **Step 2: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod types;
```

- [ ] **Step 3: If `ApiFlavor` already exists elsewhere, migrate**

```bash
grep -rln "enum ApiFlavor" src/
```

If it appears in any file other than `src/types.rs`, delete the duplicate definition and replace its imports with `use crate::types::ApiFlavor;`. Then run `cargo build`.

- [ ] **Step 4: Run tests**

Run: `cargo test types::`
Expected: 3 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/types.rs src/lib.rs
git commit -m "feat(types): add ApiFlavor, RouteKind, ModelName, DeploymentId"
```

---

## Task 3: Extend `Config` with Tranche B env vars

**Files:**
- Modify: `src/config.rs` (Tranche A file)

- [ ] **Step 1: Write the failing test**

Add to the `#[cfg(test)] mod tests` block in `src/config.rs`:

```rust
#[test]
fn config_loads_tranche_b_env_vars() {
    std::env::set_var("AICORE_OPENAI_PATH_TEMPLATE", "/v2/inference/deployments/{deployment_id}/chat/completions");
    std::env::set_var("AICORE_ANTHROPIC_PATH_TEMPLATE", "/v2/inference/deployments/{deployment_id}/invoke");
    std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
    std::env::set_var("MODEL_MAPPER_RULES_PATH", "/tmp/rules.json");
    // Re-load all required vars from Tranche A as well
    std::env::set_var("AICORE_AUTH_URL", "https://auth.example/oauth/token");
    std::env::set_var("AICORE_BASE_URL", "https://api.example");
    std::env::set_var("AICORE_CLIENT_ID", "id");
    std::env::set_var("AICORE_CLIENT_SECRET", "secret");
    std::env::set_var("PROXY_API_KEYS", "k1");

    let cfg = Config::from_env().expect("load");
    assert_eq!(cfg.openai_path_template, "/v2/inference/deployments/{deployment_id}/chat/completions");
    assert_eq!(cfg.anthropic_path_template, "/v2/inference/deployments/{deployment_id}/invoke");
    assert_eq!(cfg.ai_resource_group, "default");
    assert_eq!(cfg.anthropic_version, "bedrock-2023-05-31"); // default
    assert_eq!(cfg.catalog_refresh_interval_ms, 300_000);    // default
    assert_eq!(cfg.catalog_refresh_jitter_pct, 10);          // default
    assert_eq!(cfg.refresh_failure_error_threshold, 3);
    assert_eq!(cfg.health_failure_threshold, 3);
    assert_eq!(cfg.health_cooldown_ms, 30_000);
    assert_eq!(cfg.retry_budget, 3);
    assert_eq!(cfg.request_timeout_ms, 60_000);
    assert_eq!(cfg.total_deadline_ms, 120_000);
    assert_eq!(cfg.backoff_base_ms, 100);
    assert_eq!(cfg.backoff_max_ms, 5_000);
    assert_eq!(cfg.model_mapper_rules_path, "/tmp/rules.json");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test config::tests::config_loads_tranche_b_env_vars`
Expected: FAIL — fields don't exist on `Config`.

- [ ] **Step 3: Add fields to `Config`**

Inside the `Config` struct in `src/config.rs`, add:

```rust
pub openai_path_template: String,
pub anthropic_path_template: String,
pub ai_resource_group: String,
pub anthropic_version: String,
pub catalog_refresh_interval_ms: u64,
pub catalog_refresh_jitter_pct: u8,
pub refresh_failure_error_threshold: u32,
pub health_failure_threshold: u32,
pub health_cooldown_ms: u64,
pub retry_budget: u32,
pub request_timeout_ms: u64,
pub total_deadline_ms: u64,
pub backoff_base_ms: u64,
pub backoff_max_ms: u64,
pub model_mapper_rules_path: String,
```

- [ ] **Step 4: Populate them in `Config::from_env`**

Inside `from_env`, before the final `Ok(Config { ... })`, add:

```rust
let openai_path_template = require("AICORE_OPENAI_PATH_TEMPLATE")?;
let anthropic_path_template = require("AICORE_ANTHROPIC_PATH_TEMPLATE")?;
let ai_resource_group = require("AICORE_AI_RESOURCE_GROUP")?;
let anthropic_version = std::env::var("AICORE_ANTHROPIC_VERSION")
    .unwrap_or_else(|_| "bedrock-2023-05-31".to_string());
let catalog_refresh_interval_ms = parse_u64("CATALOG_REFRESH_INTERVAL_MS", 300_000)?;
let catalog_refresh_jitter_pct = parse_u8("CATALOG_REFRESH_JITTER_PCT", 10)?;
let refresh_failure_error_threshold = parse_u32("REFRESH_FAILURE_ERROR_THRESHOLD", 3)?;
let health_failure_threshold = parse_u32("HEALTH_FAILURE_THRESHOLD", 3)?;
let health_cooldown_ms = parse_u64("HEALTH_COOLDOWN_MS", 30_000)?;
let retry_budget = parse_u32("RETRY_BUDGET", 3)?;
let request_timeout_ms = parse_u64("REQUEST_TIMEOUT_MS", 60_000)?;
let total_deadline_ms = parse_u64("TOTAL_DEADLINE_MS", 120_000)?;
let backoff_base_ms = parse_u64("BACKOFF_BASE_MS", 100)?;
let backoff_max_ms = parse_u64("BACKOFF_MAX_MS", 5_000)?;
let model_mapper_rules_path = require("MODEL_MAPPER_RULES_PATH")?;
```

Add the helpers near the top of `from_env` (or as private fns) if not already present:

```rust
fn parse_u64(key: &str, default: u64) -> Result<u64, ConfigError> {
    match std::env::var(key) {
        Ok(s) => s.parse().map_err(|_| ConfigError::Invalid(key.into())),
        Err(_) => Ok(default),
    }
}
fn parse_u32(key: &str, default: u32) -> Result<u32, ConfigError> {
    match std::env::var(key) {
        Ok(s) => s.parse().map_err(|_| ConfigError::Invalid(key.into())),
        Err(_) => Ok(default),
    }
}
fn parse_u8(key: &str, default: u8) -> Result<u8, ConfigError> {
    match std::env::var(key) {
        Ok(s) => s.parse().map_err(|_| ConfigError::Invalid(key.into())),
        Err(_) => Ok(default),
    }
}
```

If `ConfigError::Invalid(String)` doesn't exist, add it as a variant on the existing `ConfigError`.

Add all new fields into the returned `Config { ... }` literal at the bottom of `from_env`.

- [ ] **Step 5: Run test to verify it passes**

Run: `cargo test config::tests::config_loads_tranche_b_env_vars`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/config.rs
git commit -m "feat(config): add Tranche B env vars (path templates, refresh, health, retry)"
```

---

## Task 4: Round-robin counter (`src/rr.rs`)

**Files:**
- Create: `src/rr.rs`
- Modify: `src/lib.rs`

- [ ] **Step 1: Write the failing test**

Create `src/rr.rs`:

```rust
//! Per-model round-robin counter.

use crate::types::ModelName;
use dashmap::DashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub struct RoundRobin {
    inner: DashMap<ModelName, AtomicUsize>,
}

impl RoundRobin {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { inner: DashMap::new() })
    }

    /// Returns the next index in `0..len`. If `len == 0`, returns 0.
    pub fn next_index(&self, model: &ModelName, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let counter = self.inner.entry(model.clone()).or_insert_with(|| AtomicUsize::new(0));
        counter.fetch_add(1, Ordering::Relaxed) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_through_indices() {
        let rr = RoundRobin::new();
        let m = ModelName::new("gpt-4o");
        assert_eq!(rr.next_index(&m, 3), 0);
        assert_eq!(rr.next_index(&m, 3), 1);
        assert_eq!(rr.next_index(&m, 3), 2);
        assert_eq!(rr.next_index(&m, 3), 0);
    }

    #[test]
    fn independent_per_model() {
        let rr = RoundRobin::new();
        let a = ModelName::new("a");
        let b = ModelName::new("b");
        assert_eq!(rr.next_index(&a, 2), 0);
        assert_eq!(rr.next_index(&b, 2), 0);
        assert_eq!(rr.next_index(&a, 2), 1);
        assert_eq!(rr.next_index(&b, 2), 1);
    }

    #[test]
    fn zero_len_returns_zero() {
        let rr = RoundRobin::new();
        assert_eq!(rr.next_index(&ModelName::new("x"), 0), 0);
    }

    #[test]
    fn balanced_under_concurrency() {
        use std::sync::atomic::AtomicUsize;
        use std::thread;

        let rr = RoundRobin::new();
        let m = ModelName::new("c");
        let buckets: Arc<[AtomicUsize; 4]> =
            Arc::new([AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)]);

        let mut handles = vec![];
        for _ in 0..8 {
            let rr = rr.clone();
            let m = m.clone();
            let buckets = buckets.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    let i = rr.next_index(&m, 4);
                    buckets[i].fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        for h in handles { h.join().unwrap(); }

        let total: usize = buckets.iter().map(|c| c.load(Ordering::Relaxed)).sum();
        assert_eq!(total, 8000);
        for c in buckets.iter() {
            let n = c.load(Ordering::Relaxed);
            assert!(n >= 1900 && n <= 2100, "bucket {} not balanced", n);
        }
    }
}
```

- [ ] **Step 2: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod rr;
```

- [ ] **Step 3: Verify dashmap is in Cargo.toml**

```bash
grep dashmap Cargo.toml
```

If absent, add to `[dependencies]`: `dashmap = "6"`.

- [ ] **Step 4: Run tests**

Run: `cargo test rr::`
Expected: 4 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/rr.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat(rr): per-model round-robin counter"
```

---

## Task 5: Health state (`src/health.rs`)

**Files:**
- Create: `src/health.rs`
- Modify: `src/lib.rs`

- [ ] **Step 1: Write the failing test**

Create `src/health.rs`:

```rust
//! Per-deployment health tracking with cooldown.

use crate::types::DeploymentId;
use dashmap::DashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct HealthState {
    cooldown_until_ms: AtomicU64, // unix epoch millis; 0 == not cooling down
    failure_count: AtomicU32,
}

impl HealthState {
    pub fn new() -> Self {
        Self {
            cooldown_until_ms: AtomicU64::new(0),
            failure_count: AtomicU32::new(0),
        }
    }

    pub fn is_healthy(&self, now_ms: u64) -> bool {
        self.cooldown_until_ms.load(Ordering::Relaxed) <= now_ms
    }

    pub fn cooldown_remaining(&self, now_ms: u64) -> u64 {
        let until = self.cooldown_until_ms.load(Ordering::Relaxed);
        until.saturating_sub(now_ms)
    }

    pub fn record_success(&self) {
        self.failure_count.store(0, Ordering::Relaxed);
        self.cooldown_until_ms.store(0, Ordering::Relaxed);
    }

    /// Returns true if the cooldown was newly engaged.
    pub fn record_failure(&self, threshold: u32, cooldown_ms: u64, now_ms: u64) -> bool {
        let n = self.failure_count.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= threshold {
            self.cooldown_until_ms.store(now_ms + cooldown_ms, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
pub struct HealthMap {
    inner: DashMap<DeploymentId, HealthState>,
}

impl HealthMap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { inner: DashMap::new() })
    }

    pub fn is_healthy(&self, id: &DeploymentId, now_ms: u64) -> bool {
        match self.inner.get(id) {
            Some(h) => h.is_healthy(now_ms),
            None => true,
        }
    }

    pub fn cooldown_remaining(&self, id: &DeploymentId, now_ms: u64) -> u64 {
        match self.inner.get(id) {
            Some(h) => h.cooldown_remaining(now_ms),
            None => 0,
        }
    }

    pub fn record_success(&self, id: &DeploymentId) {
        self.inner.entry(id.clone()).or_insert_with(HealthState::new).record_success();
    }

    pub fn record_failure(&self, id: &DeploymentId, threshold: u32, cooldown: Duration, now_ms: u64) -> bool {
        self.inner
            .entry(id.clone())
            .or_insert_with(HealthState::new)
            .record_failure(threshold, cooldown.as_millis() as u64, now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_id_is_healthy() {
        let m = HealthMap::new();
        assert!(m.is_healthy(&DeploymentId::new("dep1"), 0));
    }

    #[test]
    fn failures_below_threshold_keep_healthy() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        assert!(!m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(!m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(m.is_healthy(&id, 1_000));
    }

    #[test]
    fn threshold_engages_cooldown() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        assert!(m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(!m.is_healthy(&id, 1_000));
        assert!(!m.is_healthy(&id, 30_999));
        assert!(m.is_healthy(&id, 31_001));
    }

    #[test]
    fn success_clears_state() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_success(&id);
        assert!(m.is_healthy(&id, 1_000));
    }

    #[test]
    fn cooldown_remaining_reports_correctly() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 1, Duration::from_secs(30), 1_000);
        assert_eq!(m.cooldown_remaining(&id, 1_000), 30_000);
        assert_eq!(m.cooldown_remaining(&id, 20_000), 11_000);
        assert_eq!(m.cooldown_remaining(&id, 100_000), 0);
    }
}
```

- [ ] **Step 2: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod health;
```

- [ ] **Step 3: Run tests**

Run: `cargo test health::`
Expected: 5 tests pass.

- [ ] **Step 4: Commit**

```bash
git add src/health.rs src/lib.rs
git commit -m "feat(health): per-deployment health with packed atomic cooldown"
```

---

## Task 6: Model mapper (`src/model_mapper.rs`)

**Files:**
- Create: `src/model_mapper.rs`
- Modify: `src/lib.rs`

The mapper holds two static rule sets loaded from JSON: `legacy_upgrades` (one-shot rename, e.g. `gpt-4` → `gpt-4o`) and `fallbacks` (an ordered list of acceptable substitutes when the primary model is absent from the catalog). `resolve()` walks the chain and intersects with whatever the catalog currently has.

- [ ] **Step 1: Write the failing test**

Create `src/model_mapper.rs`:

```rust
//! Maps client-supplied model names to ordered candidate deployments.
//!
//! Two static rule sets:
//!   - legacy_upgrades: client_name -> canonical_name (one-shot rename)
//!   - fallbacks:       canonical_name -> [canonical_name, alt_1, alt_2, ...]
//!
//! `resolve()` intersects the fallback chain with the live catalog snapshot
//! and returns deployments in priority order.

use crate::catalog::CatalogSnapshot;
use crate::types::{DeploymentId, ModelName};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
struct RulesFile {
    legacy_upgrades: HashMap<String, String>,
    fallbacks: HashMap<String, Vec<String>>,
}

pub struct ModelMapper {
    legacy_upgrades: HashMap<ModelName, ModelName>,
    fallbacks: HashMap<ModelName, Vec<ModelName>>,
}

#[derive(Debug, thiserror::Error)]
pub enum MapperError {
    #[error("read rules: {0}")]
    Read(#[from] std::io::Error),
    #[error("parse rules: {0}")]
    Parse(#[from] serde_json::Error),
}

impl ModelMapper {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, MapperError> {
        let bytes = std::fs::read(path)?;
        let rules: RulesFile = serde_json::from_slice(&bytes)?;
        Ok(Self {
            legacy_upgrades: rules
                .legacy_upgrades
                .into_iter()
                .map(|(k, v)| (ModelName::new(k), ModelName::new(v)))
                .collect(),
            fallbacks: rules
                .fallbacks
                .into_iter()
                .map(|(k, v)| (ModelName::new(k), v.into_iter().map(ModelName::new).collect()))
                .collect(),
        })
    }

    /// One-shot rename. Unknown models pass through unchanged.
    pub fn legacy_upgrade(&self, m: &ModelName) -> ModelName {
        self.legacy_upgrades.get(m).cloned().unwrap_or_else(|| m.clone())
    }

    /// Returns deployments in fallback-priority order that exist in the catalog.
    /// The primary model is implicitly first in the chain.
    pub fn resolve(&self, m: &ModelName, catalog: &CatalogSnapshot) -> Vec<DeploymentId> {
        let mut chain: Vec<&ModelName> = vec![m];
        if let Some(extras) = self.fallbacks.get(m) {
            for alt in extras {
                if alt != m {
                    chain.push(alt);
                }
            }
        }

        let mut out = Vec::new();
        for name in chain {
            for id in catalog.deployments_for(name) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogSnapshot;
    use std::io::Write;

    fn fixture(json: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(json.as_bytes()).unwrap();
        f
    }

    #[test]
    fn legacy_upgrade_renames_known_model() {
        let f = fixture(r#"{"legacy_upgrades":{"gpt-4":"gpt-4o"},"fallbacks":{}}"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        assert_eq!(m.legacy_upgrade(&ModelName::new("gpt-4")), ModelName::new("gpt-4o"));
    }

    #[test]
    fn legacy_upgrade_passes_through_unknown() {
        let f = fixture(r#"{"legacy_upgrades":{},"fallbacks":{}}"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        assert_eq!(m.legacy_upgrade(&ModelName::new("unknown")), ModelName::new("unknown"));
    }

    #[test]
    fn resolve_returns_primary_first_then_fallbacks() {
        let f = fixture(r#"{
            "legacy_upgrades":{},
            "fallbacks":{"gpt-4o":["gpt-4o","gpt-4-turbo"]}
        }"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![
            ("gpt-4o", "dep-a"),
            ("gpt-4-turbo", "dep-b"),
        ]);
        let got = m.resolve(&ModelName::new("gpt-4o"), &cat);
        assert_eq!(got, vec![DeploymentId::new("dep-a"), DeploymentId::new("dep-b")]);
    }

    #[test]
    fn resolve_skips_models_absent_from_catalog() {
        let f = fixture(r#"{
            "legacy_upgrades":{},
            "fallbacks":{"gpt-4o":["gpt-4o","gpt-4-turbo"]}
        }"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4-turbo", "dep-b")]);
        let got = m.resolve(&ModelName::new("gpt-4o"), &cat);
        assert_eq!(got, vec![DeploymentId::new("dep-b")]);
    }

    #[test]
    fn resolve_returns_empty_when_no_match() {
        let f = fixture(r#"{"legacy_upgrades":{},"fallbacks":{}}"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![]);
        let got = m.resolve(&ModelName::new("ghost"), &cat);
        assert!(got.is_empty());
    }

    #[test]
    fn resolve_dedupes_repeats() {
        // catalog has the same deployment listed under two model names (rare,
        // but we still de-dup): primary -> [a]; fallback -> [a]
        let f = fixture(r#"{
            "legacy_upgrades":{},
            "fallbacks":{"alpha":["alpha","beta"]}
        }"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![
            ("alpha", "shared"),
            ("beta", "shared"),
        ]);
        let got = m.resolve(&ModelName::new("alpha"), &cat);
        assert_eq!(got, vec![DeploymentId::new("shared")]);
    }
}
```

- [ ] **Step 2: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod model_mapper;
```

- [ ] **Step 3: Verify dependencies**

```bash
grep -E '^(thiserror|serde|serde_json|tempfile)' Cargo.toml
```

Required in `[dependencies]`: `thiserror = "1"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`. Required in `[dev-dependencies]`: `tempfile = "3"`. Add anything missing.

- [ ] **Step 4: Run tests**

Note: `CatalogSnapshot::from_pairs` is defined in Task 7. This task's tests will not compile until Task 7 is also merged. That's intentional — these two tasks form a tight cycle. Run `cargo build` here to confirm the mapper code itself compiles in isolation if you stub `CatalogSnapshot` with a `mod catalog { pub struct CatalogSnapshot; impl CatalogSnapshot { pub fn deployments_for(&self, _: &crate::types::ModelName) -> Vec<crate::types::DeploymentId> { vec![] } } }` placeholder, then revert before Task 7. Or simply chain Task 7 immediately and run tests once.

If you choose the chain-and-test approach, skip to Task 7 and return here for Steps 5–6.

- [ ] **Step 5: Run tests (after Task 7)**

Run: `cargo test model_mapper::`
Expected: 6 tests pass.

- [ ] **Step 6: Commit**

```bash
git add src/model_mapper.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat(model_mapper): legacy upgrades + fallback resolution against catalog"
```

## Task 7: Catalog snapshot (`src/catalog.rs`)

**Files:**
- Create: `src/catalog.rs`
- Modify: `src/lib.rs`

The catalog is an immutable snapshot held inside `Arc<ArcSwap<CatalogSnapshot>>` on `Context`. This task creates the snapshot type and its parser; Task 8 adds the background refresher.

The SAP AI Core `/v2/lm/deployments` response schema is documented in [`docs/specs/2026-05-31-aicore-proxy-rust-design.md`](2026-05-31-aicore-proxy-rust-design.md) §4. The fields we care about are `id`, `details.resources.backend_details.model.name`, and `status` (we only keep `RUNNING`).

- [ ] **Step 1: Write the failing test**

Create `src/catalog.rs`:

```rust
//! Deployment catalog snapshot — immutable, hot-swapped via ArcSwap.

use crate::types::{DeploymentId, ModelName};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub deployment_id: DeploymentId,
    pub model: ModelName,
}

#[derive(Debug, Default, Clone)]
pub struct CatalogSnapshot {
    by_model: HashMap<ModelName, Vec<DeploymentId>>,
    entries: Vec<CatalogEntry>,
}

impl CatalogSnapshot {
    pub fn empty() -> Arc<Self> {
        Arc::new(Self::default())
    }

    #[cfg(any(test, feature = "test-helpers"))]
    pub fn from_pairs<I, S1, S2>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (S1, S2)>,
        S1: Into<String>,
        S2: Into<String>,
    {
        let mut by_model: HashMap<ModelName, Vec<DeploymentId>> = HashMap::new();
        let mut entries = Vec::new();
        for (m, d) in pairs {
            let model = ModelName::new(m);
            let dep = DeploymentId::new(d);
            by_model.entry(model.clone()).or_default().push(dep.clone());
            entries.push(CatalogEntry { deployment_id: dep, model });
        }
        Self { by_model, entries }
    }

    pub fn deployments_for(&self, model: &ModelName) -> Vec<DeploymentId> {
        self.by_model.get(model).cloned().unwrap_or_default()
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ---------- wire format ----------

#[derive(Debug, Deserialize)]
struct DeploymentsEnvelope {
    resources: Vec<RawDeployment>,
}

#[derive(Debug, Deserialize)]
struct RawDeployment {
    id: String,
    status: String,
    #[serde(default)]
    details: Option<RawDetails>,
}

#[derive(Debug, Deserialize)]
struct RawDetails {
    #[serde(default)]
    resources: Option<RawResources>,
}

#[derive(Debug, Deserialize)]
struct RawResources {
    #[serde(default)]
    backend_details: Option<RawBackend>,
}

#[derive(Debug, Deserialize)]
struct RawBackend {
    #[serde(default)]
    model: Option<RawModel>,
}

#[derive(Debug, Deserialize)]
struct RawModel {
    name: String,
}

impl CatalogSnapshot {
    pub fn from_deployments_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        let env: DeploymentsEnvelope = serde_json::from_slice(bytes)?;
        let mut entries = Vec::new();
        let mut by_model: HashMap<ModelName, Vec<DeploymentId>> = HashMap::new();
        for d in env.resources {
            if d.status != "RUNNING" {
                continue;
            }
            let Some(name) = d
                .details
                .and_then(|x| x.resources)
                .and_then(|x| x.backend_details)
                .and_then(|x| x.model)
                .map(|x| x.name)
            else {
                continue;
            };
            let model = ModelName::new(name);
            let dep = DeploymentId::new(d.id);
            by_model.entry(model.clone()).or_default().push(dep.clone());
            entries.push(CatalogEntry { deployment_id: dep, model });
        }
        Ok(Self { by_model, entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_pairs_builds_lookup_map() {
        let snap = CatalogSnapshot::from_pairs(vec![
            ("gpt-4o", "dep-a"),
            ("gpt-4o", "dep-b"),
            ("claude-3-5", "dep-c"),
        ]);
        assert_eq!(snap.len(), 3);
        let gpt = snap.deployments_for(&ModelName::new("gpt-4o"));
        assert_eq!(gpt, vec![DeploymentId::new("dep-a"), DeploymentId::new("dep-b")]);
    }

    #[test]
    fn deployments_for_missing_model_returns_empty() {
        let snap = CatalogSnapshot::default();
        assert!(snap.deployments_for(&ModelName::new("none")).is_empty());
    }

    #[test]
    fn parses_running_deployments() {
        let body = br#"{"resources":[
            {"id":"d1","status":"RUNNING","details":{"resources":{"backend_details":{"model":{"name":"gpt-4o"}}}}},
            {"id":"d2","status":"RUNNING","details":{"resources":{"backend_details":{"model":{"name":"claude-3-5"}}}}}
        ]}"#;
        let snap = CatalogSnapshot::from_deployments_json(body).unwrap();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap.deployments_for(&ModelName::new("gpt-4o")),
                   vec![DeploymentId::new("d1")]);
    }

    #[test]
    fn skips_non_running_deployments() {
        let body = br#"{"resources":[
            {"id":"d1","status":"STOPPED","details":{"resources":{"backend_details":{"model":{"name":"gpt-4o"}}}}},
            {"id":"d2","status":"RUNNING","details":{"resources":{"backend_details":{"model":{"name":"gpt-4o"}}}}}
        ]}"#;
        let snap = CatalogSnapshot::from_deployments_json(body).unwrap();
        assert_eq!(snap.len(), 1);
    }

    #[test]
    fn skips_deployments_without_model_name() {
        let body = br#"{"resources":[
            {"id":"d1","status":"RUNNING","details":{}},
            {"id":"d2","status":"RUNNING","details":{"resources":{"backend_details":{"model":{"name":"gpt-4o"}}}}}
        ]}"#;
        let snap = CatalogSnapshot::from_deployments_json(body).unwrap();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap.entries()[0].deployment_id, DeploymentId::new("d2"));
    }

    #[test]
    fn empty_envelope_yields_empty_snapshot() {
        let snap = CatalogSnapshot::from_deployments_json(br#"{"resources":[]}"#).unwrap();
        assert!(snap.is_empty());
    }
}
```

- [ ] **Step 2: Add the `test-helpers` feature in `Cargo.toml`**

Under `[features]` (create the section if it doesn't exist):

```toml
[features]
test-helpers = []
```

This lets `from_pairs` be available to the `model_mapper` tests (which live in a different module) without exposing it in production builds.

- [ ] **Step 3: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod catalog;
```

- [ ] **Step 4: Run tests**

Run: `cargo test --features test-helpers catalog::`
Expected: 6 tests pass.

Run: `cargo test --features test-helpers model_mapper::`
Expected: 6 tests pass (Task 6's tests now compile).

Run: `cargo test --features test-helpers`
Expected: full suite green.

- [ ] **Step 5: Commit**

```bash
git add src/catalog.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat(catalog): CatalogSnapshot type + deployments JSON parser"
```

---

## Task 8: Catalog refresher (background task)

**Files:**
- Modify: `src/catalog.rs` (append `CatalogRefresher`)
- Modify: `src/main.rs` (later, in Task 17 — for now this just adds the type)

The refresher mirrors `TokenRefresher` from Tranche A: bootstrap fetch (fail-fast on first error), then a loop that refreshes on a jittered interval, swaps the `ArcSwap` snapshot on success, and keeps the stale snapshot on failure. After `REFRESH_FAILURE_ERROR_THRESHOLD` consecutive failures, log at ERROR.

- [ ] **Step 1: Write the failing test**

Append to `src/catalog.rs`:

```rust
use arc_swap::ArcSwap;
use rand::Rng;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{error, warn};

pub struct CatalogRefresher {
    pub http: reqwest::Client,
    pub deployments_url: String,
    pub tokens: Arc<ArcSwap<crate::upstream::TokenSnapshot>>,
    pub catalog: Arc<ArcSwap<CatalogSnapshot>>,
    pub interval: Duration,
    pub jitter_pct: u8,
    pub error_threshold: u32,
    pub shutdown: watch::Receiver<bool>,
    pub ai_resource_group: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogFetchError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("status {0}")]
    Status(u16),
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("no token available")]
    NoToken,
}

impl CatalogRefresher {
    /// Bootstrap: fetch once, return the snapshot. The caller decides whether
    /// to exit the process on failure.
    pub async fn bootstrap(&self) -> Result<CatalogSnapshot, CatalogFetchError> {
        self.fetch_once().await
    }

    async fn fetch_once(&self) -> Result<CatalogSnapshot, CatalogFetchError> {
        let token = self.tokens.load();
        let token_str = token.as_ref().access_token.as_str();
        if token_str.is_empty() {
            return Err(CatalogFetchError::NoToken);
        }
        let resp = self
            .http
            .get(&self.deployments_url)
            .bearer_auth(token_str)
            .header("AI-Resource-Group", &self.ai_resource_group)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(CatalogFetchError::Status(status.as_u16()));
        }
        let bytes = resp.bytes().await?;
        let snap = CatalogSnapshot::from_deployments_json(&bytes)?;
        Ok(snap)
    }

    /// Run forever (until shutdown). Logs and keeps stale on failure.
    pub async fn run(mut self) {
        let mut consecutive_failures: u32 = 0;
        loop {
            let sleep = jittered(self.interval, self.jitter_pct);
            tokio::select! {
                _ = tokio::time::sleep(sleep) => {}
                _ = self.shutdown.changed() => {
                    if *self.shutdown.borrow() { return; }
                }
            }

            match self.fetch_once().await {
                Ok(snap) => {
                    self.catalog.store(Arc::new(snap));
                    consecutive_failures = 0;
                }
                Err(e) => {
                    consecutive_failures += 1;
                    if consecutive_failures >= self.error_threshold {
                        error!(error = %e, consecutive_failures, "catalog refresh failing repeatedly");
                    } else {
                        warn!(error = %e, consecutive_failures, "catalog refresh failed; serving stale");
                    }
                }
            }
        }
    }
}

fn jittered(base: Duration, pct: u8) -> Duration {
    if pct == 0 {
        return base;
    }
    let pct = pct.min(100) as f64 / 100.0;
    let factor: f64 = 1.0 + rand::thread_rng().gen_range(-pct..=pct);
    let ms = (base.as_millis() as f64 * factor).max(1.0) as u64;
    Duration::from_millis(ms)
}

#[cfg(test)]
mod refresher_tests {
    use super::*;

    #[test]
    fn jittered_within_range() {
        for _ in 0..1000 {
            let d = jittered(Duration::from_millis(1000), 10);
            let ms = d.as_millis() as i64;
            assert!(ms >= 900 && ms <= 1100, "out of range: {}ms", ms);
        }
    }

    #[test]
    fn jittered_zero_pct_is_exact() {
        let d = jittered(Duration::from_millis(500), 0);
        assert_eq!(d.as_millis(), 500);
    }
}
```

- [ ] **Step 2: Verify dependencies**

```bash
grep -E '^(arc_swap|rand|tracing|tokio)' Cargo.toml
```

Required in `[dependencies]`: `arc_swap = "1"`, `rand = "0.8"`, `tracing = "0.1"`, `tokio = { version = "1", features = ["full"] }` (Tranche A already has tokio). Add `rand` if missing.

- [ ] **Step 3: Confirm `TokenSnapshot` shape**

```bash
grep -n "pub struct TokenSnapshot" src/upstream/
```

The refresher reads `tokens.load().access_token`. If Tranche A named the field differently (e.g. `token` or `bearer`), adjust the `fetch_once` line `let token_str = token.as_ref().access_token.as_str();` to match.

- [ ] **Step 4: Run tests**

Run: `cargo test --features test-helpers catalog::refresher_tests::`
Expected: 2 tests pass.

Run: `cargo build`
Expected: clean build.

- [ ] **Step 5: Commit**

```bash
git add src/catalog.rs Cargo.toml Cargo.lock
git commit -m "feat(catalog): CatalogRefresher with jittered interval and stale-on-failure"
```

---

## Task 9: Anthropic request body transformer

**Files:**
- Create: `src/transformers/mod.rs`
- Create: `src/transformers/anthropic_request.rs`
- Modify: `src/lib.rs`

Pure function: takes the raw client body (Anthropic Messages format) plus a configured `anthropic_version` string, returns the transformed body that goes upstream to Bedrock-on-AI-Core. Rules (per spec §3.4 / rust-design §6):
1. Drop the `model` field (the URL carries the deployment).
2. Drop the `stream` field (streaming is selected by the route, not the body).
3. Inject `anthropic_version`.
4. If `thinking.budget_tokens` is present and `max_tokens < 1024`, clamp `thinking.budget_tokens` to `max_tokens - 1` (minimum 0).

- [ ] **Step 1: Create the transformers module**

Create `src/transformers/mod.rs`:

```rust
//! Body and stream transformers for upstream-specific shapes.

pub mod anthropic_request;
```

- [ ] **Step 2: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod transformers;
```

- [ ] **Step 3: Write the failing test**

Create `src/transformers/anthropic_request.rs`:

```rust
//! Transform an Anthropic Messages request body for upstream delivery.
//!
//! Rules (see docs/specs/2026-05-31-aicore-proxy-rust-design.md §6):
//!   1. Drop `model` (URL carries the deployment).
//!   2. Drop `stream` (route decides).
//!   3. Inject `anthropic_version`.
//!   4. If `thinking.budget_tokens` is set and `max_tokens < 1024`,
//!      clamp `thinking.budget_tokens` to `max_tokens - 1` (min 0).

use bytes::Bytes;
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum TransformError {
    #[error("body is not a JSON object")]
    NotAnObject,
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
}

pub struct TransformOutput {
    pub body: Bytes,
    /// Echoed for telemetry — `Some(n)` if a thinking budget was present after clamping.
    pub thinking_budget: Option<u32>,
}

pub fn transform(body: &[u8], anthropic_version: &str) -> Result<TransformOutput, TransformError> {
    let mut value: Value = serde_json::from_slice(body)?;
    let obj: &mut Map<String, Value> = value.as_object_mut().ok_or(TransformError::NotAnObject)?;

    obj.remove("model");
    obj.remove("stream");
    obj.insert(
        "anthropic_version".to_string(),
        Value::String(anthropic_version.to_string()),
    );

    let max_tokens = obj.get("max_tokens").and_then(Value::as_u64);
    let mut thinking_budget: Option<u32> = None;
    if let Some(thinking) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
        if let Some(budget_val) = thinking.get_mut("budget_tokens") {
            if let Some(budget) = budget_val.as_u64() {
                let clamped = match max_tokens {
                    Some(m) if m < 1024 => budget.min(m.saturating_sub(1)),
                    _ => budget,
                };
                *budget_val = Value::from(clamped);
                thinking_budget = Some(clamped as u32);
            }
        }
    }

    let bytes = serde_json::to_vec(&value)?;
    Ok(TransformOutput {
        body: Bytes::from(bytes),
        thinking_budget,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(b: &Bytes) -> Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn drops_model_and_stream_injects_version() {
        let body = br#"{"model":"claude-3-5","stream":true,"messages":[]}"#;
        let out = transform(body, "bedrock-2023-05-31").unwrap();
        let v = parse(&out.body);
        assert!(v.get("model").is_none());
        assert!(v.get("stream").is_none());
        assert_eq!(v["anthropic_version"], "bedrock-2023-05-31");
        assert_eq!(v["messages"], serde_json::json!([]));
    }

    #[test]
    fn preserves_messages_system_tools() {
        let body = br#"{
            "model":"claude-3-5",
            "messages":[{"role":"user","content":"hi"}],
            "system":"be brief",
            "tools":[{"name":"calc"}],
            "tool_choice":{"type":"auto"}
        }"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["messages"][0]["content"], "hi");
        assert_eq!(v["system"], "be brief");
        assert_eq!(v["tools"][0]["name"], "calc");
        assert_eq!(v["tool_choice"]["type"], "auto");
    }

    #[test]
    fn no_thinking_field_no_clamp() {
        let body = br#"{"max_tokens":100,"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        assert!(out.thinking_budget.is_none());
        let v = parse(&out.body);
        assert!(v.get("thinking").is_none());
    }

    #[test]
    fn thinking_budget_clamped_when_max_tokens_below_1024() {
        let body = br#"{"max_tokens":500,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 499); // 500 - 1
        assert_eq!(out.thinking_budget, Some(499));
    }

    #[test]
    fn thinking_budget_unchanged_when_max_tokens_at_1024() {
        let body = br#"{"max_tokens":1024,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 2000);
        assert_eq!(out.thinking_budget, Some(2000));
    }

    #[test]
    fn thinking_budget_unchanged_when_no_max_tokens() {
        let body = br#"{"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 2000);
        assert_eq!(out.thinking_budget, Some(2000));
    }

    #[test]
    fn thinking_budget_clamped_to_zero_when_max_tokens_zero() {
        let body = br#"{"max_tokens":0,"thinking":{"budget_tokens":50},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        let v = parse(&out.body);
        assert_eq!(v["thinking"]["budget_tokens"], 0);
        assert_eq!(out.thinking_budget, Some(0));
    }

    #[test]
    fn rejects_non_object_body() {
        let err = transform(b"[1,2,3]", "v").unwrap_err();
        matches!(err, TransformError::NotAnObject);
    }

    #[test]
    fn rejects_invalid_json() {
        let err = transform(b"not json", "v").unwrap_err();
        matches!(err, TransformError::Parse(_));
    }
}
```

- [ ] **Step 4: Run tests**

Run: `cargo test transformers::anthropic_request::`
Expected: 9 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/transformers/mod.rs src/transformers/anthropic_request.rs src/lib.rs
git commit -m "feat(transformers): Anthropic request body transform with thinking clamp"
```

---

## Task 10: Anthropic SSE reframer

**Files:**
- Create: `src/transformers/anthropic_stream.rs`
- Modify: `src/transformers/mod.rs`

The Bedrock-on-AI-Core upstream sends Anthropic streaming as **single-line `data: {…}` frames** terminated by a blank line. Anthropic-native clients expect **two-line `event: <type>\ndata: {…}\n\n` frames** where `<type>` is the `type` field from inside the JSON. The reframer is a stateful chunk-boundary-tolerant transformer.

Critical invariants:
- Bytes can arrive split anywhere (mid-key, mid-value, mid-newline).
- Multiple frames may live in one chunk.
- A trailing partial frame must stay buffered until the next chunk.
- Malformed JSON in a frame must not panic — emit a synthetic error frame and continue.
- `data: [DONE]` (if upstream emits it) is dropped (Anthropic streams end with `message_stop`, not DONE).

- [ ] **Step 1: Add module declaration**

Modify `src/transformers/mod.rs`:

```rust
pub mod anthropic_request;
pub mod anthropic_stream;
```

- [ ] **Step 2: Write the failing test**

Create `src/transformers/anthropic_stream.rs`:

```rust
//! Reframe Bedrock-style `data: {...}\n\n` SSE into Anthropic-style
//! `event: <type>\ndata: {...}\n\n` SSE.
//!
//! Stateful: holds a partial-frame buffer between calls. The bytes from the
//! upstream stream are pushed in via `push`, and the caller drains complete
//! reframed frames via the returned `Bytes`.
//!
//! On malformed JSON inside a `data:` line, the reframer emits a synthetic
//! `event: error\ndata: {"type":"error","error":{"type":"upstream_parse_error","message":"..."}}\n\n`
//! frame and continues with the next frame. It does not poison the stream.

use bytes::{Bytes, BytesMut};
use serde_json::Value;

#[derive(Default)]
pub struct AnthropicReframer {
    /// Bytes that have not yet completed a frame (no `\n\n` seen).
    pending: BytesMut,
}

impl AnthropicReframer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push raw upstream bytes; return zero or more reframed bytes ready to
    /// forward to the client. Output is empty if no complete frame is available.
    pub fn push(&mut self, chunk: &[u8]) -> Bytes {
        self.pending.extend_from_slice(chunk);
        let mut out = BytesMut::new();
        loop {
            // Find frame boundary `\n\n`.
            let Some(end) = find_double_newline(&self.pending) else {
                break;
            };
            // Drain `frame` (without the `\n\n`) and the boundary.
            let frame = self.pending.split_to(end);
            // Skip the `\n\n` (2 bytes).
            let _ = self.pending.split_to(2);
            if let Some(reframed) = reframe_one(&frame) {
                out.extend_from_slice(&reframed);
            }
        }
        out.freeze()
    }

    /// Called when the upstream stream ends. If a partial frame is buffered,
    /// emit a synthetic error frame; otherwise emit nothing.
    pub fn flush(&mut self) -> Bytes {
        if self.pending.is_empty() {
            return Bytes::new();
        }
        let pending = std::mem::take(&mut self.pending);
        // Treat trailing partial frame as truncation.
        synthetic_error("upstream_truncated", &format!(
            "stream ended mid-frame; {} bytes buffered", pending.len()
        ))
    }
}

fn find_double_newline(buf: &[u8]) -> Option<usize> {
    // Returns index where `\n\n` starts. Tolerates `\r\n\r\n` by also checking that.
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some(i);
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn reframe_one(frame: &[u8]) -> Option<Bytes> {
    // A frame may contain comments (`: keepalive\n`), `event:` lines (which we
    // ignore — we re-derive event from `data` JSON), and `data:` lines.
    // Concatenate all `data:` line values.
    let mut data = String::new();
    for line in frame.split(|b| *b == b'\n') {
        let line = trim_cr(line);
        if line.is_empty() || line.starts_with(b":") {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"data:") {
            let rest = trim_leading_space(rest);
            // Drop terminal sentinel emitted by some upstreams.
            if rest == b"[DONE]" {
                return None;
            }
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(std::str::from_utf8(rest).unwrap_or(""));
        }
    }

    if data.is_empty() {
        return None;
    }

    let parsed: Result<Value, _> = serde_json::from_str(&data);
    match parsed {
        Ok(v) => {
            let event = v.get("type").and_then(Value::as_str).unwrap_or("message");
            let mut out = BytesMut::with_capacity(data.len() + event.len() + 16);
            out.extend_from_slice(b"event: ");
            out.extend_from_slice(event.as_bytes());
            out.extend_from_slice(b"\ndata: ");
            out.extend_from_slice(data.as_bytes());
            out.extend_from_slice(b"\n\n");
            Some(out.freeze())
        }
        Err(e) => Some(synthetic_error("upstream_parse_error", &e.to_string())),
    }
}

fn synthetic_error(kind: &str, msg: &str) -> Bytes {
    let body = serde_json::json!({
        "type": "error",
        "error": { "type": kind, "message": msg }
    });
    let json = serde_json::to_string(&body).unwrap();
    let mut out = BytesMut::with_capacity(json.len() + 32);
    out.extend_from_slice(b"event: error\ndata: ");
    out.extend_from_slice(json.as_bytes());
    out.extend_from_slice(b"\n\n");
    out.freeze()
}

fn trim_cr(line: &[u8]) -> &[u8] {
    if let Some((&b'\r', rest)) = line.split_last().map(|(a, b)| (a, b)) {
        rest
    } else {
        line
    }
}

fn trim_leading_space(line: &[u8]) -> &[u8] {
    if line.first() == Some(&b' ') { &line[1..] } else { line }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(b: &Bytes) -> String {
        String::from_utf8(b.to_vec()).unwrap()
    }

    #[test]
    fn single_complete_frame() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"type\":\"message_start\",\"id\":\"x\"}\n\n");
        assert_eq!(
            s(&out),
            "event: message_start\ndata: {\"type\":\"message_start\",\"id\":\"x\"}\n\n"
        );
    }

    #[test]
    fn frame_split_across_two_chunks() {
        let mut r = AnthropicReframer::new();
        let a = r.push(b"data: {\"ty");
        assert_eq!(a.len(), 0);
        let b = r.push(b"pe\":\"ping\"}\n\n");
        assert_eq!(s(&b), "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }

    #[test]
    fn frame_split_across_five_chunks() {
        let mut r = AnthropicReframer::new();
        for piece in [b"da" as &[u8], b"ta:", b" {\"type\":", b"\"ping\"", b"}\n\n"] {
            let _ = r.push(piece);
        }
        // Final push contains the boundary; gather everything.
        let mut all = BytesMut::new();
        all.extend_from_slice(&r.push(b""));
        // Now do it fresh and concatenate output as we go:
        let mut r2 = AnthropicReframer::new();
        let mut out = BytesMut::new();
        for piece in [b"da" as &[u8], b"ta:", b" {\"type\":", b"\"ping\"", b"}\n\n"] {
            out.extend_from_slice(&r2.push(piece));
        }
        assert_eq!(
            String::from_utf8(out.to_vec()).unwrap(),
            "event: ping\ndata: {\"type\":\"ping\"}\n\n"
        );
    }

    #[test]
    fn multiple_frames_in_one_chunk() {
        let mut r = AnthropicReframer::new();
        let buf = b"data: {\"type\":\"a\"}\n\ndata: {\"type\":\"b\"}\n\n";
        let out = r.push(buf);
        let s = s(&out);
        assert!(s.contains("event: a\ndata: {\"type\":\"a\"}\n\n"));
        assert!(s.contains("event: b\ndata: {\"type\":\"b\"}\n\n"));
    }

    #[test]
    fn trailing_partial_frame_buffers() {
        let mut r = AnthropicReframer::new();
        let out1 = r.push(b"data: {\"type\":\"a\"}\n\ndata: {\"ty");
        assert!(s(&out1).contains("event: a"));
        assert!(!s(&out1).contains("\"ty"));
        let out2 = r.push(b"pe\":\"b\"}\n\n");
        assert!(s(&out2).contains("event: b"));
    }

    #[test]
    fn malformed_json_emits_error_frame_and_continues() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: not json\n\ndata: {\"type\":\"ok\"}\n\n");
        let s = s(&out);
        assert!(s.contains("event: error"));
        assert!(s.contains("upstream_parse_error"));
        assert!(s.contains("event: ok"));
    }

    #[test]
    fn done_sentinel_is_dropped() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: [DONE]\n\n");
        assert_eq!(out.len(), 0);
    }

    #[test]
    fn empty_stream_yields_nothing() {
        let mut r = AnthropicReframer::new();
        assert_eq!(r.push(b"").len(), 0);
        assert_eq!(r.flush().len(), 0);
    }

    #[test]
    fn flush_on_partial_frame_emits_truncation_error() {
        let mut r = AnthropicReframer::new();
        let _ = r.push(b"data: {\"ty");
        let out = r.flush();
        let s = s(&out);
        assert!(s.contains("event: error"));
        assert!(s.contains("upstream_truncated"));
    }

    #[test]
    fn comment_lines_are_ignored() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b": keepalive\ndata: {\"type\":\"ping\"}\n\n");
        assert_eq!(s(&out), "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }

    #[test]
    fn missing_type_field_falls_back_to_message() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"foo\":1}\n\n");
        assert_eq!(s(&out), "event: message\ndata: {\"foo\":1}\n\n");
    }

    #[test]
    fn crlf_line_endings_supported() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"type\":\"x\"}\r\n\r\n");
        assert_eq!(s(&out), "event: x\ndata: {\"type\":\"x\"}\n\n");
    }

    /// Property-style: feed the same payload one byte at a time and expect
    /// the same final output as feeding it as one chunk.
    #[test]
    fn byte_by_byte_equivalence() {
        let payload: &[u8] =
            b"data: {\"type\":\"a\"}\n\ndata: {\"type\":\"b\",\"x\":42}\n\n";

        let mut whole = AnthropicReframer::new();
        let one_shot = whole.push(payload);

        let mut byte_by_byte = AnthropicReframer::new();
        let mut acc = BytesMut::new();
        for b in payload {
            acc.extend_from_slice(&byte_by_byte.push(&[*b]));
        }
        assert_eq!(s(&one_shot), String::from_utf8(acc.to_vec()).unwrap());
    }
}
```

- [ ] **Step 3: Run tests**

Run: `cargo test --features test-helpers transformers::anthropic_stream::`
Expected: 12 tests pass.

- [ ] **Step 4: Commit**

```bash
git add src/transformers/anthropic_stream.rs src/transformers/mod.rs
git commit -m "feat(transformers): Anthropic SSE reframer with chunk-boundary tolerance"
```

---

## Task 11: Pipeline scaffolding (Stage trait + RequestEnvelope + PipelineState + Pipelines)

**Files:**
- Create: `src/pipeline/mod.rs`
- Create: `src/pipeline/stage.rs`
- Modify: `src/lib.rs`

This task adds the trait surface and shared structs. Concrete stages and pipelines come in Tasks 12–15.

- [ ] **Step 1: Create the pipeline module**

Create `src/pipeline/mod.rs`:

```rust
//! Request pipeline: composed Stages run before a terminal Forward.

pub mod stage;

use crate::context::Context;
use crate::error::Error;
use async_trait::async_trait;
use axum::response::Response;
use std::sync::Arc;

pub use stage::{PipelineState, RequestEnvelope, Stage};

#[async_trait]
pub trait Pipeline: Send + Sync {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error>;
}

/// Concrete pipelines, one per route.
pub struct Pipelines {
    pub openai_chat: Arc<dyn Pipeline>,
    pub anthropic_messages: Arc<dyn Pipeline>,
    pub models: Arc<dyn Pipeline>,
}
```

- [ ] **Step 2: Create `stage.rs` with the Stage trait and shared structs**

Create `src/pipeline/stage.rs`:

```rust
//! Stage trait + shared per-request structures.

use crate::context::Context;
use crate::error::Error;
use crate::types::{ApiFlavor, DeploymentId, ModelName, RouteKind};
use async_trait::async_trait;
use axum::http::HeaderMap;
use bytes::Bytes;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct RequestEnvelope {
    pub raw_body: Bytes,
    pub headers: HeaderMap,
    pub flavor: ApiFlavor,
    pub route: RouteKind,
    pub received_at: Instant,
    pub deadline: Instant,
}

#[derive(Debug, Default)]
pub struct PipelineState {
    pub model: Option<ModelName>,
    pub mapped_model: Option<ModelName>,
    pub candidates: Vec<DeploymentId>,
    pub transformed_body: Option<Bytes>,
    pub thinking_budget: Option<u32>,
    pub stream: bool,
    pub chosen_deployment: Option<DeploymentId>,
    pub attempt: u32,
}

#[async_trait]
pub trait Stage: Send + Sync {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pipeline_state_default_has_zero_attempt() {
        let s = PipelineState::default();
        assert_eq!(s.attempt, 0);
        assert!(s.candidates.is_empty());
        assert!(s.model.is_none());
        assert!(!s.stream);
    }

    #[test]
    fn envelope_construction() {
        let now = Instant::now();
        let env = RequestEnvelope {
            raw_body: Bytes::from_static(b"{}"),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        };
        assert_eq!(env.flavor, ApiFlavor::OpenAi);
        assert!(env.deadline > env.received_at);
    }
}
```

- [ ] **Step 3: Add module declaration**

Append to `src/lib.rs`:

```rust
pub mod pipeline;
```

- [ ] **Step 4: Verify dependencies**

```bash
grep -E '^(async-trait|axum|bytes)' Cargo.toml
```

Required: `async-trait = "0.1"`, `axum = "0.7"`, `bytes = "1"`. axum and bytes are already present from Tranche A. Add `async-trait` if missing.

- [ ] **Step 5: Run tests**

Run: `cargo test pipeline::stage::`
Expected: 2 tests pass.

Run: `cargo build`
Expected: clean.

- [ ] **Step 6: Commit**

```bash
git add src/pipeline/ src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat(pipeline): Stage trait, RequestEnvelope, PipelineState, Pipelines"
```

---

## Task 12: Validate stage (`src/pipeline/stages/validate.rs`)

**Files:**
- Create: `src/pipeline/stages/mod.rs`
- Create: `src/pipeline/stages/validate.rs`
- Modify: `src/pipeline/mod.rs`

Validate parses the request body and populates `state.model` and `state.stream`. It does **not** mutate the body — `Forward` decides what bytes to send (raw or transformed). Hard limits: body must be ≤ `MAX_BODY_BYTES` (1 MiB) and must be a JSON object containing a string `model`.

- [ ] **Step 1: Add `stages` submodule wiring**

Create `src/pipeline/stages/mod.rs`:

```rust
//! Concrete pipeline stages.

pub mod validate;
```

Modify `src/pipeline/mod.rs` — add to the existing module list:

```rust
pub mod stages;
```

- [ ] **Step 2: Write the failing test**

Create `src/pipeline/stages/validate.rs`:

```rust
//! Validate stage: parse model + stream from the raw body.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::types::ModelName;
use async_trait::async_trait;
use serde_json::Value;

pub const MAX_BODY_BYTES: usize = 1 << 20; // 1 MiB

pub struct Validate;

#[async_trait]
impl Stage for Validate {
    async fn run(
        &self,
        _ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        if env.raw_body.len() > MAX_BODY_BYTES {
            return Err(Error::BadRequest(format!(
                "body exceeds {} bytes",
                MAX_BODY_BYTES
            )));
        }
        let v: Value = serde_json::from_slice(&env.raw_body)
            .map_err(|e| Error::BadRequest(format!("invalid json: {e}")))?;
        let obj = v.as_object().ok_or_else(|| {
            Error::BadRequest("body must be a JSON object".to_string())
        })?;
        let model = obj
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::BadRequest("missing 'model' field".to_string()))?;
        if model.is_empty() {
            return Err(Error::BadRequest("'model' is empty".to_string()));
        }
        state.model = Some(ModelName::new(model));
        state.stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ApiFlavor, RouteKind};
    use axum::http::HeaderMap;
    use bytes::Bytes;
    use std::time::{Duration, Instant};

    fn ctx() -> Context {
        // Test-only constructor would be added in Task 17; for now, panic.
        // These tests run via the in-module #[cfg(test)] which means we need
        // a no-network Context. Construct manually with arbitrary fields.
        unimplemented!("Context::test_default added in Task 17")
    }

    fn env(body: &'static [u8]) -> RequestEnvelope {
        let now = Instant::now();
        RequestEnvelope {
            raw_body: Bytes::from_static(body),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        }
    }

    #[tokio::test]
    async fn extracts_model_and_stream_true() {
        // Skip Context construction — Validate doesn't read from ctx.
        let env = env(br#"{"model":"gpt-4o","stream":true}"#);
        let mut state = PipelineState::default();
        // Use a sentinel context via std::mem::zeroed isn't safe; instead
        // call the inner logic by inlining. The cleanest fix is to add a
        // free function `validate_inner(env, state)` and have Stage::run
        // call it. We do that here:
        validate_inner(&env, &mut state).expect("ok");
        assert_eq!(state.model.as_ref().unwrap().as_str(), "gpt-4o");
        assert!(state.stream);
    }

    #[tokio::test]
    async fn extracts_model_default_stream_false() {
        let env = env(br#"{"model":"claude-3-5"}"#);
        let mut state = PipelineState::default();
        validate_inner(&env, &mut state).unwrap();
        assert_eq!(state.model.as_ref().unwrap().as_str(), "claude-3-5");
        assert!(!state.stream);
    }

    #[tokio::test]
    async fn rejects_missing_model() {
        let env = env(br#"{"messages":[]}"#);
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        matches!(err, Error::BadRequest(_));
    }

    #[tokio::test]
    async fn rejects_empty_model() {
        let env = env(br#"{"model":""}"#);
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        matches!(err, Error::BadRequest(_));
    }

    #[tokio::test]
    async fn rejects_invalid_json() {
        let env = env(b"not json");
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        matches!(err, Error::BadRequest(_));
    }

    #[tokio::test]
    async fn rejects_non_object_body() {
        let env = env(b"[1,2,3]");
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        matches!(err, Error::BadRequest(_));
    }

    #[tokio::test]
    async fn rejects_oversize_body() {
        // Build a 1MiB+1 byte body.
        let mut big = Vec::with_capacity(MAX_BODY_BYTES + 64);
        big.extend_from_slice(b"{\"model\":\"x\",\"pad\":\"");
        big.resize(MAX_BODY_BYTES + 1, b'.');
        big.extend_from_slice(b"\"}");
        let now = Instant::now();
        let env = RequestEnvelope {
            raw_body: Bytes::from(big),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        };
        let mut state = PipelineState::default();
        let err = validate_inner(&env, &mut state).unwrap_err();
        matches!(err, Error::BadRequest(_));
    }
}

// Free function so tests don't need a Context.
pub(crate) fn validate_inner(
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<(), Error> {
    if env.raw_body.len() > MAX_BODY_BYTES {
        return Err(Error::BadRequest(format!(
            "body exceeds {} bytes",
            MAX_BODY_BYTES
        )));
    }
    let v: Value = serde_json::from_slice(&env.raw_body)
        .map_err(|e| Error::BadRequest(format!("invalid json: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| Error::BadRequest("body must be a JSON object".to_string()))?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing 'model' field".to_string()))?;
    if model.is_empty() {
        return Err(Error::BadRequest("'model' is empty".to_string()));
    }
    state.model = Some(ModelName::new(model));
    state.stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    Ok(())
}
```

Then change the `Stage::run` body to delegate:

```rust
#[async_trait]
impl Stage for Validate {
    async fn run(
        &self,
        _ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        validate_inner(env, state)
    }
}
```

(The earlier inline copy in `Stage::run` is replaced by this delegation — keep only one body of logic.)

- [ ] **Step 3: Confirm `Error::BadRequest` exists**

```bash
grep -n "BadRequest" src/error.rs
```

Tranche A's `Error` enum should have `BadRequest(String)`. If the variant has a different name (e.g. `Validation`), substitute it consistently throughout this task.

- [ ] **Step 4: Run tests**

Run: `cargo test --features test-helpers pipeline::stages::validate::`
Expected: 7 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/pipeline/stages/ src/pipeline/mod.rs
git commit -m "feat(pipeline): Validate stage extracts model and stream flag"
```

---

## Task 13: MapAndResolve stage

**Files:**
- Create: `src/pipeline/stages/map_and_resolve.rs`
- Modify: `src/pipeline/stages/mod.rs`

Reads `state.model`, applies `mapper.legacy_upgrade`, calls `mapper.resolve` against the live catalog snapshot, and stores the result. Empty result → 404 in flavor shape.

- [ ] **Step 1: Add submodule**

Modify `src/pipeline/stages/mod.rs`:

```rust
pub mod map_and_resolve;
pub mod validate;
```

- [ ] **Step 2: Write the failing test**

Create `src/pipeline/stages/map_and_resolve.rs`:

```rust
//! MapAndResolve stage: legacy_upgrade -> resolve against catalog -> candidates.

use crate::catalog::CatalogSnapshot;
use crate::context::Context;
use crate::error::Error;
use crate::model_mapper::ModelMapper;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::types::ApiFlavor;
use async_trait::async_trait;
use std::sync::Arc;

pub struct MapAndResolve;

#[async_trait]
impl Stage for MapAndResolve {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        let model = state.model.as_ref().ok_or_else(|| {
            Error::Internal("MapAndResolve invoked before Validate".to_string())
        })?;
        let mapped = ctx.mapper.legacy_upgrade(model);
        let snap: Arc<CatalogSnapshot> = ctx.catalog.load_full();
        let candidates = ctx.mapper.resolve(&mapped, &snap);
        if candidates.is_empty() {
            return Err(model_not_found(env.flavor, &mapped.to_string()));
        }
        state.mapped_model = Some(mapped);
        state.candidates = candidates;
        Ok(())
    }
}

fn model_not_found(_flavor: ApiFlavor, model: &str) -> Error {
    // Flavor-aware shaping happens in IntoResponse for `Error`. Here we just
    // construct the variant; the flavor is read from the envelope by the
    // response layer (Tranche A pattern).
    Error::NotFound(format!("model '{model}' not deployed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DeploymentId, ModelName, RouteKind};
    use axum::http::HeaderMap;
    use bytes::Bytes;
    use std::time::{Duration, Instant};

    /// Pure helper that mirrors `Stage::run` but takes mapper+catalog directly,
    /// dodging the need to construct a full Context.
    fn run_inner(
        mapper: &ModelMapper,
        catalog: &CatalogSnapshot,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        let model = state.model.as_ref().ok_or_else(|| {
            Error::Internal("MapAndResolve invoked before Validate".to_string())
        })?;
        let mapped = mapper.legacy_upgrade(model);
        let candidates = mapper.resolve(&mapped, catalog);
        if candidates.is_empty() {
            return Err(Error::NotFound(format!("model '{}' not deployed", mapped)));
        }
        state.mapped_model = Some(mapped);
        state.candidates = candidates;
        Ok(())
    }

    fn fixture_mapper() -> ModelMapper {
        let json = r#"{
            "legacy_upgrades": {"gpt-4": "gpt-4o"},
            "fallbacks": {"gpt-4o": ["gpt-4o", "gpt-4-turbo"]}
        }"#;
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), json).unwrap();
        ModelMapper::from_file(f.path()).unwrap()
    }

    fn env() -> RequestEnvelope {
        let now = Instant::now();
        RequestEnvelope {
            raw_body: Bytes::new(),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        }
    }

    #[test]
    fn legacy_upgrade_then_resolve_picks_primary() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4o", "dep-a")]);
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4")),
            ..Default::default()
        };
        run_inner(&mapper, &cat, &env, &mut state).unwrap();
        assert_eq!(state.mapped_model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(state.candidates, vec![DeploymentId::new("dep-a")]);
    }

    #[test]
    fn falls_back_when_primary_absent() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4-turbo", "dep-b")]);
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4o")),
            ..Default::default()
        };
        run_inner(&mapper, &cat, &env, &mut state).unwrap();
        assert_eq!(state.candidates, vec![DeploymentId::new("dep-b")]);
    }

    #[test]
    fn empty_catalog_yields_not_found() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4o")),
            ..Default::default()
        };
        let err = run_inner(&mapper, &cat, &env, &mut state).unwrap_err();
        matches!(err, Error::NotFound(_));
    }

    #[test]
    fn missing_state_model_is_internal_error() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4o", "dep-a")]);
        let env = env();
        let mut state = PipelineState::default();
        let err = run_inner(&mapper, &cat, &env, &mut state).unwrap_err();
        matches!(err, Error::Internal(_));
    }
}
```

- [ ] **Step 3: Confirm `Error` variants**

```bash
grep -nE "(NotFound|Internal)" src/error.rs
```

Required variants: `NotFound(String)`, `Internal(String)`. Both should already exist from Tranche A.

- [ ] **Step 4: Run tests**

Run: `cargo test --features test-helpers pipeline::stages::map_and_resolve::`
Expected: 4 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/pipeline/stages/map_and_resolve.rs src/pipeline/stages/mod.rs
git commit -m "feat(pipeline): MapAndResolve stage with legacy upgrade and catalog lookup"
```

---

## Task 14: TransformRequest stage (Anthropic only)

**Files:**
- Create: `src/pipeline/stages/transform_request.rs`
- Modify: `src/pipeline/stages/mod.rs`

For Anthropic Messages requests, runs `transformers::anthropic_request::transform` and stores the result in `state.transformed_body` and `state.thinking_budget`. The OpenAI pipeline does not include this stage at all — there is no `if env.flavor == OpenAi { skip }` branch; it's just absent from the OpenAI pipeline's stage list.

- [ ] **Step 1: Add submodule**

Modify `src/pipeline/stages/mod.rs`:

```rust
pub mod map_and_resolve;
pub mod transform_request;
pub mod validate;
```

- [ ] **Step 2: Write the failing test**

Create `src/pipeline/stages/transform_request.rs`:

```rust
//! TransformRequest stage: Anthropic body normalization.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::transformers::anthropic_request;
use async_trait::async_trait;

pub struct TransformRequest;

#[async_trait]
impl Stage for TransformRequest {
    async fn run(
        &self,
        ctx: &Context,
        env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        let out = anthropic_request::transform(&env.raw_body, &ctx.config.anthropic_version)
            .map_err(|e| Error::BadRequest(format!("anthropic body: {e}")))?;
        state.transformed_body = Some(out.body);
        state.thinking_budget = out.thinking_budget;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transformers::anthropic_request::transform;

    #[test]
    fn applies_transform_rules() {
        let body = br#"{"model":"claude-3-5","stream":true,"messages":[]}"#;
        let out = transform(body, "bedrock-2023-05-31").unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.body).unwrap();
        assert!(v.get("model").is_none());
        assert!(v.get("stream").is_none());
        assert_eq!(v["anthropic_version"], "bedrock-2023-05-31");
    }

    #[test]
    fn captures_thinking_budget() {
        let body = br#"{"max_tokens":500,"thinking":{"budget_tokens":2000},"messages":[]}"#;
        let out = transform(body, "v").unwrap();
        assert_eq!(out.thinking_budget, Some(499));
    }
}
```

The Stage's own `run` body is exercised end-to-end in Task 18's integration tests (where a real `Context` is built); these unit tests cover only the transform call which is the value-add of the stage.

- [ ] **Step 3: Run tests**

Run: `cargo test --features test-helpers pipeline::stages::transform_request::`
Expected: 2 tests pass.

- [ ] **Step 4: Commit**

```bash
git add src/pipeline/stages/transform_request.rs src/pipeline/stages/mod.rs
git commit -m "feat(pipeline): TransformRequest stage for Anthropic body"
```

---

## Task 15: Forward stage (terminal)

**Files:**
- Create: `src/pipeline/stages/forward.rs`
- Modify: `src/pipeline/stages/mod.rs`

The terminal stage. Owns:
- Picking deployment via RR among healthy candidates (least-cooldown tie-break when none healthy).
- Building the upstream request: URL from path template, OAuth bearer + AI-Resource-Group, body = transformed_body or raw_body, client `Authorization` stripped.
- Per-attempt timeout (`REQUEST_TIMEOUT_MS`) and total deadline (`env.deadline`).
- Retry loop with exponential backoff + full jitter on retryable status `{408, 425, 429, 500, 502, 503, 504}` and timeouts.
- Health updates: `record_failure` on every failure (including non-retryable 4xx), `record_success` on 2xx.
- Streaming: pass through OpenAI as-is; reframe Anthropic via `AnthropicReframer`.
- Mid-stream errors: emit flavor-shaped error frame (no retry once first byte sent).
- Idempotency: retries OK only before first byte forwarded.

This is the largest task. Implement it in 4 sub-commits to keep diffs reviewable.

### 15a — selection helper + retryable status helper

- [ ] **Step 1: Write the failing test**

Create `src/pipeline/stages/forward.rs`:

```rust
//! Forward stage: send upstream, retry, stream, reframe.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::transformers::anthropic_stream::AnthropicReframer;
use crate::types::{ApiFlavor, DeploymentId};
use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use futures::StreamExt;
use rand::Rng;
use reqwest::StatusCode;
use std::time::{Duration, Instant};
use tracing::warn;

pub struct Forward;

pub(crate) fn is_retryable(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        408 | 425 | 429 | 500 | 502 | 503 | 504
    )
}

pub(crate) fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Pick the next deployment to try. Returns `None` only if `candidates` is empty.
pub(crate) fn pick(
    ctx: &Context,
    candidates: &[DeploymentId],
    model_for_rr: &crate::types::ModelName,
) -> Option<DeploymentId> {
    if candidates.is_empty() {
        return None;
    }
    let now = now_ms();
    let healthy: Vec<&DeploymentId> = candidates
        .iter()
        .filter(|id| ctx.health.is_healthy(id, now))
        .collect();
    if !healthy.is_empty() {
        let idx = ctx.rr.next_index(model_for_rr, healthy.len());
        return Some(healthy[idx].clone());
    }
    // None healthy: pick the one with least cooldown remaining.
    candidates
        .iter()
        .min_by_key(|id| ctx.health.cooldown_remaining(id, now))
        .cloned()
}

pub(crate) fn backoff(attempt: u32, base_ms: u64, max_ms: u64) -> Duration {
    let exp = base_ms.saturating_mul(1u64 << attempt.min(10));
    let capped = exp.min(max_ms);
    let factor: f64 = rand::thread_rng().gen_range(0.5..=1.0);
    Duration::from_millis(((capped as f64) * factor) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_status_set() {
        for code in [408, 425, 429, 500, 502, 503, 504] {
            assert!(is_retryable(StatusCode::from_u16(code).unwrap()),
                    "{} should retry", code);
        }
        for code in [200, 400, 401, 403, 404, 422] {
            assert!(!is_retryable(StatusCode::from_u16(code).unwrap()),
                    "{} should NOT retry", code);
        }
    }

    #[test]
    fn backoff_capped_and_jittered() {
        for _ in 0..200 {
            let d = backoff(0, 100, 5_000);
            let ms = d.as_millis() as u64;
            assert!(ms >= 50 && ms <= 100, "attempt 0 base 100: got {ms}");
        }
        for _ in 0..200 {
            let d = backoff(20, 100, 5_000);
            let ms = d.as_millis() as u64;
            assert!(ms >= 2_500 && ms <= 5_000, "saturated cap: got {ms}");
        }
    }
}
```

- [ ] **Step 2: Add submodule**

Modify `src/pipeline/stages/mod.rs`:

```rust
pub mod forward;
pub mod map_and_resolve;
pub mod transform_request;
pub mod validate;
```

- [ ] **Step 3: Run tests**

Run: `cargo test --features test-helpers pipeline::stages::forward::tests::`
Expected: 2 tests pass.

- [ ] **Step 4: Commit (15a)**

```bash
git add src/pipeline/stages/forward.rs src/pipeline/stages/mod.rs
git commit -m "feat(forward): retryable status set, backoff with jitter, candidate picker"
```

### 15b — request builder + non-streaming forward

- [ ] **Step 5: Append request-builder logic**

Append to `src/pipeline/stages/forward.rs`:

```rust
fn build_url(template: &str, deployment: &DeploymentId, base: &str) -> String {
    let path = template.replace("{deployment_id}", deployment.as_str());
    if path.starts_with("http") {
        path
    } else {
        format!("{}{}", base.trim_end_matches('/'), path)
    }
}

async fn send_one_attempt(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &PipelineState,
    deployment: &DeploymentId,
) -> Result<reqwest::Response, reqwest::Error> {
    let template = match env.flavor {
        ApiFlavor::OpenAi => &ctx.config.openai_path_template,
        ApiFlavor::Anthropic => &ctx.config.anthropic_path_template,
    };
    let url = build_url(template, deployment, &ctx.config.aicore_base_url);
    let body = state
        .transformed_body
        .clone()
        .unwrap_or_else(|| env.raw_body.clone());

    let token = ctx.tokens.load();
    let token_str = token.as_ref().access_token.clone();

    let mut req = ctx.upstream.post(&url)
        .bearer_auth(&token_str)
        .header("AI-Resource-Group", &ctx.config.ai_resource_group)
        .header("Content-Type", "application/json")
        .body(body);

    if state.stream {
        req = req.header("Accept", "text/event-stream");
    }

    let timeout = Duration::from_millis(ctx.config.request_timeout_ms);
    tokio::time::timeout(timeout, req.send())
        .await
        .map_err(|_| {
            // Convert tokio elapsed to reqwest::Error by sending a request to a
            // bogus URL via the same client — we don't have a clean reqwest
            // timeout error constructor. Use a sentinel instead.
            reqwest_timeout_error()
        })?
}

fn reqwest_timeout_error() -> reqwest::Error {
    // Build a reqwest error by aborting a request locally. Since reqwest::Error
    // is hard to construct directly, we synthesize one by triggering a request
    // to an invalid scheme.
    reqwest::Client::new()
        .get("data:")
        .build()
        .err()
        .expect("invalid url builds an error")
}
```

> Implementation note: the timeout-to-error conversion above is awkward because `reqwest::Error` lacks a public constructor. Replace this with a custom local error type `enum AttemptError { Reqwest(reqwest::Error), Timeout }` and propagate that internally; only convert to `Error` at the boundary. This keeps the code clean. Apply the cleaner version when implementing — the test exercises behavior, not the error variant.

Replace the awkward `send_one_attempt` with the cleaner pattern:

```rust
pub(crate) enum AttemptError {
    Reqwest(reqwest::Error),
    Timeout,
}

impl From<reqwest::Error> for AttemptError {
    fn from(e: reqwest::Error) -> Self { AttemptError::Reqwest(e) }
}

async fn send_one_attempt(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &PipelineState,
    deployment: &DeploymentId,
) -> Result<reqwest::Response, AttemptError> {
    let template = match env.flavor {
        ApiFlavor::OpenAi => &ctx.config.openai_path_template,
        ApiFlavor::Anthropic => &ctx.config.anthropic_path_template,
    };
    let url = build_url(template, deployment, &ctx.config.aicore_base_url);
    let body = state
        .transformed_body
        .clone()
        .unwrap_or_else(|| env.raw_body.clone());

    let token = ctx.tokens.load();
    let token_str = token.as_ref().access_token.clone();

    let mut req = ctx.upstream.post(&url)
        .bearer_auth(&token_str)
        .header("AI-Resource-Group", &ctx.config.ai_resource_group)
        .header("Content-Type", "application/json")
        .body(body);

    if state.stream {
        req = req.header("Accept", "text/event-stream");
    }

    let timeout = Duration::from_millis(ctx.config.request_timeout_ms);
    match tokio::time::timeout(timeout, req.send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => Err(AttemptError::Reqwest(e)),
        Err(_) => Err(AttemptError::Timeout),
    }
}
```

> Confirm `Context` has `aicore_base_url` on its `config` (or whatever Tranche A named the upstream base URL). Adjust if different.

- [ ] **Step 6: Add non-streaming forward path with retry**

Append to `src/pipeline/stages/forward.rs`:

```rust
pub(crate) async fn forward_non_streaming(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<Response, Error> {
    let mapped = state
        .mapped_model
        .clone()
        .ok_or_else(|| Error::Internal("Forward without mapped_model".into()))?;
    let cooldown = Duration::from_millis(ctx.config.health_cooldown_ms);
    let threshold = ctx.config.health_failure_threshold;

    loop {
        if Instant::now() >= env.deadline {
            return Err(Error::ServiceUnavailable("total deadline exceeded".into()));
        }
        if state.attempt >= ctx.config.retry_budget {
            return Err(Error::ServiceUnavailable("retry budget exhausted".into()));
        }

        let Some(pick) = pick(ctx, &state.candidates, &mapped) else {
            return Err(Error::ServiceUnavailable("no candidates".into()));
        };
        state.chosen_deployment = Some(pick.clone());

        match send_one_attempt(ctx, env, state, &pick).await {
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
                return builder
                    .body(Body::from(bytes))
                    .map_err(|e| Error::Internal(e.to_string()));
            }
            Ok(resp) if is_retryable(resp.status()) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, status = %resp.status(), attempt = state.attempt, "retryable upstream error");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                )).await;
            }
            Ok(resp) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                let status = resp.status();
                let body = resp.bytes().await.unwrap_or_default();
                return Err(Error::Upstream { status: status.as_u16(), body });
            }
            Err(AttemptError::Timeout) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, attempt = state.attempt, "upstream attempt timeout");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                )).await;
            }
            Err(AttemptError::Reqwest(e)) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, error = %e, "upstream request failed");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                )).await;
            }
        }
    }
}

fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization"
        | "te" | "trailers" | "transfer-encoding" | "upgrade"
    )
}
```

Confirm `Error::Upstream { status: u16, body: Bytes }` exists; if Tranche A used a different shape, align this code with it.

- [ ] **Step 7: Run cargo build**

Run: `cargo build`
Expected: clean build. Tests for the retry loop are integration-only (Task 18) since they require wiremock.

- [ ] **Step 8: Commit (15b)**

```bash
git add src/pipeline/stages/forward.rs
git commit -m "feat(forward): non-streaming retry loop with health updates"
```

### 15c — streaming forward path with reframing

- [ ] **Step 9: Append streaming forward**

Append to `src/pipeline/stages/forward.rs`:

```rust
pub(crate) async fn forward_streaming(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<Response, Error> {
    let mapped = state
        .mapped_model
        .clone()
        .ok_or_else(|| Error::Internal("Forward without mapped_model".into()))?;
    let cooldown = Duration::from_millis(ctx.config.health_cooldown_ms);
    let threshold = ctx.config.health_failure_threshold;

    // Try to get the *first byte* before committing to a deployment.
    // Once we have headers/body stream, no more retries.
    loop {
        if Instant::now() >= env.deadline {
            return Err(Error::ServiceUnavailable("total deadline exceeded".into()));
        }
        if state.attempt >= ctx.config.retry_budget {
            return Err(Error::ServiceUnavailable("retry budget exhausted".into()));
        }

        let Some(pick) = pick(ctx, &state.candidates, &mapped) else {
            return Err(Error::ServiceUnavailable("no candidates".into()));
        };
        state.chosen_deployment = Some(pick.clone());

        let attempt_result = send_one_attempt(ctx, env, state, &pick).await;
        match attempt_result {
            Ok(resp) if resp.status().is_success() => {
                ctx.health.record_success(&pick);
                let status = resp.status();
                let headers = resp.headers().clone();
                return Ok(build_streaming_response(env.flavor, status, headers, resp));
            }
            Ok(resp) if is_retryable(resp.status()) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                )).await;
            }
            Ok(resp) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                let status = resp.status();
                let body = resp.bytes().await.unwrap_or_default();
                return Err(Error::Upstream { status: status.as_u16(), body });
            }
            Err(AttemptError::Timeout) | Err(AttemptError::Reqwest(_)) => {
                ctx.health.record_failure(&pick, threshold, cooldown, now_ms());
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                )).await;
            }
        }
    }
}

fn build_streaming_response(
    flavor: ApiFlavor,
    status: StatusCode,
    headers: reqwest::header::HeaderMap,
    resp: reqwest::Response,
) -> Response {
    use futures::stream;

    let upstream = resp.bytes_stream();
    let body_stream: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>> = match flavor {
        ApiFlavor::OpenAi => upstream
            .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)))
            .boxed(),
        ApiFlavor::Anthropic => {
            let reframer = std::sync::Arc::new(tokio::sync::Mutex::new(AnthropicReframer::new()));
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
            // Append flush at end-of-stream.
            let tail = stream::once(async move {
                let mut g = reframer_for_flush.lock().await;
                Ok(g.flush())
            });
            mapped.chain(tail).boxed()
        }
    };

    let mut builder = Response::builder().status(status);
    // SSE content-type for both flavors.
    builder = builder.header("Content-Type", "text/event-stream");
    for (k, v) in headers.iter() {
        let lk = k.as_str().to_ascii_lowercase();
        if lk == "content-type" || is_hop_by_hop(&lk) {
            continue;
        }
        builder = builder.header(k, v);
    }
    builder
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}
```

- [ ] **Step 10: Implement `Stage::run`**

Append to `src/pipeline/stages/forward.rs`:

```rust
#[async_trait]
impl Stage for Forward {
    async fn run(
        &self,
        _ctx: &Context,
        _env: &RequestEnvelope,
        _state: &mut PipelineState,
    ) -> Result<(), Error> {
        // Forward never runs as a Stage — the Pipeline's handle() calls
        // forward_streaming or forward_non_streaming directly. This stub
        // exists so Forward satisfies the trait if anyone composes it.
        Err(Error::Internal(
            "Forward is terminal; call forward_(streaming|non_streaming) instead".into(),
        ))
    }
}
```

- [ ] **Step 11: Verify dependencies**

```bash
grep -E '^(futures|tokio-util)' Cargo.toml
```

Required: `futures = "0.3"`. Add if missing.

- [ ] **Step 12: Build**

Run: `cargo build`
Expected: clean. Behavior covered in Task 18 integration tests.

- [ ] **Step 13: Commit (15c)**

```bash
git add src/pipeline/stages/forward.rs Cargo.toml Cargo.lock
git commit -m "feat(forward): streaming path with Anthropic SSE reframing"
```

### 15d — concrete Pipeline impls

- [ ] **Step 14: Append concrete pipelines**

Append to `src/pipeline/mod.rs`:

```rust
use crate::pipeline::stage::{PipelineState, RequestEnvelope};
use crate::pipeline::stages::{
    forward::{forward_non_streaming, forward_streaming},
    map_and_resolve::MapAndResolve,
    transform_request::TransformRequest,
    validate::Validate,
};

pub struct OpenAiChatPipeline;

#[async_trait]
impl Pipeline for OpenAiChatPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PipelineState::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        if state.stream {
            forward_streaming(ctx, &env, &mut state).await
        } else {
            forward_non_streaming(ctx, &env, &mut state).await
        }
    }
}

pub struct AnthropicMessagesPipeline;

#[async_trait]
impl Pipeline for AnthropicMessagesPipeline {
    async fn handle(&self, ctx: &Context, env: RequestEnvelope) -> Result<Response, Error> {
        let mut state = PipelineState::default();
        Validate.run(ctx, &env, &mut state).await?;
        MapAndResolve.run(ctx, &env, &mut state).await?;
        TransformRequest.run(ctx, &env, &mut state).await?;
        if state.stream {
            forward_streaming(ctx, &env, &mut state).await
        } else {
            forward_non_streaming(ctx, &env, &mut state).await
        }
    }
}

pub struct ModelsPipeline;

#[async_trait]
impl Pipeline for ModelsPipeline {
    async fn handle(&self, ctx: &Context, _env: RequestEnvelope) -> Result<Response, Error> {
        // Reads the live catalog snapshot, returns a flat list.
        let snap = ctx.catalog.load_full();
        let entries = snap.entries();
        let body = serde_json::json!({
            "object": "list",
            "data": entries.iter().map(|e| serde_json::json!({
                "id": e.model.as_str(),
                "object": "model",
                "deployment_id": e.deployment_id.as_str(),
                "responses_framing": null,
            })).collect::<Vec<_>>(),
        });
        let bytes = serde_json::to_vec(&body).map_err(|e| Error::Internal(e.to_string()))?;
        Response::builder()
            .status(200)
            .header("Content-Type", "application/json")
            .body(Body::from(bytes))
            .map_err(|e| Error::Internal(e.to_string()))
    }
}
```

- [ ] **Step 15: Add `axum::body::Body` import to `pipeline/mod.rs`**

Append the imports needed for `ModelsPipeline`:

```rust
use axum::body::Body;
```

- [ ] **Step 16: Build**

Run: `cargo build`
Expected: clean.

- [ ] **Step 17: Commit (15d)**

```bash
git add src/pipeline/mod.rs
git commit -m "feat(pipeline): OpenAI, Anthropic, Models concrete pipelines"
```

---

## Task 16: Routing v1 + per-route flavor layer

**Files:**
- Create: `src/routing/v1.rs`
- Modify: `src/routing/mod.rs`

Mounts three handlers:
- `POST /v1/chat/completions` → `OpenAiChatPipeline`
- `POST /v1/messages` → `AnthropicMessagesPipeline`
- `GET /v1/models` → `ModelsPipeline`

Each handler reads the body once into `Bytes`, builds a `RequestEnvelope`, and calls `pipeline.handle(ctx, env).await`. The per-route layer stamps `ApiFlavor` on `req.extensions()` before `AuthLayer` runs (so `AuthLayer` can shape its 401 in the right flavor — Tranche A already reads it via `req.extensions().get::<ApiFlavor>()`).

- [ ] **Step 1: Write the failing test**

We test routing via integration tests in Task 18 (need wiremock for upstream). For this task, only a smoke test: a router builds without panic and `/v1/models` returns 200 with the expected envelope when given an empty catalog.

Create `src/routing/v1.rs`:

```rust
//! v1 inference routes.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::{Pipeline, RequestEnvelope};
use crate::types::{ApiFlavor, RouteKind};
use axum::{
    body::Body,
    extract::{Request, State},
    http::HeaderMap,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
    Router,
};
use bytes::Bytes;
use http_body_util::BodyExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn router(ctx: Context) -> Router {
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
        .with_state(ctx)
}

async fn stamp_openai(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::OpenAi);
    next.run(req).await
}

async fn stamp_anthropic(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ApiFlavor::Anthropic);
    next.run(req).await
}

async fn read_body_bytes(body: Body) -> Result<Bytes, Error> {
    body.collect()
        .await
        .map(|c| c.to_bytes())
        .map_err(|e| Error::BadRequest(format!("read body: {e}")))
}

fn envelope(
    flavor: ApiFlavor,
    route: RouteKind,
    headers: HeaderMap,
    body: Bytes,
    ctx: &Context,
) -> RequestEnvelope {
    let now = Instant::now();
    RequestEnvelope {
        raw_body: body,
        headers,
        flavor,
        route,
        received_at: now,
        deadline: now + Duration::from_millis(ctx.config.total_deadline_ms),
    }
}

async fn openai_chat(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body).await?;
    let env = envelope(ApiFlavor::OpenAi, RouteKind::OpenAiChat, parts.headers, bytes, &ctx);
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.openai_chat.clone();
    pipe.handle(&ctx, env).await
}

async fn anthropic_messages(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let bytes = read_body_bytes(body).await?;
    let env = envelope(
        ApiFlavor::Anthropic,
        RouteKind::AnthropicMessages,
        parts.headers,
        bytes,
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.anthropic_messages.clone();
    pipe.handle(&ctx, env).await
}

async fn models(State(ctx): State<Context>, req: Request) -> Result<Response, Error> {
    let (parts, _body) = req.into_parts();
    // Models is GET; body is empty.
    let env = envelope(
        ApiFlavor::OpenAi,
        RouteKind::Models,
        parts.headers,
        Bytes::new(),
        &ctx,
    );
    let pipe: Arc<dyn Pipeline> = ctx.pipelines.models.clone();
    pipe.handle(&ctx, env).await
}
```

- [ ] **Step 2: Merge into existing routing**

Modify `src/routing/mod.rs` to merge `v1::router`:

```rust
pub mod v1;

use crate::context::Context;
use axum::Router;

pub fn build(ctx: Context) -> Router {
    // Tranche A's existing router (health, /models if Tranche A had any) merges
    // with v1. AuthLayer applies to v1 only, attached here.
    let v1 = v1::router(ctx.clone()).layer(crate::auth::layer(ctx.clone()));
    let base = existing_router(ctx);
    base.merge(v1)
}

// `existing_router` is whatever Tranche A built — health endpoint at minimum.
// If Tranche A's `mod.rs::build` is named differently, alias it here.
fn existing_router(ctx: Context) -> Router {
    // ...delegate to Tranche A's existing builder...
    crate::routing::tranche_a_router(ctx)
}
```

> Adjust the call to Tranche A's router builder to match its actual name (e.g. `super::base_router` or whatever exists). The principle: v1 sits behind AuthLayer; `/health` does not.

- [ ] **Step 3: Verify dependencies**

```bash
grep -E '^http-body-util' Cargo.toml
```

Required: `http-body-util = "0.1"` for `body.collect().to_bytes()`. Add if missing.

- [ ] **Step 4: Build**

Run: `cargo build`
Expected: clean. End-to-end behavior covered in Task 18.

- [ ] **Step 5: Commit**

```bash
git add src/routing/ Cargo.toml Cargo.lock
git commit -m "feat(routing): v1 endpoints with per-route flavor layer and AuthLayer mount"
```

---

## Task 17: main.rs wire-up + Context construction

**Files:**
- Modify: `src/main.rs`
- Modify: `src/context.rs` (to expose a constructor)

Build the full `Context` at startup, spawn the `CatalogRefresher`, build `Pipelines`, hand it all to the router.

- [ ] **Step 1: Add `Context::bootstrap`**

Append to `src/context.rs`:

```rust
use crate::catalog::{CatalogRefresher, CatalogSnapshot};
use crate::health::HealthMap;
use crate::model_mapper::ModelMapper;
use crate::pipeline::{
    AnthropicMessagesPipeline, ModelsPipeline, OpenAiChatPipeline, Pipeline, Pipelines,
};
use crate::rr::RoundRobin;
use arc_swap::ArcSwap;
use std::sync::Arc;
use tokio::sync::watch;

impl Context {
    /// Build a fully wired Context. Caller is responsible for spawning the
    /// returned refreshers' `run()` tasks and for shutting them down via the
    /// `watch` sender.
    pub async fn bootstrap(
        config: Arc<crate::config::Config>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> anyhow::Result<(Self, CatalogRefresher)> {
        // 1. HTTP client (Tranche A constructor).
        let upstream = crate::upstream::client::build(&config)?;

        // 2. API key pool (Tranche A).
        let api_keys = crate::auth::ApiKeyPool::from_config(&config)?;

        // 3. OAuth tokens — bootstrap once via Tranche A's TokenRefresher.
        let tokens = Arc::new(ArcSwap::from_pointee(
            crate::upstream::token::bootstrap(&upstream, &config).await?,
        ));
        // Spawn its refresher as Tranche A already does (caller's main.rs already does this; here
        // we only build the Context fields — main.rs spawns).

        // 4. Mapper.
        let mapper = Arc::new(ModelMapper::from_file(&config.model_mapper_rules_path)?);

        // 5. Catalog: bootstrap-or-die.
        let deployments_url = format!("{}/v2/lm/deployments", config.aicore_base_url.trim_end_matches('/'));
        let catalog = Arc::new(ArcSwap::from_pointee(CatalogSnapshot::default()));
        let refresher = CatalogRefresher {
            http: upstream.clone(),
            deployments_url,
            tokens: tokens.clone(),
            catalog: catalog.clone(),
            interval: std::time::Duration::from_millis(config.catalog_refresh_interval_ms),
            jitter_pct: config.catalog_refresh_jitter_pct,
            error_threshold: config.refresh_failure_error_threshold,
            shutdown: shutdown_rx,
            ai_resource_group: config.ai_resource_group.clone(),
        };
        let initial = refresher.bootstrap().await
            .map_err(|e| anyhow::anyhow!("catalog bootstrap failed: {e}"))?;
        catalog.store(Arc::new(initial));

        // 6. Health and RR.
        let health = HealthMap::new();
        let rr = RoundRobin::new();

        // 7. Pipelines.
        let pipelines = Arc::new(Pipelines {
            openai_chat: Arc::new(OpenAiChatPipeline) as Arc<dyn Pipeline>,
            anthropic_messages: Arc::new(AnthropicMessagesPipeline) as Arc<dyn Pipeline>,
            models: Arc::new(ModelsPipeline) as Arc<dyn Pipeline>,
        });

        Ok((
            Self {
                api_keys,
                upstream,
                tokens,
                mapper,
                catalog,
                health,
                rr,
                pipelines,
                config,
            },
            refresher,
        ))
    }
}
```

> Adjust the calls into Tranche A's modules (`crate::upstream::client::build`, `crate::upstream::token::bootstrap`, `crate::auth::ApiKeyPool::from_config`) to match their actual names. The pattern is correct; the names follow Tranche A.

- [ ] **Step 2: Wire main.rs**

Modify `src/main.rs` — replace the body of `main()` (or wherever Tranche A built the router) with:

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    aicore_proxy::observability::init_tracing();
    dotenvy::dotenv().ok();

    let config = Arc::new(aicore_proxy::config::Config::from_env()?);
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    let (ctx, catalog_refresher) =
        aicore_proxy::context::Context::bootstrap(config.clone(), shutdown_rx.clone()).await?;

    // Spawn TokenRefresher (Tranche A already does this; preserve its call here).
    let token_refresher = aicore_proxy::upstream::token::spawn_refresher(
        ctx.upstream.clone(),
        ctx.tokens.clone(),
        config.clone(),
        shutdown_rx.clone(),
    );

    // Spawn CatalogRefresher.
    let catalog_handle = tokio::spawn(catalog_refresher.run());

    let app = aicore_proxy::routing::build(ctx);

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port)).await?;
    tracing::info!(port = config.port, "listening");

    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::signal::ctrl_c().await.ok();
            tracing::info!("shutdown signal received");
            let _ = shutdown_tx.send(true);
        });

    server.await?;
    let _ = token_refresher.await;
    let _ = catalog_handle.await;
    Ok(())
}
```

> Match Tranche A's `Config` field for the listening port (`port`, `listen_port`, etc.) and Tranche A's actual `spawn_refresher` signature.

- [ ] **Step 3: Build**

Run: `cargo build`
Expected: clean.

Run: `cargo test --features test-helpers`
Expected: full unit suite still green (integration tests come in Task 18).

- [ ] **Step 4: Commit**

```bash
git add src/context.rs src/main.rs
git commit -m "feat(main): bootstrap Context, spawn CatalogRefresher, wire pipelines"
```

---

## Task 18: Integration tests (`tests/`)

**Files:**
- Create: `tests/common/mod.rs`
- Create: `tests/common/fixtures.rs`
- Create: `tests/common/sse.rs`
- Create: `tests/openai_chat.rs`
- Create: `tests/anthropic_messages.rs`
- Create: `tests/models_endpoint.rs`
- Create: `tests/pipeline_errors.rs`
- Create: `tests/e2e_smoke.rs`

Implements the 10-case error matrix from spec §4.2 plus per-flavor happy paths and the e2e smoke test.

- [ ] **Step 1: Add wiremock + helpers to dev-dependencies**

Append to `Cargo.toml`:

```toml
[dev-dependencies]
wiremock = "0.6"
reqwest = { version = "0.12", features = ["json", "stream"] }
tokio = { version = "1", features = ["full", "test-util"] }
serde_json = "1"
futures = "0.3"
tempfile = "3"
```

(Some of these are already present from earlier tasks — don't duplicate; just confirm versions match.)

- [ ] **Step 2: Test fixture helpers**

Create `tests/common/mod.rs`:

```rust
//! Shared integration-test scaffolding.

pub mod fixtures;
pub mod sse;

use aicore_proxy::config::Config;
use aicore_proxy::context::Context;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;
use wiremock::MockServer;

pub struct TestApp {
    pub addr: SocketAddr,
    pub mock: MockServer,
    pub _shutdown: watch::Sender<bool>,
}

pub async fn spawn_app(rules_json: &str) -> TestApp {
    let mock = MockServer::start().await;
    fixtures::seed_oauth(&mock).await;
    fixtures::seed_default_catalog(&mock).await;

    let rules_file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(rules_file.path(), rules_json).unwrap();

    // Build Config with mock URLs.
    std::env::set_var("AICORE_AUTH_URL", format!("{}/oauth/token", mock.uri()));
    std::env::set_var("AICORE_BASE_URL", mock.uri());
    std::env::set_var("AICORE_CLIENT_ID", "test-id");
    std::env::set_var("AICORE_CLIENT_SECRET", "test-secret");
    std::env::set_var("AICORE_AI_RESOURCE_GROUP", "default");
    std::env::set_var(
        "AICORE_OPENAI_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/chat/completions",
    );
    std::env::set_var(
        "AICORE_ANTHROPIC_PATH_TEMPLATE",
        "/v2/inference/deployments/{deployment_id}/invoke",
    );
    std::env::set_var("PROXY_API_KEYS", "test-key");
    std::env::set_var("MODEL_MAPPER_RULES_PATH", rules_file.path().to_str().unwrap());
    std::env::set_var("PORT", "0"); // ephemeral

    let config = Arc::new(Config::from_env().unwrap());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let (ctx, refresher) = Context::bootstrap(config.clone(), shutdown_rx.clone())
        .await
        .expect("bootstrap");

    tokio::spawn(refresher.run());

    let app = aicore_proxy::routing::build(ctx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    // keep the rules file alive for the test duration
    Box::leak(Box::new(rules_file));

    TestApp { addr, mock, _shutdown: shutdown_tx }
}

pub fn proxy_url(app: &TestApp, path: &str) -> String {
    format!("http://{}{}", app.addr, path)
}
```

- [ ] **Step 3: Wiremock fixtures**

Create `tests/common/fixtures.rs`:

```rust
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub async fn seed_oauth(mock: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "test-token",
            "expires_in": 3600,
            "token_type": "Bearer"
        })))
        .mount(mock)
        .await;
}

pub async fn seed_default_catalog(mock: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/lm/deployments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "resources": [
                {
                    "id": "dep-openai-1",
                    "status": "RUNNING",
                    "details": {"resources": {"backend_details": {"model": {"name": "gpt-4o"}}}}
                },
                {
                    "id": "dep-openai-2",
                    "status": "RUNNING",
                    "details": {"resources": {"backend_details": {"model": {"name": "gpt-4o"}}}}
                },
                {
                    "id": "dep-anthropic-1",
                    "status": "RUNNING",
                    "details": {"resources": {"backend_details": {"model": {"name": "claude-3-5"}}}}
                }
            ]
        })))
        .mount(mock)
        .await;
}

pub fn rules_json() -> &'static str {
    r#"{
        "legacy_upgrades": {"gpt-4": "gpt-4o"},
        "fallbacks": {"gpt-4o": ["gpt-4o"], "claude-3-5": ["claude-3-5"]}
    }"#
}
```

- [ ] **Step 4: SSE assertion helpers**

Create `tests/common/sse.rs`:

```rust
use bytes::Bytes;
use futures::StreamExt;

pub async fn collect_sse(mut stream: impl futures::Stream<Item = Result<Bytes, reqwest::Error>> + Unpin) -> String {
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        buf.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    buf
}

pub fn count_event_frames(s: &str, event: &str) -> usize {
    let needle = format!("event: {event}\n");
    s.matches(&needle).count()
}
```

- [ ] **Step 5: OpenAI happy paths**

Create `tests/openai_chat.rs`:

```rust
mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn openai_non_streaming_passes_through() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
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
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "hi");
}

#[tokio::test]
async fn openai_streaming_forwards_chunks() {
    let app = spawn_app(fixtures::rules_json()).await;

    let upstream_sse = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream_sse),
        )
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains(r#""content":"a""#));
    assert!(body.contains("[DONE]"));
}
```

- [ ] **Step 6: Anthropic happy paths**

Create `tests/anthropic_messages.rs`:

```rust
mod common;
use common::{fixtures, proxy_url, sse::count_event_frames, spawn_app};
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn anthropic_non_streaming_strips_model_and_stream() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .and(body_partial_json(json!({"anthropic_version": "bedrock-2023-05-31"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_01", "type": "message", "content": [{"type":"text","text":"hi"}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": false,
            "max_tokens": 100,
            "messages": [{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn anthropic_streaming_reframes_sse() {
    let app = spawn_app(fixtures::rules_json()).await;

    let upstream =
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"x\"}}\n\n\
         data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hi\"}}\n\n\
         data: {\"type\":\"message_stop\"}\n\n";

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream),
        )
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({
            "model": "claude-3-5",
            "stream": true,
            "max_tokens": 100,
            "messages": []
        }))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    assert_eq!(count_event_frames(&body, "message_start"), 1);
    assert_eq!(count_event_frames(&body, "content_block_delta"), 1);
    assert_eq!(count_event_frames(&body, "message_stop"), 1);
}
```

- [ ] **Step 7: Models endpoint**

Create `tests/models_endpoint.rs`:

```rust
mod common;
use common::{fixtures, proxy_url, spawn_app};

#[tokio::test]
async fn models_lists_catalog_entries() {
    let app = spawn_app(fixtures::rules_json()).await;
    let client = reqwest::Client::new();
    let resp = client
        .get(proxy_url(&app, "/v1/models"))
        .header("Authorization", "Bearer test-key")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"gpt-4o"));
    assert!(ids.contains(&"claude-3-5"));

    // responses_framing schema slot present (value null per spec).
    assert!(body["data"][0].get("responses_framing").is_some());
}
```

- [ ] **Step 8: Error matrix (the 10 cases)**

Create `tests/pipeline_errors.rs`:

```rust
mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn case_1_unknown_model_returns_404() {
    let app = spawn_app(fixtures::rules_json()).await;
    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "ghost-model", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn case_3_500_retried_until_budget_then_surfaced() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-2/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);
}

#[tokio::test]
async fn case_4_429_then_success_on_retry() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-2/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn case_5_400_no_retry_passthrough() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(r#"{"error":"bad"}"#))
        .expect(1) // exactly one attempt
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn case_6_mid_stream_disconnect_no_retry() {
    let app = spawn_app(fixtures::rules_json()).await;

    // Upstream returns headers + first byte then closes.
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: {\"partial\":true}\n\n"),
        )
        .expect(1) // proxy must not retry once first byte is forwarded
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let _ = resp.text().await.unwrap();
}
```

> Cases 2 (all unhealthy → 503), 7 (per-attempt timeout retried, total deadline not), 8 (token expired mid-flight), 9 (catalog bootstrap fail), 10 (refresh fail → stale) require additional fixture machinery: time control via `tokio::time::pause`, a separate `spawn_app` variant that injects a failing OAuth or catalog mock at bootstrap, and a stale-served assertion. Implement them by extending `common/mod.rs` with `spawn_app_with(opts: SpawnOpts)` where `SpawnOpts` toggles each scenario. Each test follows the same `Mock::given(...).expect(N)` pattern. Add them as `case_2_all_unhealthy`, `case_7_per_attempt_timeout`, `case_8_token_expired`, `case_9_catalog_bootstrap_fail`, `case_10_catalog_stale_on_failure` in this file, mirroring the structure of cases 3 and 5.

- [ ] **Step 9: E2E smoke**

Create `tests/e2e_smoke.rs`:

```rust
mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn full_stack_smoke() {
    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-openai-1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&app.mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/inference/deployments/dep-anthropic-1/invoke"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"msg","type":"message","content":[{"type":"text","text":"ok"}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();

    // OpenAI
    let r1 = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model":"gpt-4o","messages":[]}))
        .send().await.unwrap();
    assert_eq!(r1.status(), 200);

    // Anthropic
    let r2 = client
        .post(proxy_url(&app, "/v1/messages"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model":"claude-3-5","max_tokens":50,"messages":[]}))
        .send().await.unwrap();
    assert_eq!(r2.status(), 200);

    // Models
    let r3 = client
        .get(proxy_url(&app, "/v1/models"))
        .header("Authorization", "Bearer test-key")
        .send().await.unwrap();
    assert_eq!(r3.status(), 200);
}
```

- [ ] **Step 10: Run all tests**

Run: `cargo test --features test-helpers`
Expected: full unit + integration suite green.

Run: `cargo clippy -- -D warnings`
Expected: clean.

Run: `cargo fmt --check`
Expected: clean.

- [ ] **Step 11: Commit**

```bash
git add tests/ Cargo.toml Cargo.lock
git commit -m "test(integration): wiremock-backed pipeline + 10-case error matrix + e2e smoke"
```

---

## Wrap-up checklist

After all 18 tasks:

- [ ] `cargo test --features test-helpers` green
- [ ] `cargo clippy -- -D warnings` green
- [ ] `cargo fmt --check` green
- [ ] CI green on all of the above
- [ ] Run final code review per `superpowers:requesting-code-review`
- [ ] Manual smoke against real SAP AI Core tenant (separate from CI)
