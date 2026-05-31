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
