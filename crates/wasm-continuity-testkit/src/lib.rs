//! Test-support harness for the WasmOS continuity substrate — two tiers.
//!
//! ## Substrate-contributor tier (the crate root)
//!
//! Primitives higher layers use to exercise every transition in the
//! design brief's migration lifecycle without pulling in production
//! dependencies:
//!
//! * [`FailurePoint`] names each substrate transition at which failure
//!   injection is meaningful;
//! * [`FailureSchedule`] arms selected points for a single test run and
//!   supports check-and-clear so an arming fires exactly once;
//! * [`AuditRecorder`] captures [`ContinuityEvent`] traffic across
//!   threads so tests can assert the emitted sequence around an
//!   injected failure via [`EventKind`].
//!
//! ## Workload-author tier ([`migration`])
//!
//! A ~10-line-per-test author-facing harness that hides substrate
//! construction, fence wiring, checkpoint, and restore behind
//! [`migrate_and_restore`](migration::migrate_and_restore) and
//! [`migrate_with_failure`](migration::migrate_with_failure). Aimed at
//! authors of `#[continuity_workload]`-annotated types who want to prove
//! their workload round-trips without hand-rolling the substrate wiring
//! — the ceremony a kill-9 test used to spell out in ~90 lines.
//!
//! Both tiers coexist cleanly: the workload-author API uses the same
//! [`ContinuityEvent`] surface [`AuditRecorder`] captures, so a test can
//! mix the two if it needs to.

#![forbid(unsafe_code)]

pub mod migration;

pub use migration::{
    migrate_and_restore, migrate_with_failure, MigrationError, MigrationFailure, MigrationOutcome,
};

use std::collections::HashSet;
use std::sync::Mutex;

use wasm_continuity::ContinuityEvent;

/// Every migration transition at which a failure can be injected. Maps
/// 1:1 to the list in the design brief §24.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FailurePoint {
    /// Before the substrate has issued `begin_freeze`.
    BeforeFreeze,
    /// While `begin_freeze` is still running (mid-envelope construction).
    DuringFreeze,
    /// Freeze sealed but nothing further has happened yet.
    AfterFreeze,
    /// Envelope ready, transport not yet started.
    BeforeTransport,
    /// Transport in-flight (source has sent, destination has not acked).
    DuringTransport,
    /// Destination prepared its restore context but hasn't rebound yet.
    AfterDestinationPreparation,
    /// Source has not yet committed its fence (still `Quiescing`).
    BeforeFencing,
    /// Source has committed its fence (`Fenced`) but destination
    /// hasn't activated.
    AfterFencing,
    /// Destination is about to hand authority to the restored workload.
    BeforeActivation,
    /// Mid resource-rebinding loop on the destination.
    DuringResourceRebinding,
    /// Mid effect-reconciliation loop on the destination.
    DuringEffectReconciliation,
    /// Destination completed a remote effect but source hasn't seen ack.
    AfterRemoteEffectBeforeAck,
    /// Full restore pass is in flight on the destination.
    DuringRestore,
}

/// Which failure points are armed to fire in this test run.
#[derive(Clone, Debug, Default)]
pub struct FailureSchedule {
    armed: HashSet<FailurePoint>,
}

impl FailureSchedule {
    /// A schedule with no failure points armed — the substrate proceeds
    /// through every transition normally.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Arm a single failure point. Composable with [`Self::with`] to
    /// arm multiple.
    #[must_use]
    pub fn at(point: FailurePoint) -> Self {
        let mut s = Self::default();
        s.armed.insert(point);
        s
    }

    /// Builder-style additional arming — returns `self` with `point`
    /// added to the armed set.
    #[must_use]
    pub fn with(mut self, point: FailurePoint) -> Self {
        self.armed.insert(point);
        self
    }

    /// True iff `point` is currently armed (has not yet fired).
    #[must_use]
    pub fn armed(&self, point: FailurePoint) -> bool {
        self.armed.contains(&point)
    }

    /// Consume the arming for `point`: returns `true` and unarms if the
    /// point was armed, returns `false` otherwise. Lets a substrate
    /// check-and-clear so a single-shot arming fires exactly once.
    pub fn fire(&mut self, point: FailurePoint) -> bool {
        self.armed.remove(&point)
    }
}

