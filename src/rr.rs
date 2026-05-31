//! Per-model round-robin counter.

use crate::types::ModelName;
use dashmap::DashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub struct RoundRobin {
    inner: DashMap<ModelName, AtomicUsize>,
}

impl RoundRobin {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: DashMap::new(),
        })
    }

    /// Returns the next index in `0..len`. If `len == 0`, returns 0.
    pub fn next_index(&self, model: &ModelName, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let counter = self
            .inner
            .entry(model.clone())
            .or_insert_with(|| AtomicUsize::new(0));
        counter.fetch_add(1, Ordering::Relaxed) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_through_indices() {
        let rr = RoundRobin::new();
        let m = ModelName::new("gpt-4o");
        assert_eq!(rr.next_index(&m, 3), 0);
        assert_eq!(rr.next_index(&m, 3), 1);
        assert_eq!(rr.next_index(&m, 3), 2);
        assert_eq!(rr.next_index(&m, 3), 0);
    }

    #[test]
    fn independent_per_model() {
        let rr = RoundRobin::new();
        let a = ModelName::new("a");
        let b = ModelName::new("b");
        assert_eq!(rr.next_index(&a, 2), 0);
        assert_eq!(rr.next_index(&b, 2), 0);
        assert_eq!(rr.next_index(&a, 2), 1);
        assert_eq!(rr.next_index(&b, 2), 1);
    }

    #[test]
    fn zero_len_returns_zero() {
        let rr = RoundRobin::new();
        assert_eq!(rr.next_index(&ModelName::new("x"), 0), 0);
    }

    #[test]
    fn balanced_under_concurrency() {
        use std::sync::atomic::AtomicUsize;
        use std::thread;

        let rr = RoundRobin::new();
        let m = ModelName::new("c");
        let buckets: Arc<[AtomicUsize; 4]> = Arc::new([
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        ]);

        let mut handles = vec![];
        for _ in 0..8 {
            let rr = rr.clone();
            let m = m.clone();
            let buckets = buckets.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    let i = rr.next_index(&m, 4);
                    buckets[i].fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let total: usize = buckets.iter().map(|c| c.load(Ordering::Relaxed)).sum();
        assert_eq!(total, 8000);
        for c in buckets.iter() {
            let n = c.load(Ordering::Relaxed);
            assert!((1900..=2100).contains(&n), "bucket {} not balanced", n);
        }
    }
}
