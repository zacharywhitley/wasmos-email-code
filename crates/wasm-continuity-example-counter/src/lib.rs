//! Stateful counter workload backed by KV — the §22 demonstration.
//!
//! The workload holds a `value: u64` and, when a KV write is in flight but
//! its outcome uncertain, a `pending: Option<PendingOp>`. It exposes:
//!
//! * [`Counter::bootstrap`] — start fresh on an empty KV.
//! * [`Counter::hydrate`] — reconstruct on the destination from
//!   restored [`CounterState`] plus the destination's already-rebound KV
//!   profile.
//! * [`Counter::increment`] — the workload's one mutating operation.
//! * [`Counter::snapshot_for_freeze`] — produce the [`LogicalState`] and
//!   in-flight [`EffectState`] list a substrate needs for a freeze request.
//! * [`Counter::apply_reconciliation`] — consume the driver's per-effect
//!   reconciliation outcome and either advance the value (Succeeded) or
//!   leave it alone (Failed/Ignored) or preserve pending (Indeterminate).
//!
//! [`SharedKvProfile`] is the small adapter that lets the workload and the
//! `ProfileRegistry` both hold a handle to the same underlying
//! [`KvResourceProfile`] via `Arc` — the registry stores
//! `Box<dyn ResourceProfile>` and cannot hand ownership back out.
//!
//! Integration tests live in `tests/end_to_end.rs`.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, EffectState, LogicalEncoding, LogicalState,
    ReconciliationOutcome, SharedProfile,
};
use wasm_continuity_fencing::{FenceError, FenceGuard};
use wasm_continuity_kv::KvResourceProfile;
use wasm_continuity_kv_backend::{KvError, KvOp, KvOpKind, KvOpOutcome};

/// Logical KV namespace the counter reads and writes.
pub const NAMESPACE: &str = "demo";
/// Key within [`NAMESPACE`] that stores the counter's canonical value.
pub const COUNTER_KEY: &str = "counter";

/// A KV write the counter has issued but whose outcome is still uncertain.
/// Retained in [`CounterState`] until reconciliation on the destination
/// resolves it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingOp {
    /// The KV op id — used to correlate with the destination's journal
    /// during reconciliation.
    pub op_id: String,
    /// Counter value the pending op would produce if it committed.
    pub target_value: u64,
}

/// Portable logical state of the counter — what travels in the envelope's
/// [`LogicalState::bytes`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CounterState {
    /// Committed counter value known to both source and destination.
    pub value: u64,
    /// The in-flight increment, if any. `None` when nothing is uncertain.
    pub pending: Option<PendingOp>,
}

/// The counter workload — logical state plus the KV handle it mutates and
/// the fence guard the substrate quiesces around a handoff.
pub struct Counter {
    state: CounterState,
    kv: Arc<KvResourceProfile>,
    fence: FenceGuard,
}

/// What happened when the workload tried to increment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IncrementOutcome {
    /// The KV backend acknowledged the write; the counter's value has
    /// advanced locally.
    Committed,
    /// The KV backend committed the write to its store but the caller's ack
    /// path failed — the workload's local value is unchanged and a
    /// [`PendingOp`] is recorded. A freeze taken now will carry an
    /// [`wasm_continuity::EffectStatus::Indeterminate`] effect the destination
    /// will reconcile via the store's op journal.
    Uncertain,
    /// The KV backend refused the op with the given reason.
    Rejected(String),
    /// A prior op is still pending — the workload refuses to layer a second
    /// mutation on top of an unresolved one.
    BlockedByPending,
}

