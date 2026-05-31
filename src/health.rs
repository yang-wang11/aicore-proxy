//! Per-deployment health tracking with cooldown.

use crate::types::DeploymentId;
use dashmap::DashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct HealthState {
    cooldown_until_ms: AtomicU64, // unix epoch millis; 0 == not cooling down
    failure_count: AtomicU32,
}

impl Default for HealthState {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthState {
    pub fn new() -> Self {
        Self {
            cooldown_until_ms: AtomicU64::new(0),
            failure_count: AtomicU32::new(0),
        }
    }

    pub fn is_healthy(&self, now_ms: u64) -> bool {
        self.cooldown_until_ms.load(Ordering::Relaxed) <= now_ms
    }

    pub fn cooldown_remaining(&self, now_ms: u64) -> u64 {
        let until = self.cooldown_until_ms.load(Ordering::Relaxed);
        until.saturating_sub(now_ms)
    }

    pub fn record_success(&self) {
        self.failure_count.store(0, Ordering::Relaxed);
        self.cooldown_until_ms.store(0, Ordering::Relaxed);
    }

    /// Records a failure. Returns `true` if the failure count is at or above
    /// `threshold`, meaning the cooldown is engaged or has been re-extended
    /// to `now_ms + cooldown_ms`. Returns `false` while still below threshold.
    pub fn record_failure(&self, threshold: u32, cooldown_ms: u64, now_ms: u64) -> bool {
        let n = self.failure_count.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= threshold {
            self.cooldown_until_ms
                .store(now_ms + cooldown_ms, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
pub struct HealthMap {
    inner: DashMap<DeploymentId, HealthState>,
}

impl HealthMap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: DashMap::new(),
        })
    }

    pub fn is_healthy(&self, id: &DeploymentId, now_ms: u64) -> bool {
        match self.inner.get(id) {
            Some(h) => h.is_healthy(now_ms),
            None => true,
        }
    }

    pub fn cooldown_remaining(&self, id: &DeploymentId, now_ms: u64) -> u64 {
        match self.inner.get(id) {
            Some(h) => h.cooldown_remaining(now_ms),
            None => 0,
        }
    }

    pub fn record_success(&self, id: &DeploymentId) {
        self.inner.entry(id.clone()).or_default().record_success();
    }

    pub fn record_failure(
        &self,
        id: &DeploymentId,
        threshold: u32,
        cooldown: Duration,
        now_ms: u64,
    ) -> bool {
        self.inner.entry(id.clone()).or_default().record_failure(
            threshold,
            cooldown.as_millis() as u64,
            now_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_id_is_healthy() {
        let m = HealthMap::new();
        assert!(m.is_healthy(&DeploymentId::new("dep1"), 0));
    }

    #[test]
    fn failures_below_threshold_keep_healthy() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        assert!(!m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(!m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(m.is_healthy(&id, 1_000));
    }

    #[test]
    fn threshold_engages_cooldown() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        assert!(m.record_failure(&id, 3, Duration::from_secs(30), 1_000));
        assert!(!m.is_healthy(&id, 1_000));
        assert!(!m.is_healthy(&id, 30_999));
        assert!(m.is_healthy(&id, 31_001));
    }

    #[test]
    fn success_clears_state() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_failure(&id, 3, Duration::from_secs(30), 1_000);
        m.record_success(&id);
        assert!(m.is_healthy(&id, 1_000));
    }

    #[test]
    fn cooldown_remaining_reports_correctly() {
        let m = HealthMap::new();
        let id = DeploymentId::new("dep1");
        m.record_failure(&id, 1, Duration::from_secs(30), 1_000);
        assert_eq!(m.cooldown_remaining(&id, 1_000), 30_000);
        assert_eq!(m.cooldown_remaining(&id, 20_000), 11_000);
        assert_eq!(m.cooldown_remaining(&id, 100_000), 0);
    }
}
