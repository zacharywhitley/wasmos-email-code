//! Wasmtime host implementation of the `wasmos:continuity/substrate`
//! and `wasmos:continuity/kv` profile interfaces.
//!
//! The `substrate` interface is fenced against
//! [`wasm_continuity_fencing::FenceGuard`] and forwards audit events
//! to a [`wasm_continuity_driver::VecAuditSink`]. The `kv` profile
//! interface is a thin adapter over
//! [`wasm_continuity_kv::KvResourceProfile`], which in turn wraps the
//! same `KvStore` primitive the sibling `wasmos:host/kv` shim exposes
//! at Layer-1 — the two interfaces sit at different layers rather
//! than sharing state.
//!
//! # Demo simplification — u32/u64 status returns
//!
//! The WIT host-import signatures in
//! `wit/deps/wasmos-continuity/{substrate,kv}.wit` currently return
//! `u32` / `u64` status codes instead of the natural
//! `result<T, E>` / `option<T>` shapes. See those files for the code
//! semantics and the wasm-cm limitation motivating the collapse. The
//! implementations below carry all the type variants internally and
//! merely convert them to the code at the WIT boundary.
//!
//! The continuity ctx starts a fresh workload at
//! [`Generation::zero`] and holds every piece the guest ends up
//! talking to — the substrate coordinator, the fence guard, the KV
//! profile, and the audit sink. See [`ContinuityCtx::bootstrap`] for
//! the wiring.

use std::sync::Arc;

use uuid::Uuid;
use wasm_continuity::{
    ContinuityEvent, Generation, ProfileRegistry, ReconciliationOutcome, WorkloadId,
};
use wasm_continuity_driver::{AuditSink, Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceError, FenceGuard};
use wasm_continuity_kv::KvResourceProfile;
use wasm_continuity_kv_backend::{KvError as StoreErr, KvOp, KvOpKind, KvOpOutcome as StoreOut};
use wasmtime::component::Linker;

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:continuity-host-bindings@0.1.0;
        world continuity-host {
            import wasmos:continuity/substrate@0.1.0;
            import wasmos:continuity/kv@0.1.0;
        }
    "#,
    path: "wit",
});

use wasmos::continuity::{kv as kv_wit, substrate as substrate_wit, types as types_wit};

/// Everything a `wasmos:continuity/*` host impl needs to talk back
/// into the Rust continuity substrate:
///
/// * `substrate` — the driver-side [`Substrate`] coordinator (freeze,
///   restore, reconcile) plus the profile registry it carries.
/// * `kv_profile` — the Layer-2 KV [`KvResourceProfile`] that turns
///   `uncertain` outcomes into `EffectStatus::Indeterminate` entries
///   on the envelope.
/// * `fence` — the source-side [`FenceGuard`] verified by
///   `substrate.verify-active` before every observable side effect.
/// * `audit` — the concrete audit sink attached to `substrate` so the
///   embedder can also inspect events emitted by the guest through
///   `substrate.emit-audit-event`.
pub struct ContinuityCtx {
    pub substrate: Substrate,
    pub kv_profile: Arc<KvResourceProfile>,
    pub fence: FenceGuard,
    pub audit: Arc<VecAuditSink>,
}

impl ContinuityCtx {
    /// Wire a fresh continuity context for `workload_id`. Starts at
    /// [`Generation::zero`]. Registers the KV profile on the driver's
    /// [`ProfileRegistry`] so envelope reconciliation dispatched
    /// through `substrate` finds it.
    #[must_use]
    pub fn bootstrap(workload_id: WorkloadId) -> Self {
        let audit = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();

        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(KvResourceProfile::new()));
        let substrate = Substrate::new(registry).with_audit(sink);

        let kv_profile = Arc::new(KvResourceProfile::new());
        let fence = FenceGuard::new(workload_id, Generation::zero());

        Self {
            substrate,
            kv_profile,
            fence,
            audit,
        }
    }
}

// ---------------------------------------------------------------------------
// wasmos:continuity/substrate
// ---------------------------------------------------------------------------

fn missing_ctx_err() -> types_wit::ContinuityError {
    types_wit::ContinuityError::Internal(
        "wasmos:continuity/* called on a HostState without ContinuityCtx".into(),
    )
}