/// Reasons an increment attempt failed. `Fenced` is what a workload sees
/// after a successful handoff has released its authority — every mutation
/// path must be prepared to surface this.
#[derive(Debug, thiserror::Error)]
pub enum IncrementError {
    /// The KV backend returned a fatal error.
    #[error("kv error: {0}")]
    Kv(#[from] KvError),
    /// The workload's fence has been released — a handoff has taken
    /// authority away from this instance.
    #[error("fence error: {0}")]
    Fence(#[from] FenceError),
}

impl Counter {
    /// Start a counter on a fresh KV. Creates the namespace, seeds the key
    /// to 0. The `Arc<KvResourceProfile>` must be the same handle that will
    /// be wrapped in a [`SharedKvProfile`] and registered with the substrate;
    /// the `FenceGuard` must be the same handle the substrate will drive
    /// through `quiesce` / `commit_fence` around a handoff.
    pub fn bootstrap(
        kv: Arc<KvResourceProfile>,
        fence: FenceGuard,
    ) -> Result<Self, IncrementError> {
        fence.verify_active()?;
        kv.create_namespace(NAMESPACE);
        let op = KvOp {
            id: format!("boot-{}", Uuid::new_v4()),
            idempotency_key: Some("counter:0".into()),
            kind: KvOpKind::Put {
                namespace: NAMESPACE.into(),
                key: COUNTER_KEY.into(),
                value: 0u64.to_be_bytes().to_vec(),
            },
        };
        kv.apply(op)?;
        Ok(Self {
            state: CounterState {
                value: 0,
                pending: None,
            },
            kv,
            fence,
        })
    }

    /// Reconstruct a counter from restored logical state plus the
    /// destination's KV profile handle (which the substrate has already
    /// populated via `ResourceProfile::restore_resource`) and a fresh
    /// `FenceGuard` for the destination.
    #[must_use]
    pub fn hydrate(state: CounterState, kv: Arc<KvResourceProfile>, fence: FenceGuard) -> Self {
        Self { state, kv, fence }
    }

    /// Currently committed counter value on this instance.
    #[must_use]
    pub fn value(&self) -> u64 {
        self.state.value
    }

    /// The in-flight op the counter is holding, if any.
    #[must_use]
    pub fn pending(&self) -> Option<&PendingOp> {
        self.state.pending.as_ref()
    }

    /// The fence guard the substrate drives during a handoff — exposed so
    /// callers can observe the guard's state (e.g. to detect a released
    /// authority without attempting a mutation).
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }

    /// Attempt to add one to the counter, going through the KV. Returns
    /// what the KV said — see [`IncrementOutcome`] for the shape.
    pub fn increment(&mut self) -> Result<IncrementOutcome, IncrementError> {
        self.fence.verify_active()?;
        if self.state.pending.is_some() {
            return Ok(IncrementOutcome::BlockedByPending);
        }
        let target = self.state.value + 1;
        let op_id = format!("inc-{}", Uuid::new_v4());
        let op = KvOp {
            id: op_id.clone(),
            idempotency_key: Some(format!("counter:{target}")),
            kind: KvOpKind::Put {
                namespace: NAMESPACE.into(),
                key: COUNTER_KEY.into(),
                value: target.to_be_bytes().to_vec(),
            },
        };
        match self.kv.apply(op)? {
            KvOpOutcome::Committed { .. } => {
                self.state.value = target;
                Ok(IncrementOutcome::Committed)
            }
            KvOpOutcome::Uncertain => {
                self.state.pending = Some(PendingOp {
                    op_id,
                    target_value: target,
                });
                Ok(IncrementOutcome::Uncertain)
            }
            KvOpOutcome::Rejected { reason } => Ok(IncrementOutcome::Rejected(reason)),
        }
    }

    /// Apply the substrate's reconciliation of the workload's pending op.
    /// Called after `Substrate::restore` returns a `RestoreOutcome` whose
    /// `reconciliations` includes the pending op's id.
    ///
    /// Only consumes the pending op when the outcome is decisive. On
    /// [`ReconciliationOutcome::Indeterminate`] the pending is retained so
    /// the workload (or a higher-level policy) can retry or escalate.
    pub fn apply_reconciliation(&mut self, outcome: ReconciliationOutcome) {
        let Some(pending) = self.state.pending.take() else {
            return;
        };
        match outcome {
            ReconciliationOutcome::Succeeded => {
                self.state.value = pending.target_value;
            }
            ReconciliationOutcome::Failed
            | ReconciliationOutcome::Ignored
            | ReconciliationOutcome::Compensated => {}
            ReconciliationOutcome::Indeterminate => {
                self.state.pending = Some(pending);
            }
        }
    }

    /// Produce the substrate inputs a freeze request needs: the workload's
    /// logical bytes and the list of in-flight effects to carry across.
    #[must_use]
    pub fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>) {
        let bytes = serde_json::to_vec(&self.state).expect("counter state serializes");
        let logical = LogicalState::new(LogicalEncoding::Json, bytes);
        let effects = self
            .state
            .pending
            .as_ref()
            .map(|p| {
                let op = KvOp {
                    id: p.op_id.clone(),
                    idempotency_key: Some(format!("counter:{}", p.target_value)),
                    kind: KvOpKind::Put {
                        namespace: NAMESPACE.into(),
                        key: COUNTER_KEY.into(),
                        value: p.target_value.to_be_bytes().to_vec(),
                    },
                };
                vec![KvResourceProfile::indeterminate_effect(&op, NAMESPACE)]
            })
            .unwrap_or_default();
        (logical, effects)
    }
}

/// Adapter making an `Arc<KvResourceProfile>` usable as a `Box<dyn
/// ResourceProfile>` for [`wasm_continuity::ProfileRegistry`], while the
/// workload retains its own `Arc` handle to the same underlying profile.
///
/// A type alias over the generic [`wasm_continuity::SharedProfile`] —
/// preserved under this name so external callers (the handoff demo, the
/// substrate wiring in this crate's tests) do not need to reach for the
/// generic form.
pub type SharedKvProfile = SharedProfile<KvResourceProfile>;

/// The counter workload's component identity — stable across freeze/restore
/// so both source and destination package the same value into their
/// envelopes.
#[must_use]
pub fn component_identity() -> ComponentIdentity {
    ComponentIdentity {
        name: "kv-counter".into(),
        version: "0.1.0".into(),
        digest: ComponentDigest::blake3_of(b"kv-counter-component"),
    }
}
