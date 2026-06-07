use crate::error::Error;
use arc_swap::ArcSwap;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{debug, info, warn};

#[derive(Clone)]
pub struct TokenSnapshot {
    pub access_token: String,
    pub expires_at: Instant,
}

impl std::fmt::Debug for TokenSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSnapshot")
            .field("access_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
}

impl std::fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenResponse")
            .field("access_token", &"<redacted>")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

#[derive(Clone)]
pub struct TokenRefresher {
    http: reqwest::Client,
    auth_url: url::Url,
    client_id: String,
    client_secret: String,
    safety_buffer: Duration,
}

impl std::fmt::Debug for TokenRefresher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Defense-in-depth: if a future contributor wraps `TokenRefresher` in
        // a `#[derive(Debug)]` struct (e.g. `Context`), the client secret
        // must not leak via that transitive Debug.
        f.debug_struct("TokenRefresher")
            .field("auth_url", &self.auth_url.as_str())
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("safety_buffer", &self.safety_buffer)
            .finish()
    }
}

impl TokenRefresher {
    pub fn new(
        http: reqwest::Client,
        auth_url: url::Url,
        client_id: String,
        client_secret: String,
        safety_buffer: Duration,
    ) -> Self {
        Self {
            http,
            auth_url,
            client_id,
            client_secret,
            safety_buffer,
        }
    }

    /// Fetch a token. Used both for initial bootstrap and for periodic refresh.
    pub async fn fetch(&self) -> Result<TokenSnapshot, Error> {
        let resp = self
            .http
            .post(self.auth_url.clone())
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ])
            .send()
            .await
            .map_err(|e| Error::Internal(format!("token fetch transport: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            warn!(%status, body_len = body.len(), "token fetch failed");
            debug!(%status, body = %body, "token fetch error body (debug only)");
            return Err(Error::Internal(format!("token fetch returned {status}")));
        }
        let parsed: TokenResponse = resp
            .json()
            .await
            .map_err(|e| Error::Internal(format!("token fetch decode: {e}")))?;
        Ok(TokenSnapshot {
            access_token: parsed.access_token,
            expires_at: Instant::now() + Duration::from_secs(parsed.expires_in),
        })
    }

    /// One-shot fetch used at startup. The binary should fail fast if this fails.
    pub async fn bootstrap(&self) -> Result<TokenSnapshot, Error> {
        self.fetch().await
    }

    /// Run the background refresh loop. Must be spawned via `tokio::spawn`.
    /// Sleeps until `(expires_at - safety_buffer) - now`, then refreshes.
    pub async fn run(
        self,
        store: Arc<ArcSwap<TokenSnapshot>>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        loop {
            let current = store.load_full();
            let sleep_for = current
                .expires_at
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO)
                .saturating_sub(self.safety_buffer);

            tokio::select! {
                _ = tokio::time::sleep(sleep_for) => {}
                changed = shutdown.changed() => {
                    if changed.is_ok() && *shutdown.borrow() {
                        info!("token refresher: shutdown signal");
                        return;
                    }
                }
            }

            match self.fetch().await {
                Ok(snap) => {
                    info!(expires_in_s = ?snap.expires_at.duration_since(Instant::now()), "token refreshed");
                    store.store(Arc::new(snap));
                }
                Err(e) => {
                    warn!(error = %e, "token refresh failed, will retry on next interval");
                    // Don't spin-loop on persistent failure: cap retry interval.
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_token_snapshot() {
        let snap = TokenSnapshot {
            access_token: "ACCESS_TOKEN_LEAK".into(),
            expires_at: Instant::now(),
        };
        let dbg = format!("{snap:?}");
        assert!(!dbg.contains("ACCESS_TOKEN_LEAK"), "leaked: {dbg}");
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn debug_redacts_token_refresher() {
        let r = TokenRefresher::new(
            reqwest::Client::new(),
            url::Url::parse("https://auth.example/oauth/token").unwrap(),
            "id-public".into(),
            "CLIENT_SECRET_LEAK".into(),
            Duration::from_secs(60),
        );
        let dbg = format!("{r:?}");
        assert!(!dbg.contains("CLIENT_SECRET_LEAK"), "leaked: {dbg}");
        assert!(dbg.contains("<redacted>"));
        assert!(dbg.contains("id-public"));
    }
}
