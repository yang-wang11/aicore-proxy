use serde::Deserialize;

#[derive(Clone, Deserialize)]
pub struct ApiKeyEntry {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
}

impl std::fmt::Debug for ApiKeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyEntry")
            .field("key", &"<redacted>")
            .field("label", &self.label)
            .finish()
    }
}

#[derive(Clone, Default)]
pub struct ApiKeyPool {
    keys: Vec<ApiKeyEntry>,
}

impl std::fmt::Debug for ApiKeyPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyPool")
            .field("len", &self.keys.len())
            .finish()
    }
}

impl ApiKeyPool {
    pub fn parse(raw: &str) -> Result<Self, serde_json::Error> {
        let keys: Vec<ApiKeyEntry> = serde_json::from_str(raw)?;
        Ok(Self { keys })
    }

    pub fn empty() -> Self {
        Self { keys: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn contains(&self, candidate: &str) -> bool {
        // Constant-time compare lives in `auth::timing_safe`; this method is
        // for tests / non-auth lookups only. Auth path uses `iter_keys`.
        self.keys.iter().any(|e| e.key == candidate)
    }

    pub fn iter_keys(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|e| e.key.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_api_key_entry() {
        let entry = ApiKeyEntry {
            key: "sk-LEAK-abc123".into(),
            label: Some("local-dev".into()),
        };
        let dbg = format!("{entry:?}");
        assert!(
            !dbg.contains("sk-LEAK"),
            "ApiKeyEntry debug leaked key: {dbg}"
        );
        assert!(dbg.contains("<redacted>"));
        assert!(dbg.contains("local-dev"), "label should still appear");
    }

    #[test]
    fn debug_redacts_api_key_pool() {
        let pool = ApiKeyPool::parse(r#"[{"key":"sk-LEAK-1"},{"key":"sk-LEAK-2"}]"#).unwrap();
        let dbg = format!("{pool:?}");
        assert!(!dbg.contains("sk-LEAK"), "pool debug leaked key: {dbg}");
        assert!(dbg.contains("len: 2"));
    }
}