/// Map a [`FenceError`] to the guest-facing WIT `continuity-error`.
///
/// * `Quiescing` — the workload is paused for a freeze; the closest
///   WIT arm is `not-at-safe-point` (mutations are inhibited by
///   design at that moment).
/// * `Fenced` — the source has been superseded by a later generation;
///   `generation-regression` carries the informative pair
///   `{ envelope: fenced_at, destination: fenced_at + 1 }` so guests
///   can distinguish "fell behind" from "not-yet-safe".
/// * `InvalidTransition` — a substrate coordination bug; surfaced as
///   `internal` because it never surfaces from `verify_active` in
///   practice (only `quiesce` / `resume` / `commit_fence` return it).
fn fence_err_to_wit(e: FenceError) -> types_wit::ContinuityError {
    match e {
        FenceError::Quiescing { .. } => types_wit::ContinuityError::NotAtSafePoint,
        FenceError::Fenced { at_generation } => {
            let destination = at_generation
                .next()
                .unwrap_or(at_generation);
            types_wit::ContinuityError::GenerationRegression(
                types_wit::GenerationRegressionInfo {
                    envelope: types_wit::Generation {
                        value: at_generation.get(),
                    },
                    destination: types_wit::Generation {
                        value: destination.get(),
                    },
                },
            )
        }
        FenceError::InvalidTransition { .. } => {
            types_wit::ContinuityError::Internal(format!("invalid fence transition: {e}"))
        }
    }
}

fn workload_id_from_wit(w: types_wit::WorkloadId) -> WorkloadId {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&w.high.to_be_bytes());
    bytes[8..].copy_from_slice(&w.low.to_be_bytes());
    WorkloadId::from_uuid(Uuid::from_bytes(bytes))
}

fn gen_from_wit(g: types_wit::Generation) -> Generation {
    Generation::new(g.value)
}

fn reconciliation_from_wit(o: types_wit::ReconciliationOutcome) -> ReconciliationOutcome {
    match o {
        types_wit::ReconciliationOutcome::Succeeded => ReconciliationOutcome::Succeeded,
        types_wit::ReconciliationOutcome::Failed => ReconciliationOutcome::Failed,
        types_wit::ReconciliationOutcome::Indeterminate => ReconciliationOutcome::Indeterminate,
        types_wit::ReconciliationOutcome::Compensated => ReconciliationOutcome::Compensated,
        types_wit::ReconciliationOutcome::Ignored => ReconciliationOutcome::Ignored,
    }
}

/// Lower a WIT `continuity-event` variant into the Rust
/// [`ContinuityEvent`] the driver's audit sink stores. The variants
/// line up 1:1 with the WIT declaration in
/// `wit/deps/wasmos-continuity/types.wit`.
fn event_from_wit(ev: types_wit::ContinuityEvent) -> ContinuityEvent {
    match ev {
        types_wit::ContinuityEvent::FreezeRequested(r) => ContinuityEvent::FreezeRequested {
            workload_id: workload_id_from_wit(r.workload_id),
            source_generation: gen_from_wit(r.source_generation),
            reason: r.reason,
        },
        types_wit::ContinuityEvent::SafePointReached(r) => ContinuityEvent::SafePointReached {
            workload_id: workload_id_from_wit(r.workload_id),
            source_generation: gen_from_wit(r.source_generation),
        },
        types_wit::ContinuityEvent::SnapshotGenerated(r) => ContinuityEvent::SnapshotGenerated {
            workload_id: workload_id_from_wit(r.workload_id),
            source_generation: gen_from_wit(r.source_generation),
            envelope_bytes: usize::try_from(r.envelope_bytes).unwrap_or(usize::MAX),
        },
        types_wit::ContinuityEvent::HandoffInitiated(r) => ContinuityEvent::HandoffInitiated {
            workload_id: workload_id_from_wit(r.workload_id),
            source_generation: gen_from_wit(r.source_generation),
            destination: r.destination,
        },
        types_wit::ContinuityEvent::DestinationAccepted(r) => {
            ContinuityEvent::DestinationAccepted {
                workload_id: workload_id_from_wit(r.workload_id),
                source_generation: gen_from_wit(r.source_generation),
            }
        }
        types_wit::ContinuityEvent::SourceFenced(r) => ContinuityEvent::SourceFenced {
            workload_id: workload_id_from_wit(r.workload_id),
            fenced_at: gen_from_wit(r.fenced_at),
        },
        types_wit::ContinuityEvent::DestinationActivated(r) => {
            ContinuityEvent::DestinationActivated {
                workload_id: workload_id_from_wit(r.workload_id),
                activated_generation: gen_from_wit(r.activated_generation),
            }
        }
        types_wit::ContinuityEvent::ResourceRebound(r) => ContinuityEvent::ResourceRebound {
            workload_id: workload_id_from_wit(r.workload_id),
            profile: r.profile,
            logical_id: r.logical_id,
        },
        types_wit::ContinuityEvent::EffectReconciled(r) => ContinuityEvent::EffectReconciled {
            workload_id: workload_id_from_wit(r.workload_id),
            operation_id: r.operation_id,
            outcome: reconciliation_from_wit(r.outcome),
        },
        types_wit::ContinuityEvent::MigrationRejected(r) => ContinuityEvent::MigrationRejected {
            workload_id: workload_id_from_wit(r.workload_id),
            source_generation: gen_from_wit(r.source_generation),
            reason: r.reason,
        },
    }
}