/// Captures [`ContinuityEvent`] traffic for later assertion.
#[derive(Debug, Default)]
pub struct AuditRecorder {
    events: Mutex<Vec<ContinuityEvent>>,
}

impl AuditRecorder {
    /// A fresh recorder with an empty event buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push one event into the recorder's buffer. Thread-safe; the
    /// substrate audit callbacks fire on background threads.
    pub fn record(&self, event: ContinuityEvent) {
        self.events
            .lock()
            .expect("audit recorder mutex poisoned")
            .push(event);
    }

    /// Snapshot of every recorded event in the order they arrived.
    #[must_use]
    pub fn events(&self) -> Vec<ContinuityEvent> {
        self.events
            .lock()
            .expect("audit recorder mutex poisoned")
            .clone()
    }

    /// Drop every recorded event; the recorder itself stays live.
    pub fn clear(&self) {
        self.events
            .lock()
            .expect("audit recorder mutex poisoned")
            .clear();
    }

    /// Returns `true` iff the recorded event kinds (in order) match the
    /// given discriminants. Payload fields are ignored — use
    /// [`EventKind::of`] to build the comparison tag.
    #[must_use]
    pub fn matches_kinds(&self, expected: &[EventKind]) -> bool {
        let events = self.events.lock().expect("audit recorder mutex poisoned");
        if events.len() != expected.len() {
            return false;
        }
        events
            .iter()
            .zip(expected.iter())
            .all(|(ev, kind)| EventKind::of(ev) == *kind)
    }
}

/// Discriminant tag for [`ContinuityEvent`]. Kept separate so
/// assertions can specify a sequence without caring about payload
/// fields (workload_id varies, generation varies, reason varies).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EventKind {
    /// [`ContinuityEvent::FreezeRequested`].
    FreezeRequested,
    /// [`ContinuityEvent::SafePointReached`].
    SafePointReached,
    /// [`ContinuityEvent::SnapshotGenerated`].
    SnapshotGenerated,
    /// [`ContinuityEvent::HandoffInitiated`].
    HandoffInitiated,
    /// [`ContinuityEvent::DestinationAccepted`].
    DestinationAccepted,
    /// [`ContinuityEvent::SourceFenced`].
    SourceFenced,
    /// [`ContinuityEvent::DestinationActivated`].
    DestinationActivated,
    /// [`ContinuityEvent::ResourceRebound`].
    ResourceRebound,
    /// [`ContinuityEvent::EffectReconciled`].
    EffectReconciled,
    /// [`ContinuityEvent::MigrationRejected`].
    MigrationRejected,
}

