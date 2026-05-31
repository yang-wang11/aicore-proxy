use crate::config::ApiKeyPool;
use crate::upstream::TokenSnapshot;
use arc_swap::ArcSwap;
use std::sync::Arc;

/// `Context` is cloned per-request by axum. Each field is cheap to clone:
/// `Arc` increments a refcount; `reqwest::Client` is `Arc<…>` internally.
#[derive(Clone)]
pub struct Context {
    pub api_keys: ApiKeyPool,
    pub upstream: reqwest::Client,
    pub tokens: Arc<ArcSwap<TokenSnapshot>>,
    pub mapper: Arc<crate::model_mapper::ModelMapper>,
    pub catalog: Arc<ArcSwap<crate::catalog::CatalogSnapshot>>,
    pub health: Arc<crate::health::HealthMap>,
    pub rr: Arc<crate::rr::RoundRobin>,
    pub pipelines: Arc<crate::pipeline::Pipelines>,
    pub config: Arc<crate::config::Config>,
}

#[cfg(feature = "test-helpers")]
impl Context {
    /// Build a minimal Context for tests. All upstream-dependent fields are
    /// stubbed (no network); RR/health are empty; catalog is empty; mapper is empty.
    pub fn test_default() -> Self {
        use crate::catalog::CatalogSnapshot;
        use crate::config::Config;
        use crate::health::HealthMap;
        use crate::model_mapper::ModelMapper;
        use crate::rr::RoundRobin;
        use crate::upstream::build_http_client;
        use std::time::{Duration, Instant};

        let upstream = build_http_client(
            Duration::from_secs(5),
            Duration::from_secs(5),
            8,
        )
        .expect("test http client");

        let tokens = Arc::new(ArcSwap::from_pointee(TokenSnapshot {
            access_token: "tok".into(),
            expires_at: Instant::now() + Duration::from_secs(3600),
        }));

        Self {
            api_keys: ApiKeyPool::empty(),
            upstream,
            tokens,
            mapper: Arc::new(ModelMapper::empty()),
            catalog: Arc::new(ArcSwap::new(CatalogSnapshot::empty())),
            health: HealthMap::new(),
            rr: RoundRobin::new(),
            pipelines: crate::pipeline::Pipelines::placeholder(),
            config: Arc::new(Config::test_default()),
        }
    }
}
