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

impl Context {
    /// Build a fully wired Context for production use.
    ///
    /// Performs:
    ///   1. HTTP client construction
    ///   2. OAuth token bootstrap (one-shot fetch — caller spawns the refresher)
    ///   3. Model mapper load from rules file
    ///   4. CatalogRefresher construction + bootstrap-or-die
    ///   5. Health/RR/Pipelines initialization
    ///
    /// Returns the Context and the (yet-to-be-spawned) `CatalogRefresher` and
    /// `TokenRefresher` so the caller controls task lifecycles.
    pub async fn bootstrap(
        config: Arc<crate::config::Config>,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> anyhow::Result<(
        Self,
        crate::upstream::TokenRefresher,
        crate::catalog::CatalogRefresher,
    )> {
        use crate::catalog::{CatalogRefresher, CatalogSnapshot};
        use crate::health::HealthMap;
        use crate::model_mapper::ModelMapper;
        use crate::pipeline::Pipelines;
        use crate::rr::RoundRobin;
        use crate::upstream::{build_http_client, TokenRefresher};
        use anyhow::Context as _;
        use std::time::Duration;

        let http = build_http_client(Duration::from_secs(5), config.request_timeout(), 64)
            .context("http client build")?;

        let token_refresher = TokenRefresher::new(
            http.clone(),
            config.aicore.auth_url.clone(),
            config.aicore.client_id.clone(),
            config.aicore.client_secret.clone(),
            Duration::from_millis(config.token_safety_buffer_ms),
        );

        let initial_token = token_refresher
            .bootstrap()
            .await
            .context("OAuth bootstrap failed")?;
        let tokens = Arc::new(ArcSwap::from_pointee(initial_token));

        let mapper = Arc::new(if config.model_mapper_rules_path.is_empty() {
            // Identity mode: no rules file. Client `model` is treated as a
            // deployment id and resolved directly against the catalog.
            tracing::info!("MODEL_MAPPER_RULES_PATH unset — running mapper in identity mode");
            ModelMapper::empty()
        } else {
            ModelMapper::from_file(&config.model_mapper_rules_path)
                .context("model mapper load failed")?
        });

        let catalog: Arc<ArcSwap<CatalogSnapshot>> =
            Arc::new(ArcSwap::new(CatalogSnapshot::empty()));

        let catalog_refresher = CatalogRefresher {
            http: http.clone(),
            deployments_url: format!(
                "{}/v2/lm/deployments",
                config.aicore.base_url.as_str().trim_end_matches('/')
            ),
            tokens: tokens.clone(),
            catalog: catalog.clone(),
            interval: Duration::from_millis(config.catalog_refresh_interval_ms),
            jitter_pct: config.catalog_refresh_jitter_pct,
            error_threshold: config.refresh_failure_error_threshold,
            shutdown: shutdown_rx.clone(),
            ai_resource_group: config.ai_resource_group.clone(),
        };

        let initial_catalog = catalog_refresher
            .bootstrap()
            .await
            .map_err(|e| anyhow::anyhow!("catalog bootstrap failed: {e}"))?;
        catalog.store(Arc::new(initial_catalog));

        let ctx = Context {
            api_keys: config.api_keys.clone(),
            upstream: http,
            tokens,
            mapper,
            catalog,
            health: HealthMap::new(),
            rr: RoundRobin::new(),
            pipelines: Pipelines::production(),
            config,
        };

        Ok((ctx, token_refresher, catalog_refresher))
    }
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

        let upstream = build_http_client(Duration::from_secs(5), Duration::from_secs(5), 8)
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
