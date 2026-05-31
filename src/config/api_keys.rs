use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct ApiKeyEntry {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ApiKeyPool {
    keys: Vec<ApiKeyEntry>,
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
