//! §15 Inference request pool — a per-`CompiledModel` pool of
//! infer-request slots.
//!
//! The pool is a semaphore-backed lease pattern: a caller
//! acquires a slot for the duration of an infer call, releases
//! it back, and blocks if every slot is in use.
//!
//! # Sizing
//!
//! Spec §15 lists five inputs a caller weighs when picking a
//! pool size:
//!
//! - device capabilities (how many parallel execution units)
//! - performance goal (Latency → 1; Throughput → many)
//! - Cognition concurrency (how many external callers hit this
//!   model)
//! - backend recommendations (the plugin's optimal_number_of_infer_requests)
//! - memory pressure (each slot holds activations)
//!
//! [`RequestPoolConfig::for_intent`] picks a reasonable default
//! for the well-known intents; callers with more specific
//! sizing hand a raw `slots` count.
//!
//! # Shape
//!
//! ```no_run
//! use cognition_openvino_adapter::{RequestPool, RequestPoolConfig};
//! use cognition_openvino_adapter::ExecutionIntent;
//!
//! let pool = RequestPool::new(RequestPoolConfig::for_intent(
//!     ExecutionIntent::Throughput,
//! ));
//! let lease = pool.acquire();
//! // ... use lease.slot() as an index into your infer-request
//! //     Vec, run the plugin, then drop the lease.
//! drop(lease);
//! ```
//!
//! Under `real-runtime`, a future slice wires
//! `ov_compiled_model_create_infer_request` × N ahead of time
//! and uses `lease.slot()` as the index — the pool is the
//! Cognition-side reservation and the plugin sees only the
//! selected slot's `ov_infer_request_t*`.

use std::sync::{Arc, Condvar, Mutex};

/// Configuration for a per-model request pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestPoolConfig {
    /// How many parallel infer requests to pre-allocate. Must
    /// be ≥ 1.
    pub slots: usize,
    /// The Cognition-side intent that produced this size — kept
    /// for logging + telemetry.
    pub reason: PoolReason,
}

impl RequestPoolConfig {
    pub fn new(slots: usize) -> Self {
        Self {
            slots: slots.max(1),
            reason: PoolReason::Manual,
        }
    }

    /// Pick a pool size from a normalized Cognition intent.
    ///
    /// - Latency: 1 slot (per-request warm-p50 dominates)
    /// - Throughput: 4 slots (baseline; plugin can further widen
    ///   via `PERFORMANCE_HINT_NUM_REQUESTS`)
    /// - Balanced: 2 slots (small win over 1 without much memory)
    /// - PowerEfficient: 1 slot (idle cost trumps parallelism)
    pub fn for_intent(intent: crate::ExecutionIntent) -> Self {
        use crate::ExecutionIntent as I;
        let (slots, reason) = match intent {
            I::Latency => (1, PoolReason::Latency),
            I::Throughput => (4, PoolReason::Throughput),
            I::Balanced => (2, PoolReason::Balanced),
            I::PowerEfficient => (1, PoolReason::PowerEfficient),
        };
        Self { slots, reason }
    }

    /// Pick a pool size from the plugin's own
    /// `OPTIMAL_NUMBER_OF_INFER_REQUESTS` property. Callers who
    /// have live plugin metadata should prefer this over
    /// [`Self::for_intent`].
    pub fn from_plugin_hint(hint: usize) -> Self {
        Self {
            slots: hint.max(1),
            reason: PoolReason::PluginHint,
        }
    }

    /// Cap the pool size — useful when memory pressure limits
    /// the caller's budget below the intent default.
    pub fn cap(mut self, max_slots: usize) -> Self {
        self.slots = self.slots.min(max_slots.max(1));
        self
    }
}

/// Reason a pool was sized as it was — carried for telemetry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PoolReason {
    /// Latency intent → 1 slot.
    Latency,
    /// Throughput intent → 4 slots baseline.
    Throughput,
    /// Balanced intent → 2 slots.
    Balanced,
    /// PowerEfficient intent → 1 slot.
    PowerEfficient,
    /// Caller supplied an explicit slot count.
    Manual,
    /// Plugin `OPTIMAL_NUMBER_OF_INFER_REQUESTS` reported.
    PluginHint,
}

/// A pool of `n` infer-request slots.
///
/// Callers obtain a [`SlotLease`] via [`Self::acquire`]; the
/// lease returns the assigned slot index and releases it back
/// to the pool on drop. Concurrent `acquire` calls beyond the
/// slot count block until a slot is released.
pub struct RequestPool {
    inner: Arc<PoolInner>,
    slots: usize,
    reason: PoolReason,
}

struct PoolInner {
    /// Bitmap of `slots` free bits. `true` = free; the pool
    /// picks the lowest free slot.
    free: Mutex<Vec<bool>>,
    cv: Condvar,
}

impl RequestPool {
    pub fn new(config: RequestPoolConfig) -> Self {
        let n = config.slots.max(1);
        Self {
            inner: Arc::new(PoolInner {
                free: Mutex::new(vec![true; n]),
                cv: Condvar::new(),
            }),
            slots: n,
            reason: config.reason,
        }
    }