impl EventKind {
    /// Map a [`ContinuityEvent`] to its discriminant tag.
    ///
    /// The upstream enum is `#[non_exhaustive]`; the wildcard arm
    /// panics rather than silently misclassifying a newly-added
    /// variant. A loud test-time failure surfaces the mismatch on the
    /// next test run so this crate is updated in the same change that
    /// adds the upstream variant.
    #[must_use]
    pub fn of(event: &ContinuityEvent) -> Self {
        match event {
            ContinuityEvent::FreezeRequested { .. } => Self::FreezeRequested,
            ContinuityEvent::SafePointReached { .. } => Self::SafePointReached,
            ContinuityEvent::SnapshotGenerated { .. } => Self::SnapshotGenerated,
            ContinuityEvent::HandoffInitiated { .. } => Self::HandoffInitiated,
            ContinuityEvent::DestinationAccepted { .. } => Self::DestinationAccepted,
            ContinuityEvent::SourceFenced { .. } => Self::SourceFenced,
            ContinuityEvent::DestinationActivated { .. } => Self::DestinationActivated,
            ContinuityEvent::ResourceRebound { .. } => Self::ResourceRebound,
            ContinuityEvent::EffectReconciled { .. } => Self::EffectReconciled,
            ContinuityEvent::MigrationRejected { .. } => Self::MigrationRejected,
            _ => panic!("unhandled ContinuityEvent variant in EventKind::of; update testkit"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    use wasm_continuity::{Generation, ReconciliationOutcome, WorkloadId};

    fn mk_wid() -> WorkloadId {
        WorkloadId::new()
    }

    fn mk_gen() -> Generation {
        Generation::new(1)
    }

    #[test]
    fn schedule_arms_via_at_and_with() {
        let s = FailureSchedule::at(FailurePoint::BeforeFreeze).with(FailurePoint::AfterFencing);
        assert!(s.armed(FailurePoint::BeforeFreeze));
        assert!(s.armed(FailurePoint::AfterFencing));
        assert!(!s.armed(FailurePoint::DuringTransport));

        let empty = FailureSchedule::none();
        assert!(!empty.armed(FailurePoint::BeforeFreeze));
    }

    #[test]
    fn fire_is_single_shot() {
        let mut s = FailureSchedule::at(FailurePoint::DuringFreeze);
        assert!(s.fire(FailurePoint::DuringFreeze));
        assert!(!s.fire(FailurePoint::DuringFreeze));
        assert!(!s.armed(FailurePoint::DuringFreeze));
        assert!(!s.fire(FailurePoint::BeforeFreeze));
    }

    #[test]
    fn recorder_is_thread_safe() {
        let rec = Arc::new(AuditRecorder::new());
        let per_thread = 128;
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let r = Arc::clone(&rec);
                thread::spawn(move || {
                    for _ in 0..per_thread {
                        r.record(ContinuityEvent::SafePointReached {
                            workload_id: mk_wid(),
                            source_generation: mk_gen(),
                        });
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(rec.events().len(), per_thread * 2);
    }

    #[test]
    fn matches_kinds_compares_sequence() {
        let rec = AuditRecorder::new();
        rec.record(ContinuityEvent::FreezeRequested {
            workload_id: mk_wid(),
            source_generation: mk_gen(),
            reason: None,
        });
        rec.record(ContinuityEvent::SafePointReached {
            workload_id: mk_wid(),
            source_generation: mk_gen(),
        });
        rec.record(ContinuityEvent::SnapshotGenerated {
            workload_id: mk_wid(),
            source_generation: mk_gen(),
            envelope_bytes: 0,
        });

        assert!(rec.matches_kinds(&[
            EventKind::FreezeRequested,
            EventKind::SafePointReached,
            EventKind::SnapshotGenerated,
        ]));
        assert!(!rec.matches_kinds(&[
            EventKind::SafePointReached,
            EventKind::FreezeRequested,
            EventKind::SnapshotGenerated,
        ]));
        assert!(!rec.matches_kinds(&[EventKind::FreezeRequested]));

        rec.clear();
        assert!(rec.matches_kinds(&[]));
    }

    #[test]
    fn event_kind_covers_every_variant() {
        let cases: Vec<(ContinuityEvent, EventKind)> = vec![
            (
                ContinuityEvent::FreezeRequested {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                    reason: None,
                },
                EventKind::FreezeRequested,
            ),
            (
                ContinuityEvent::SafePointReached {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                },
                EventKind::SafePointReached,
            ),
            (
                ContinuityEvent::SnapshotGenerated {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                    envelope_bytes: 1024,
                },
                EventKind::SnapshotGenerated,
            ),
            (
                ContinuityEvent::HandoffInitiated {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                    destination: "node-b".into(),
                },
                EventKind::HandoffInitiated,
            ),
            (
                ContinuityEvent::DestinationAccepted {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                },
                EventKind::DestinationAccepted,
            ),
            (
                ContinuityEvent::SourceFenced {
                    workload_id: mk_wid(),
                    fenced_at: mk_gen(),
                },
                EventKind::SourceFenced,
            ),
            (
                ContinuityEvent::DestinationActivated {
                    workload_id: mk_wid(),
                    activated_generation: mk_gen(),
                },
                EventKind::DestinationActivated,
            ),
            (
                ContinuityEvent::ResourceRebound {
                    workload_id: mk_wid(),
                    profile: "kv".into(),
                    logical_id: "session".into(),
                },
                EventKind::ResourceRebound,
            ),
            (
                ContinuityEvent::EffectReconciled {
                    workload_id: mk_wid(),
                    operation_id: "op-1".into(),
                    outcome: ReconciliationOutcome::Succeeded,
                },
                EventKind::EffectReconciled,
            ),
            (
                ContinuityEvent::MigrationRejected {
                    workload_id: mk_wid(),
                    source_generation: mk_gen(),
                    reason: "gen regression".into(),
                },
                EventKind::MigrationRejected,
            ),
        ];
        for (event, expected) in &cases {
            assert_eq!(EventKind::of(event), *expected);
        }
    }
}
