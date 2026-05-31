//! Deployment catalog snapshot — immutable, hot-swapped via ArcSwap.

use crate::types::{DeploymentId, ModelName};
use arc_swap::ArcSwap;
use rand::Rng;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{error, warn};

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
            entries.push(CatalogEntry {
                deployment_id: dep,
                model,
            });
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
            entries.push(CatalogEntry {
                deployment_id: dep,
                model,
            });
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
        assert_eq!(
            gpt,
            vec![DeploymentId::new("dep-a"), DeploymentId::new("dep-b")]
        );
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
        assert_eq!(
            snap.deployments_for(&ModelName::new("gpt-4o")),
            vec![DeploymentId::new("d1")]
        );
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

// ---------- refresher ----------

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
            assert!((900..=1100).contains(&ms), "out of range: {}ms", ms);
        }
    }

    #[test]
    fn jittered_zero_pct_is_exact() {
        let d = jittered(Duration::from_millis(500), 0);
        assert_eq!(d.as_millis(), 500);
    }
}
