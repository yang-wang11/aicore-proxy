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
    /// Returns a mapper with empty rule sets. Useful in tests and stubs.
    pub fn empty() -> Self {
        Self {
            legacy_upgrades: HashMap::new(),
            fallbacks: HashMap::new(),
        }
    }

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
                .map(|(k, v)| {
                    (
                        ModelName::new(k),
                        v.into_iter().map(ModelName::new).collect(),
                    )
                })
                .collect(),
        })
    }

    /// One-shot rename. Unknown models pass through unchanged.
    pub fn legacy_upgrade(&self, m: &ModelName) -> ModelName {
        self.legacy_upgrades
            .get(m)
            .cloned()
            .unwrap_or_else(|| m.clone())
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
        assert_eq!(
            m.legacy_upgrade(&ModelName::new("gpt-4")),
            ModelName::new("gpt-4o")
        );
    }

    #[test]
    fn legacy_upgrade_passes_through_unknown() {
        let f = fixture(r#"{"legacy_upgrades":{},"fallbacks":{}}"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        assert_eq!(
            m.legacy_upgrade(&ModelName::new("unknown")),
            ModelName::new("unknown")
        );
    }

    #[test]
    fn resolve_returns_primary_first_then_fallbacks() {
        let f = fixture(
            r#"{
            "legacy_upgrades":{},
            "fallbacks":{"gpt-4o":["gpt-4o","gpt-4-turbo"]}
        }"#,
        );
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4o", "dep-a"), ("gpt-4-turbo", "dep-b")]);
        let got = m.resolve(&ModelName::new("gpt-4o"), &cat);
        assert_eq!(
            got,
            vec![DeploymentId::new("dep-a"), DeploymentId::new("dep-b")]
        );
    }

    #[test]
    fn resolve_skips_models_absent_from_catalog() {
        let f = fixture(
            r#"{
            "legacy_upgrades":{},
            "fallbacks":{"gpt-4o":["gpt-4o","gpt-4-turbo"]}
        }"#,
        );
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4-turbo", "dep-b")]);
        let got = m.resolve(&ModelName::new("gpt-4o"), &cat);
        assert_eq!(got, vec![DeploymentId::new("dep-b")]);
    }

    #[test]
    fn resolve_returns_empty_when_no_match() {
        let f = fixture(r#"{"legacy_upgrades":{},"fallbacks":{}}"#);
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let got = m.resolve(&ModelName::new("ghost"), &cat);
        assert!(got.is_empty());
    }

    #[test]
    fn resolve_dedupes_repeats() {
        // catalog has the same deployment listed under two model names (rare,
        // but we still de-dup): primary -> [a]; fallback -> [a]
        let f = fixture(
            r#"{
            "legacy_upgrades":{},
            "fallbacks":{"alpha":["alpha","beta"]}
        }"#,
        );
        let m = ModelMapper::from_file(f.path()).unwrap();
        let cat = CatalogSnapshot::from_pairs(vec![("alpha", "shared"), ("beta", "shared")]);
        let got = m.resolve(&ModelName::new("alpha"), &cat);
        assert_eq!(got, vec![DeploymentId::new("shared")]);
    }
}