impl substrate_wit::Host for HostState {
    /// Simplified return: `0` = not-active (missing ctx, quiescing,
    /// fenced, or any internal/invalid transition — the guest treats
    /// them all as "surrender control"); non-zero = `raw generation + 1`.
    ///
    /// We add `+1` at the WIT boundary because `Generation::zero()` is
    /// literally the u64 value `0`, which would otherwise collide with
    /// the fault sentinel and be indistinguishable from a fence error.
    /// The guest subtracts 1 to recover the real generation before
    /// putting it in the envelope, so the on-wire envelope shape
    /// (source_generation.value) is unchanged. See the WIT file header
    /// for the wasm-cm limitation motivating the collapse.
    ///
    /// The rich variant mapping via `fence_err_to_wit` /
    /// `missing_ctx_err` still exists for callers that need the variant
    /// on the native side; only the WIT-boundary return is collapsed.
    fn verify_active(&mut self) -> u64 {
        let Some(ctx) = self.continuity.as_ref() else {
            let _ = missing_ctx_err(); // kept so the helper doesn't go dead
            return 0;
        };
        match ctx.fence.verify_active() {
            Ok(g) => {
                let raw = g.get();
                // Refuse to wrap around at u64::MAX — a generation
                // saturated at MAX is astronomically unreachable in
                // practice but if we ever get there, treat it as a
                // fault rather than silently lying about the value.
                if raw == u64::MAX {
                    0
                } else {
                    raw + 1
                }
            }
            Err(e) => {
                let _ = fence_err_to_wit(e); // preserved for callers wanting the variant
                0
            }
        }
    }

    fn emit_audit_event(&mut self, event: types_wit::ContinuityEvent) {
        let Some(ctx) = self.continuity.as_ref() else {
            // Fire-and-forget per the WIT contract; without a ctx
            // there is nowhere to durably record the event. Drop it
            // silently rather than trapping.
            return;
        };
        ctx.audit.emit(event_from_wit(event));
    }
}

// ---------------------------------------------------------------------------
// wasmos:continuity/kv
// ---------------------------------------------------------------------------

fn missing_ctx_kv_err() -> kv_wit::KvError {
    kv_wit::KvError::Internal(
        "wasmos:continuity/kv called on a HostState without ContinuityCtx".into(),
    )
}

fn profile_out_to_wit(o: StoreOut) -> kv_wit::KvOpOutcome {
    match o {
        StoreOut::Committed { previous } => {
            kv_wit::KvOpOutcome::Committed(kv_wit::KvCommitted { previous })
        }
        StoreOut::Rejected { reason } => {
            kv_wit::KvOpOutcome::Rejected(kv_wit::KvRejected { reason })
        }
        StoreOut::Uncertain => kv_wit::KvOpOutcome::Uncertain,
    }
}

fn profile_err_to_wit(e: StoreErr) -> kv_wit::KvError {
    match e {
        StoreErr::UnknownNamespace(n) => kv_wit::KvError::UnknownNamespace(n),
        StoreErr::InjectedBeforeCommit => {
            kv_wit::KvError::Internal("injected pre-commit failure".into())
        }
    }
}

