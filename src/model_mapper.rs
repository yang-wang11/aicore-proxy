//! Maps client-supplied model names to ordered candidate deployments.
//!
//! Two static rule sets:
//!   - legacy_upgrades: client_name -> canonical_name (one-shot rename)
//!   - fallbacks:       canonical_name -> [canonical_name, alt_1, alt_2, ...]
//!
//! `resolve()` intersects the fallback chain with the live catalog snapshot
//! and returns deployments in priority order.

use crate::types::ModelName;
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
    #[allow(dead_code)]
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
