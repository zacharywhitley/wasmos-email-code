//! Reference demo of cross-version state migration.
//!
//! The counter's `v1` state is `{ value: u64 }`; the `v2` state grows a
//! `last_incremented_at: Option<u64>` timestamp so the workload can answer
//! "when was this last touched?". The point of the demo is not the
//! timestamp — it is the *shape change*: a real rolling upgrade releases
//! v2 code onto some nodes while v1 nodes are still frozen; when a v2
//! node picks up a frozen v1 workload it must know how to widen the state
//! shape before restoring.
//!
//! The mechanism is now envelope-native: `LogicalState` itself carries a
//! `version: u32` field, and the `#[continuity_workload]` macro emits a
//! `hydrate` implementation that dispatches on that field, walking any
//! registered `migrate_from(...)` chain before decoding. No side registry,
//! no opt-in `TaggedBytes` envelope — the workload IS the version.
//!
//! The story in code:
//!
//! 1. [`VersionedCounterV1`] is the old on-wire shape, kept in the current
//!    source so v2 code can deserialise a v1 blob during migration.
//! 2. [`VersionedCounter`] is the current shape, declared with
//!    `#[continuity_workload(version = 2, migrate_from(1, VersionedCounterV1, migrate_v1_to_v2))]`.
//! 3. [`migrate_v1_to_v2`] is the pure widening transform the macro calls
//!    when it sees a `state.version == 1` envelope.
//!
//! Restoring a v1 envelope on a v2 node is `VersionedCounter::hydrate(&state)` —
//! same call as any other workload, the version dispatch is transparent.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use wasm_continuity_macros::continuity_workload;

/// The v1 on-wire shape of the counter's state — the historical shape
/// that a v1 node would freeze into `LogicalState::bytes`.
///
/// Retained in the current source so v2 code can deserialise a v1 blob
/// during migration. Not part of the workload's runtime state — see
/// [`VersionedCounter`] for that.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct VersionedCounterV1 {
    /// Committed counter value, as observed by v1 nodes.
    pub value: u64,
}

/// The v1 → v2 migration.
///
/// Pure widening: initialises the new `last_incremented_at` field to
/// `None` (the v2 workload observes "we don't know when this was last
/// touched" for state that predates the v2 code). No I/O, no side
/// effects — the macro calls this after decoding the v1 bytes into
/// [`VersionedCounterV1`].
///
/// Takes the old value by move because a migration is a transform, not
/// an inspection — the old shape is meant to be discarded after
/// widening. The `#[continuity_workload]`-generated `hydrate` calls
/// this exactly once per received v1 envelope.
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn migrate_v1_to_v2(v1: VersionedCounterV1) -> VersionedCounter {
    VersionedCounter {
        value: v1.value,
        last_incremented_at: None,
    }
}

/// The v2 workload — the code every node runs after the rolling upgrade.
///
/// Its on-wire shape is `{value: u64, last_incremented_at:
/// Option<u64>}`. The `#[continuity_workload]` attribute stamps the v2
/// schema tag onto every envelope this workload produces and generates
/// a `hydrate` that:
///
/// * accepts an envelope tagged v2 and decodes it verbatim;
/// * accepts an envelope tagged v1, decodes it into
///   [`VersionedCounterV1`], calls [`migrate_v1_to_v2`], and returns the
///   widened result;
/// * refuses any other version with
///   [`WorkloadDecodeError::UnsupportedVersion`](wasm_continuity::WorkloadDecodeError::UnsupportedVersion).
#[continuity_workload(
    encoding = json,
    effects = none,
    identity = "versioned-counter",
    version = 2,
    migrate_from(1, VersionedCounterV1, migrate_v1_to_v2),
)]
#[derive(Clone, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
pub struct VersionedCounter {
    /// Committed counter value; unchanged across the v1 → v2 migration.
    pub value: u64,
    /// New in v2. `None` when the workload was migrated from a v1
    /// envelope and never touched since, or has never been incremented.
    pub last_incremented_at: Option<u64>,
}

impl VersionedCounter {
    /// A fresh v2 counter with `value = 0` and no timestamp.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current committed value.
    #[must_use]
    pub fn value(&self) -> u64 {
        self.value
    }

    /// Timestamp (as opaque `u64`) supplied by the last [`set_time`](Self::set_time)
    /// or [`increment`](Self::increment)-then-`set_time` pair, if any.
    #[must_use]
    pub fn last_incremented_at(&self) -> Option<u64> {
        self.last_incremented_at
    }

    /// Add one to the counter. Does not touch the timestamp — call
    /// [`set_time`](Self::set_time) after an increment to stamp it.
    pub fn increment(&mut self) {
        self.value += 1;
    }

    /// Inject a wall-clock reading for tests. Keeps the workload
    /// deterministic — the demo does not need real time to prove the
    /// migration path works.
    pub fn set_time(&mut self, now: u64) {
        self.last_incremented_at = Some(now);
    }
}