    /// Total slot count.
    pub fn slots(&self) -> usize {
        self.slots
    }

    /// Reason the pool was sized this way — surfaces in
    /// telemetry so a caller can see whether the size came from
    /// intent, manual override, or a plugin hint.
    pub fn reason(&self) -> PoolReason {
        self.reason
    }

    /// Blocking acquire — waits until a slot is free.
    pub fn acquire(&self) -> SlotLease {
        let mut free = self.inner.free.lock().unwrap();
        loop {
            if let Some(pos) = free.iter().position(|b| *b) {
                free[pos] = false;
                return SlotLease {
                    slot: pos,
                    inner: Arc::clone(&self.inner),
                };
            }
            free = self.inner.cv.wait(free).unwrap();
        }
    }

    /// Non-blocking acquire — returns `None` when every slot is
    /// in use. Useful for callers with a `try-infer-or-drop`
    /// policy.
    pub fn try_acquire(&self) -> Option<SlotLease> {
        let mut free = self.inner.free.lock().unwrap();
        if let Some(pos) = free.iter().position(|b| *b) {
            free[pos] = false;
            Some(SlotLease {
                slot: pos,
                inner: Arc::clone(&self.inner),
            })
        } else {
            None
        }
    }

    /// How many slots are currently free — a diagnostic peek,
    /// not a coordination primitive.
    pub fn free_slots(&self) -> usize {
        self.inner.free.lock().unwrap().iter().filter(|b| **b).count()
    }
}

/// RAII lease for one slot in a [`RequestPool`]. Drop releases
/// the slot back and wakes one waiter.
pub struct SlotLease {
    slot: usize,
    inner: Arc<PoolInner>,
}

impl SlotLease {
    /// The slot index this lease reserved. Callers use it as an
    /// index into their `Vec<ov_infer_request_t*>` under
    /// `real-runtime`.
    pub fn slot(&self) -> usize {
        self.slot
    }
}

impl Drop for SlotLease {
    fn drop(&mut self) {
        let mut free = self.inner.free.lock().unwrap();
        free[self.slot] = true;
        // A single wake — one waiter can proceed.
        self.inner.cv.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExecutionIntent;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn config_slots_at_least_one() {
        let c = RequestPoolConfig::new(0);
        assert_eq!(c.slots, 1);
    }

    #[test]
    fn for_intent_maps_to_expected_slots() {
        assert_eq!(
            RequestPoolConfig::for_intent(ExecutionIntent::Latency).slots,
            1
        );
        assert_eq!(
            RequestPoolConfig::for_intent(ExecutionIntent::Throughput).slots,
            4
        );
        assert_eq!(
            RequestPoolConfig::for_intent(ExecutionIntent::Balanced).slots,
            2
        );
        assert_eq!(
            RequestPoolConfig::for_intent(ExecutionIntent::PowerEfficient).slots,
            1
        );
    }

    #[test]
    fn plugin_hint_at_least_one() {
        assert_eq!(RequestPoolConfig::from_plugin_hint(0).slots, 1);
        assert_eq!(RequestPoolConfig::from_plugin_hint(8).slots, 8);
    }

    #[test]
    fn cap_lowers_slot_count() {
        let c = RequestPoolConfig::for_intent(ExecutionIntent::Throughput).cap(2);
        assert_eq!(c.slots, 2);
    }

    #[test]
    fn acquire_returns_unique_slots() {
        let pool = RequestPool::new(RequestPoolConfig::new(2));
        let a = pool.acquire();
        let b = pool.acquire();
        assert_ne!(a.slot(), b.slot());
    }

    #[test]
    fn try_acquire_returns_none_when_full() {
        let pool = RequestPool::new(RequestPoolConfig::new(1));
        let _held = pool.acquire();
        assert!(pool.try_acquire().is_none());
    }

    #[test]
    fn dropping_lease_frees_slot() {
        let pool = RequestPool::new(RequestPoolConfig::new(1));
        {
            let _held = pool.acquire();
            assert_eq!(pool.free_slots(), 0);
        }
        assert_eq!(pool.free_slots(), 1);
        let _second = pool.try_acquire().expect("should have a slot again");
    }

    #[test]
    fn concurrent_acquire_serializes_through_pool() {
        // 4 threads share a 2-slot pool; each takes a slot,
        // logs it, releases. Barrier ensures they contend.
        let pool = Arc::new(RequestPool::new(RequestPoolConfig::new(2)));
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = vec![];
        for _ in 0..4 {
            let p = Arc::clone(&pool);
            let b = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                b.wait();
                let lease = p.acquire();
                // Assigned slot must be within pool bounds.
                assert!(lease.slot() < p.slots());
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // Every slot should be free again.
        assert_eq!(pool.free_slots(), 2);
    }

    #[test]
    fn pool_reason_propagates_through_acquire() {
        let pool = RequestPool::new(RequestPoolConfig::for_intent(ExecutionIntent::Throughput));
        assert_eq!(pool.reason(), PoolReason::Throughput);
    }
}
