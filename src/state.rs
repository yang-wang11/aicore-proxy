use crate::config::ApiKeyPool;
use crate::upstream::TokenSnapshot;
use arc_swap::ArcSwap;
use std::sync::Arc;

/// `AppState` is cloned per-request by axum. Each field is cheap to clone:
/// `Arc` increments a refcount; `reqwest::Client` is `Arc<…>` internally.
/// Tranches B+ will add `mapper`, `catalog`, `health`, `rr`, `pipelines`.
#[derive(Clone)]
pub struct AppState {
    pub api_keys: ApiKeyPool,
    pub upstream: reqwest::Client,
    pub tokens: Arc<ArcSwap<TokenSnapshot>>,
}