fn op_from_wit(op: kv_wit::KvOp) -> KvOp {
    let kind = match op.kind {
        kv_wit::KvOpKind::Get(a) => KvOpKind::Get {
            namespace: a.namespace,
            key: a.key,
        },
        kv_wit::KvOpKind::Put(a) => KvOpKind::Put {
            namespace: a.namespace,
            key: a.key,
            value: a.value,
        },
        kv_wit::KvOpKind::Delete(a) => KvOpKind::Delete {
            namespace: a.namespace,
            key: a.key,
        },
    };
    KvOp {
        id: op.id,
        idempotency_key: op.idempotency_key,
        kind,
    }
}

// -- Status-code constants for the simplified WIT returns. See
// `wit/deps/wasmos-continuity/kv.wit` for the code semantics.
//
// The helpers `profile_out_to_wit` / `profile_err_to_wit` are kept
// live so native-side callers wanting the rich variant can still get
// it (the smoke tests in `tests/host_continuity.rs` did until the WIT
// was collapsed; they're updated to the codes now, but the helpers
// remain because the WIT variant surface still exists as an aliased
// type used in envelope contents).

/// `create-namespace` status codes.
mod cns {
    pub const OK: u32 = 0;
    pub const _UNKNOWN_NAMESPACE: u32 = 1; // never fires from a create
    pub const INTERNAL: u32 = 2;
}

/// `apply` status codes.
mod appl {
    pub const COMMITTED: u32 = 0;
    pub const REJECTED: u32 = 1;
    pub const UNCERTAIN: u32 = 2;
    pub const ERROR: u32 = 3;
}

/// `lookup-op` status codes.
mod look {
    pub const NONE: u32 = 0;
    pub const COMMITTED: u32 = 1;
    pub const REJECTED: u32 = 2;
    pub const UNCERTAIN: u32 = 3;
}

impl kv_wit::Host for HostState {
    /// Simplified return: 0=ok, 1=unknown-namespace (never fires on a
    /// create — retained for future revert), 2=internal. See the WIT
    /// file header for the wasm-cm limitation motivating the collapse.
    fn create_namespace(&mut self, namespace: String) -> u32 {
        let Some(ctx) = self.continuity.as_ref() else {
            let _ = missing_ctx_kv_err(); // preserved for future revert
            return cns::INTERNAL;
        };
        ctx.kv_profile.create_namespace(namespace);
        cns::OK
    }

    /// Simplified return: 0=Committed, 1=Rejected, 2=Uncertain, 3=error
    /// (unknown-namespace OR internal, collapsed). See the WIT file
    /// header — LOSSY: drops `previous` from Committed and `reason`
    /// from Rejected; the counter workload does not read them.
    fn apply(&mut self, op: kv_wit::KvOp) -> u32 {
        let Some(ctx) = self.continuity.as_ref() else {
            let _ = missing_ctx_kv_err();
            return appl::ERROR;
        };
        match ctx.kv_profile.apply(op_from_wit(op)) {
            Ok(out) => {
                // profile_out_to_wit converts to the variant that still
                // exists in WIT (for envelope contents); we then classify.
                match profile_out_to_wit(out) {
                    kv_wit::KvOpOutcome::Committed(_) => appl::COMMITTED,
                    kv_wit::KvOpOutcome::Rejected(_) => appl::REJECTED,
                    kv_wit::KvOpOutcome::Uncertain => appl::UNCERTAIN,
                }
            }
            Err(e) => {
                let _ = profile_err_to_wit(e); // preserved for future revert
                appl::ERROR
            }
        }
    }

    /// Simplified return: 0=none, 1=Committed, 2=Rejected, 3=Uncertain.
    /// LOSSY same as `apply`.
    fn lookup_op(&mut self, op_id: String) -> u32 {
        let Some(ctx) = self.continuity.as_ref() else {
            return look::NONE;
        };
        match ctx.kv_profile.lookup_op(&op_id).map(profile_out_to_wit) {
            None => look::NONE,
            Some(kv_wit::KvOpOutcome::Committed(_)) => look::COMMITTED,
            Some(kv_wit::KvOpOutcome::Rejected(_)) => look::REJECTED,
            Some(kv_wit::KvOpOutcome::Uncertain) => look::UNCERTAIN,
        }
    }
}

/// Register both `wasmos:continuity/substrate` and
/// `wasmos:continuity/kv` on `linker`. Matches the shape of the
/// sibling `caps::host_*` helpers.
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    substrate_wit::add_to_linker::<T, HostData>(linker, getter)?;
    kv_wit::add_to_linker::<T, HostData>(linker, getter)?;
    Ok(())
}
