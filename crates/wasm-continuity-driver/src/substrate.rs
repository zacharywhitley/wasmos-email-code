//! The local substrate coordinator.
//!
//! [`Substrate`] owns a [`ProfileRegistry`] and an [`AuditSink`], and drives
//! two flows against them:
//!
//! * **freeze** — a three-step protocol around a caller-supplied
//!   [`FenceGuard`]: [`begin_freeze`](Substrate::begin_freeze) walks the
//!   resource handles, transitions the fence `Active → Quiescing`, packages
//!   an [`EnvelopeBody`], and returns the sealed envelope plus a
//!   [`FreezeHandle`]. On receipt of the destination's ack the caller invokes
//!   either [`commit_fence`](Substrate::commit_fence) (`Quiescing → Fenced`,
//!   emits [`SourceFenced`](ContinuityEvent::SourceFenced)) or
//!   [`abort_freeze`](Substrate::abort_freeze) (`Quiescing → Active`, emits
//!   [`MigrationRejected`](ContinuityEvent::MigrationRejected)). For callers
//!   that never need to observe a Rejected ack,
//!   [`freeze_and_commit`](Substrate::freeze_and_commit) runs
//!   `begin_freeze` + `commit_fence` in one call and converts any error into
//!   an abort of the fence.
//! * **restore** — three-phase preflight → resource rebinding → effect
//!   reconciliation, with a `restore` convenience that runs all three in
//!   sequence. The destination may optionally hand its own pre-constructed
//!   [`FenceGuard`] to `restore`; the driver verifies the guard is `Active`
//!   at the expected activated generation and refuses the restore otherwise.
//!
//! The caller — not the driver — is still responsible for verifying that the
//! workload has reached a safe point before invoking
//! [`Substrate::begin_freeze`]. The driver assumes the precondition holds
//! and emits [`SafePointReached`](ContinuityEvent::SafePointReached) for
//! audit continuity only; it does not check the state of the workload
//! itself.

use std::sync::Arc;

use thiserror::Error;

use wasm_continuity::{
    CapabilityRequirement, ComponentIdentity, ContinuityEnvelope, ContinuityEvent, EffectState,
    EnvelopeBody, EnvelopeError, Generation, LogicalState, ProfileError, ProfileRegistry,
    ReconciliationOutcome, RestoreContext, Snapshotable, WorkloadId,
};
use wasm_continuity_fencing::{FenceError, FenceGuard, FenceState};

use crate::audit::{AuditSink, NoopAuditSink};

/// Everything a substrate hands to [`Substrate::begin_freeze`] to describe
/// the workload it wants sealed into an envelope.
///
/// The driver never inspects [`logical_state`](Self::logical_state) — it
/// simply carries it into the envelope. Resources are named by the pair
/// `(profile_name, logical_id)`; the driver looks up each profile in its
/// [`ProfileRegistry`] and asks it to snapshot the logical id.
#[derive(Debug, Clone)]
pub struct FreezeRequest {
    /// Identity of the workload being frozen. Must match the
    /// [`FenceGuard`] passed alongside — a mismatch is a
    /// [`DriverError::FenceRejected`] refused before any audit event.
    pub workload_id: WorkloadId,
    /// Current authoritative generation. Must match the fence's
    /// `Active` generation.
    pub source_generation: Generation,
    /// Wasm component identity (name, version, digest) that produced
    /// the logical state.
    pub component: ComponentIdentity,
    /// Serialized workload state the driver carries into the envelope
    /// verbatim.
    pub logical_state: LogicalState,
    /// Ordered list of resources the workload holds. Each pair is
    /// `(profile_name, logical_id)`. The driver calls
    /// `registry.get(profile_name)?.freeze_resource(logical_id)` for each.
    pub resource_handles: Vec<(String, String)>,
    /// In-flight or indeterminate effects the workload wants carried across.
    pub effects: Vec<EffectState>,
    /// Optional audit reason surfaced in
    /// [`FreezeRequested`](ContinuityEvent::FreezeRequested).
    pub reason: Option<String>,
}

/// Opaque token returned by [`Substrate::begin_freeze`] and consumed by
/// exactly one of [`commit_fence`](Substrate::commit_fence) or
/// [`abort_freeze`](Substrate::abort_freeze).
///
/// The handle is deliberately neither `Clone` nor `Copy` so a caller cannot
/// commit and then abort (or vice versa) the same freeze. `commit_fence`
/// and `abort_freeze` additionally verify the [`FenceGuard`] passed alongside
/// the handle refers to the same workload the handle was minted for and is
/// currently `Quiescing` at that same generation — a mismatched guard
/// returns [`DriverError::FenceRejected`] without touching the audit trail's
/// state.
#[derive(Debug)]
pub struct FreezeHandle {
    workload_id: WorkloadId,
    source_generation: Generation,
}

impl FreezeHandle {
    /// The [`WorkloadId`] this handle names. Used to check the caller
    /// hands the handle back to the same fence it belongs to.
    #[must_use]
    pub fn workload_id(&self) -> WorkloadId {
        self.workload_id
    }

    /// The source-side generation the freeze was captured at.
    #[must_use]
    pub fn source_generation(&self) -> Generation {
        self.source_generation
    }
}

/// Result of a successful [`Substrate::restore`].
///
/// The caller still has to reconstruct the workload from
/// `envelope.body.logical_state` itself — the driver has no idea what shape
/// the workload takes.
#[derive(Debug, Clone)]
pub struct RestoreOutcome {
    /// Destination-side generation the workload is now authoritative
    /// at (always `envelope.source_generation.next()`).
    pub activated_generation: Generation,
    /// One entry per effect in the envelope — `(operation_id,
    /// outcome)`. The caller decides what to do with reconciliation
    /// outcomes; the driver simply reports what each profile returned.
    pub reconciliations: Vec<(String, ReconciliationOutcome)>,
}

/// Everything that can go wrong inside the driver's freeze/restore
/// pipeline.
///
/// The driver rolls the fence back to `Active` and emits
/// [`MigrationRejected`](ContinuityEvent::MigrationRejected) for most
/// variants — only [`DriverError::FenceRejected`] returned from a
/// pre-check exits without touching audit state.
#[derive(Debug, Error)]
pub enum DriverError {
    /// The [`EnvelopeBody`] failed to seal or [`ContinuityEnvelope`]
    /// failed [`verify_integrity`](ContinuityEnvelope::verify_integrity)
    /// during preflight.
    #[error("envelope error: {0}")]
    Envelope(#[from] EnvelopeError),
    /// The envelope names a profile the destination's
    /// [`ProfileRegistry`] does not have; or a [`FreezeRequest`] named
    /// a profile the source registry does not have.
    #[error("unknown profile referenced by envelope: {0}")]
    UnknownProfile(String),
    /// A [`ResourceProfile`](wasm_continuity::ResourceProfile) call
    /// (`freeze_resource`, `restore_resource`, `reconcile_effect`)
    /// returned an error.
    #[error("profile call failed: {0}")]
    Profile(#[from] ProfileError),
    /// The destination is at a generation `>= envelope.source + 1` —
    /// restoring would move it backwards in time.
    #[error(
        "generation regression: envelope carries {envelope} but destination is at {destination}"
    )]
    GenerationRegression {
        /// The generation the envelope was frozen at.
        envelope: Generation,
        /// The generation the destination is currently at.
        destination: Generation,
    },
    /// The envelope carries a non-empty `compatibility_requirements`
    /// list — a feature-gated future work item. MVP rejects any such
    /// requirement.
    #[error("compatibility requirement not satisfied: {feature}")]
    CompatibilityUnsatisfied {
        /// The name of the requested compatibility feature.
        feature: String,
    },
    /// [`Generation::next`] returned `None` — the counter overflowed
    /// `u64`. In practice this should never happen; it is a defensive
    /// error to keep the type total.
    #[error("generation counter overflow at source generation {0}")]
    GenerationOverflow(Generation),
    /// The [`FenceGuard`] refused a transition — mismatched workload
    /// id, wrong generation, or wrong state at pre-check time. The
    /// underlying [`FenceError`] names the specific mismatch.
    #[error("fence rejected the transition: {0}")]
    FenceRejected(#[from] FenceError),
}

/// The local substrate coordinator. Owns a [`ProfileRegistry`] and an audit
/// sink.
#[derive(Debug)]
pub struct Substrate {
    profiles: ProfileRegistry,
    audit: Arc<dyn AuditSink>,
}

impl Substrate {
    /// Construct a substrate whose audit sink drops every event. Attach a
    /// real sink with [`with_audit`](Self::with_audit) for anything beyond a
    /// smoke test.
    #[must_use]
    pub fn new(profiles: ProfileRegistry) -> Self {
        Self {
            profiles,
            audit: Arc::new(NoopAuditSink),
        }
    }

    /// Attach a real [`AuditSink`] to this substrate. Chainable — every
    /// lifecycle event the driver emits will land in `sink`. Replaces
    /// any previously attached sink.
    #[must_use]
    pub fn with_audit(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = sink;
        self
    }

    /// Borrow the [`ProfileRegistry`] this substrate resolves resource
    /// profiles against. Read-only; adopters that need to register
    /// additional profiles must do so before constructing the
    /// substrate.
    #[must_use]
    pub fn profiles(&self) -> &ProfileRegistry {
        &self.profiles
    }

    /// Borrow the audit sink this substrate emits [`ContinuityEvent`] traffic
    /// into.
    ///
    /// Higher-level composers (for example `wasm_continuity_graph::GraphSubstrate`)
    /// that wrap this substrate but
    /// need to forward the trail to the caller's originally-supplied sink use
    /// this accessor rather than reaching into the private field. Returns an
    /// [`Arc`] so the sink can be observed or shared without cloning the
    /// enclosing [`Substrate`] (which is intentionally not [`Clone`]).
    #[must_use]
    pub fn audit_sink(&self) -> Arc<dyn AuditSink> {
        Arc::clone(&self.audit)
    }

    /// FREEZE — step 1 of 2.
    ///
    /// Transitions `fence` `Active → Quiescing`, walks
    /// `request.resource_handles`, calls each profile's `freeze_resource`,
    /// collects capability requirements per handle, packages an
    /// [`EnvelopeBody`], and seals it. Returns the sealed envelope plus a
    /// [`FreezeHandle`] the caller must feed back into
    /// [`commit_fence`](Self::commit_fence) or
    /// [`abort_freeze`](Self::abort_freeze) once the destination has
    /// responded.
    ///
    /// The `fence` must match `request.workload_id` and be currently
    /// `Active` at `request.source_generation` — a mismatch returns
    /// [`DriverError::FenceRejected`] before any audit event fires. If the
    /// fence rejects the `Active → Quiescing` transition itself, that error
    /// is returned wrapped the same way and no audit event is emitted.
    ///
    /// Emitted events on success, in order:
    ///
    /// 1. [`FreezeRequested`](ContinuityEvent::FreezeRequested)
    /// 2. [`SafePointReached`](ContinuityEvent::SafePointReached) — emitted
    ///    for audit continuity only. The driver does *not* verify that the
    ///    workload is at a safe point; the caller must do so before
    ///    invoking this method.
    /// 3. [`SnapshotGenerated`](ContinuityEvent::SnapshotGenerated) with
    ///    the canonical body size.
    ///
    /// [`SourceFenced`](ContinuityEvent::SourceFenced) is deliberately NOT
    /// emitted here — it fires from [`commit_fence`](Self::commit_fence)
    /// once the source has genuinely released authority.
    ///
    /// If any profile lookup misses, any profile call returns `Err`, or the
    /// envelope fails to seal, the fence is rolled back
    /// (`Quiescing → Active`),
    /// [`MigrationRejected`](ContinuityEvent::MigrationRejected) is
    /// emitted, and a [`DriverError`] is returned.
    pub fn begin_freeze(
        &self,
        request: FreezeRequest,
        fence: &FenceGuard,
    ) -> Result<(ContinuityEnvelope, FreezeHandle), DriverError> {
        Self::check_fence_ready_for_begin(fence, &request)?;

        fence.quiesce()?;

        let FreezeRequest {
            workload_id,
            source_generation,
            component,
            logical_state,
            resource_handles,
            effects,
            reason,
        } = request;

        self.audit.emit(ContinuityEvent::FreezeRequested {
            workload_id,
            source_generation,
            reason,
        });
        self.audit.emit(ContinuityEvent::SafePointReached {
            workload_id,
            source_generation,
        });

        let (resources, caps) =
            self.snapshot_resources(fence, workload_id, source_generation, &resource_handles)?;

        let body = EnvelopeBody::new(workload_id, source_generation, component, logical_state)
            .with_resource_state(resources)
            .with_effect_state(effects)
            .with_capability_requirements(caps);

        let envelope = body.seal().map_err(|e| {
            self.rollback_and_reject(
                fence,
                workload_id,
                source_generation,
                format!("envelope seal failed: {e}"),
            );
            DriverError::from(e)
        })?;
        let envelope_bytes = envelope
            .body
            .canonical_bytes()
            .map_err(|e| {
                self.rollback_and_reject(
                    fence,
                    workload_id,
                    source_generation,
                    format!("canonicalization failed: {e}"),
                );
                DriverError::from(e)
            })?
            .len();

        self.audit.emit(ContinuityEvent::SnapshotGenerated {
            workload_id,
            source_generation,
            envelope_bytes,
        });

        Ok((
            envelope,
            FreezeHandle {
                workload_id,
                source_generation,
            },
        ))
    }

    fn check_fence_ready_for_begin(
        fence: &FenceGuard,
        request: &FreezeRequest,
    ) -> Result<(), DriverError> {
        if fence.workload_id() != request.workload_id {
            return Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                from: fence.state(),
                to: "begin_freeze (workload id mismatch)",
            }));
        }
        match fence.state() {
            FenceState::Active { generation } if generation == request.source_generation => Ok(()),
            other => Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                from: other,
                to: "begin_freeze (generation mismatch)",
            })),
        }
    }

    fn snapshot_resources(
        &self,
        fence: &FenceGuard,
        workload_id: WorkloadId,
        source_generation: Generation,
        resource_handles: &[(String, String)],
    ) -> Result<
        (
            Vec<wasm_continuity::ResourceState>,
            Vec<CapabilityRequirement>,
        ),
        DriverError,
    > {
        let mut resources = Vec::with_capacity(resource_handles.len());
        let mut caps: Vec<CapabilityRequirement> = Vec::new();
        for (profile_name, logical_id) in resource_handles {
            let Some(profile) = self.profiles.get(profile_name) else {
                self.rollback_and_reject(
                    fence,
                    workload_id,
                    source_generation,
                    format!("unknown profile referenced by freeze request: {profile_name}"),
                );
                return Err(DriverError::UnknownProfile(profile_name.clone()));
            };
            let state = profile.freeze_resource(logical_id).map_err(|e| {
                self.rollback_and_reject(
                    fence,
                    workload_id,
                    source_generation,
                    format!("profile {profile_name} freeze_resource failed: {e}"),
                );
                DriverError::from(e)
            })?;
            caps.extend(profile.capability_requirements(logical_id));
            resources.push(state);
        }
        Ok((resources, caps))
    }

    /// FREEZE — step 2 of 2, success path.
    ///
    /// Called on receipt of the destination's `Activated` ack. Verifies
    /// `fence` matches the handle and is currently `Quiescing` at the
    /// handle's generation, then transitions `Quiescing → Fenced` and emits
    /// [`SourceFenced`](ContinuityEvent::SourceFenced). This is the only
    /// point at which the source releases authority.
    ///
    /// A mismatched guard (different workload id, wrong generation, wrong
    /// state) returns [`DriverError::FenceRejected`]; the caller must
    /// decide whether that constitutes an abort.
    // handle is taken by value on purpose: a FreezeHandle names one
    // in-flight freeze and may be spent by exactly one of commit_fence or
    // abort_freeze — Rust's move semantics enforce that at the type level.
    #[allow(clippy::needless_pass_by_value)]
    pub fn commit_fence(
        &self,
        handle: FreezeHandle,
        fence: &FenceGuard,
    ) -> Result<(), DriverError> {
        Self::verify_handle_matches(&handle, fence)?;
        fence.commit_fence()?;
        self.audit.emit(ContinuityEvent::SourceFenced {
            workload_id: handle.workload_id,
            fenced_at: handle.source_generation,
        });
        Ok(())
    }

    /// FREEZE — step 2 of 2, failure path.
    ///
    /// Called on receipt of a `Rejected` ack or after a transport failure.
    /// Verifies `fence` matches the handle and is currently `Quiescing` at
    /// the handle's generation, then transitions `Quiescing → Active` and
    /// emits [`MigrationRejected`](ContinuityEvent::MigrationRejected).
    /// The workload keeps authority and may continue mutating.
    // handle is taken by value on purpose: see commit_fence for the same
    // single-use rationale.
    #[allow(clippy::needless_pass_by_value)]
    pub fn abort_freeze(
        &self,
        handle: FreezeHandle,
        fence: &FenceGuard,
        reason: String,
    ) -> Result<(), DriverError> {
        Self::verify_handle_matches(&handle, fence)?;
        fence.resume()?;
        self.reject(handle.workload_id, handle.source_generation, reason);
        Ok(())
    }

    /// Checkpoint-in-place. Emits an envelope, then aborts the freeze so
    /// the workload can continue serving mutations. The fence remains
    /// `Active` at the same generation it was at before the call.
    ///
    /// Use this when the workload is meant to keep running: crash
    /// recovery snapshots, periodic durability checkpoints, autosave.
    /// The audit trail records the abort with reason
    /// `"checkpoint-in-place"` so downstream consumers can distinguish
    /// it from a real migration rejection.
    ///
    /// Contrast with [`freeze_for_migration`](Self::freeze_for_migration),
    /// which commits the fence to `Fenced` so the source releases
    /// authority to a destination substrate.
    ///
    /// The fence must currently be `Active` at some generation; that
    /// generation becomes the freeze's `source_generation`. A fence in
    /// any other state is a [`DriverError::FenceRejected`] returned
    /// before any audit event fires — the same treatment
    /// [`begin_freeze`](Self::begin_freeze) applies to an unready fence.
    ///
    /// Workloads that have declared `effects = none` return an empty
    /// effect list from [`Snapshotable::snapshot_for_freeze`] and never
    /// need to think about the effect side at all. Workloads with
    /// non-empty effects can still use `checkpoint` — the effect list
    /// travels straight through.
    ///
    /// This method does not populate `resource_handles`. A workload
    /// holding continuity-capable resources (KV, timer, HTTP) must
    /// still drive [`begin_freeze`](Self::begin_freeze) /
    /// [`abort_freeze`](Self::abort_freeze) directly for now —
    /// resource-profile plumbing through the macro layer is a
    /// deliberate follow-up.
    ///
    /// This method does not invoke the workload's `thaw` hook (there is
    /// none on [`Snapshotable`]). Callers whose workload needs to react
    /// after a checkpoint completes should call their own thaw path
    /// after `checkpoint` returns.
    ///
    /// # Errors
    ///
    /// Any [`DriverError`] the underlying
    /// [`begin_freeze`](Self::begin_freeze) / [`abort_freeze`](Self::abort_freeze)
    /// path can return — unknown profile, profile-side failure,
    /// envelope seal failure, or a fence rejection.
    ///
    /// # Example
    ///
    /// The one-liner shape adopters actually use. Fence stays `Active`
    /// after this call — subsequent mutations remain allowed.
    ///
    /// ```no_run
    /// // no_run: needs a real Snapshotable workload; see
    /// // `wasm-continuity-example-form-recovery/src/lib.rs` for one.
    /// use wasm_continuity::{Generation, WorkloadId};
    /// use wasm_continuity_driver::Substrate;
    /// use wasm_continuity_fencing::FenceGuard;
    ///
    /// let substrate = Substrate::new(Default::default());
    /// let fence = FenceGuard::new(WorkloadId::new(), Generation::zero());
    /// # let form: () = ();
    /// # trait DummyWorkload {}
    /// # impl DummyWorkload for () {}
    /// # fn use_workload(_: &impl DummyWorkload) {}
    /// # use_workload(&form);
    /// // let envelope = substrate.checkpoint(&fence, &form)?;
    /// // assert!(envelope.verify_integrity().is_ok());
    /// ```
    pub fn checkpoint<W: Snapshotable>(
        &self,
        fence: &FenceGuard,
        workload: &W,
    ) -> Result<ContinuityEnvelope, DriverError> {
        let source_generation = match fence.state() {
            FenceState::Active { generation } => generation,
            other => {
                return Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                    from: other,
                    to: "checkpoint (expected Active fence)",
                }));
            }
        };
        let (logical_state, effects) = workload.snapshot_for_freeze();
        let request = FreezeRequest {
            workload_id: fence.workload_id(),
            source_generation,
            component: W::workload_identity(),
            logical_state,
            resource_handles: Vec::new(),
            effects,
            reason: Some("checkpoint-in-place".into()),
        };
        let (envelope, handle) = self.begin_freeze(request, fence)?;
        // Abort the freeze so the workload keeps authority. The reason
        // string identifies the "rejection" as a checkpoint-in-place so
        // the audit trail can be told apart from a real handoff refusal.
        self.abort_freeze(handle, fence, "checkpoint-in-place".to_string())?;
        Ok(envelope)
    }

    /// Freeze for migration. Emits an envelope, then commits the fence
    /// so the source workload releases authority. The envelope is meant
    /// to be restored on a different substrate; the source instance
    /// keeps whatever local state it has but is no longer authoritative
    /// (mutations will fail their `verify_active` check).
    ///
    /// Use this when the workload is meant to hand off to a different
    /// substrate: Girder relocate, cross-runtime migration, planned
    /// eviction. Contrast with [`checkpoint`](Self::checkpoint) which
    /// keeps the fence `Active` so the workload can keep serving
    /// mutations.
    ///
    /// The fence must currently be `Active` at some generation; that
    /// generation becomes the freeze's `source_generation`. A fence in
    /// any other state is a [`DriverError::FenceRejected`] returned
    /// before any audit event fires.
    ///
    /// # Errors
    ///
    /// Any [`DriverError`] the underlying
    /// [`freeze_and_commit`](Self::freeze_and_commit) can return —
    /// unknown profile, profile-side failure, envelope seal failure, or
    /// a fence rejection.
    ///
    /// # Example
    ///
    /// Symmetric to [`checkpoint`](Self::checkpoint) but leaves the
    /// fence terminally [`Fenced`](wasm_continuity_fencing::FenceState::Fenced) —
    /// the source is no longer authoritative, and the envelope is meant
    /// to be handed to a destination substrate.
    ///
    /// ```no_run
    /// // no_run: same shape as checkpoint's doctest — see there for the
    /// // full round-trip. This variant terminates the fence.
    /// use wasm_continuity::{Generation, WorkloadId};
    /// use wasm_continuity_driver::Substrate;
    /// use wasm_continuity_fencing::FenceGuard;
    ///
    /// let substrate = Substrate::new(Default::default());
    /// let fence = FenceGuard::new(WorkloadId::new(), Generation::zero());
    /// # let workload: () = ();
    /// // let envelope = substrate.freeze_for_migration(&fence, &workload)?;
    /// // // fence.state() is now Fenced — no further mutations permitted.
    /// ```
    pub fn freeze_for_migration<W: Snapshotable>(
        &self,
        fence: &FenceGuard,
        workload: &W,
    ) -> Result<ContinuityEnvelope, DriverError> {
        let source_generation = match fence.state() {
            FenceState::Active { generation } => generation,
            other => {
                return Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                    from: other,
                    to: "freeze_for_migration (expected Active fence)",
                }));
            }
        };
        let (logical_state, effects) = workload.snapshot_for_freeze();
        let request = FreezeRequest {
            workload_id: fence.workload_id(),
            source_generation,
            component: W::workload_identity(),
            logical_state,
            resource_handles: Vec::new(),
            effects,
            reason: None,
        };
        self.freeze_and_commit(request, fence)
    }

    /// Convenience for callers that never need to observe a `Rejected` ack:
    /// runs [`begin_freeze`](Self::begin_freeze) + [`commit_fence`](Self::commit_fence)
    /// in sequence. If `begin_freeze` fails the fence has already been
    /// rolled back internally. If `commit_fence` fails the fence is aborted
    /// and [`MigrationRejected`](ContinuityEvent::MigrationRejected) is
    /// emitted before the error is returned.
    ///
    /// Callers that must react to a destination `Rejected` (resume the
    /// workload, retry against a different destination, escalate policy)
    /// need the three-part API — this shortcut treats every non-`Ok`
    /// outcome as terminal for the fence.
    pub fn freeze_and_commit(
        &self,
        request: FreezeRequest,
        fence: &FenceGuard,
    ) -> Result<ContinuityEnvelope, DriverError> {
        let (envelope, handle) = self.begin_freeze(request, fence)?;
        match self.commit_fence(handle, fence) {
            Ok(()) => Ok(envelope),
            Err(e) => {
                // commit_fence failed before mutating the fence past the
                // handle-match check; roll the fence back and record a
                // rejection so the audit trail is well-formed.
                if matches!(fence.state(), FenceState::Quiescing { .. }) {
                    let _ = fence.resume();
                }
                self.reject(
                    envelope.body.workload_id,
                    envelope.body.source_generation,
                    format!("commit_fence failed after successful freeze: {e}"),
                );
                Err(e)
            }
        }
    }

    /// RESTORE PHASE 1 — preflight.
    ///
    /// Verifies envelope integrity, checks for generation regression against
    /// `destination_generation`, confirms every profile referenced in
    /// `envelope.body.resource_state` is present in the registry, and
    /// rejects any envelope carrying a non-empty
    /// `compatibility_requirements` list. Capability requirements are
    /// currently always accepted — real FortuneCookie integration lands
    /// later.
    ///
    /// Emits [`HandoffInitiated`](ContinuityEvent::HandoffInitiated) at the
    /// start and, on success,
    /// [`DestinationAccepted`](ContinuityEvent::DestinationAccepted). On
    /// failure emits [`MigrationRejected`](ContinuityEvent::MigrationRejected).
    pub fn preflight_restore(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
    ) -> Result<(), DriverError> {
        let workload_id = envelope.body.workload_id;
        let source_generation = envelope.body.source_generation;

        self.audit.emit(ContinuityEvent::HandoffInitiated {
            workload_id,
            source_generation,
            destination: "local".into(),
        });

        if let Err(e) = envelope.verify_integrity() {
            self.reject(
                workload_id,
                source_generation,
                format!("envelope integrity check failed: {e}"),
            );
            return Err(DriverError::from(e));
        }

        let Some(next) = source_generation.next() else {
            self.reject(
                workload_id,
                source_generation,
                format!("generation counter overflow at {source_generation}"),
            );
            return Err(DriverError::GenerationOverflow(source_generation));
        };
        if destination_generation >= next {
            self.reject(
                workload_id,
                source_generation,
                format!(
                    "generation regression: envelope carries {source_generation} but destination is at {destination_generation}"
                ),
            );
            return Err(DriverError::GenerationRegression {
                envelope: source_generation,
                destination: destination_generation,
            });
        }

        for resource in &envelope.body.resource_state {
            if self.profiles.get(&resource.profile).is_none() {
                self.reject(
                    workload_id,
                    source_generation,
                    format!(
                        "unknown profile referenced by envelope resource: {}",
                        resource.profile
                    ),
                );
                return Err(DriverError::UnknownProfile(resource.profile.clone()));
            }
        }

        if let Some(req) = envelope.body.compatibility_requirements.first() {
            let feature = req.feature.clone();
            self.reject(
                workload_id,
                source_generation,
                format!("compatibility requirements not yet supported: {feature}"),
            );
            return Err(DriverError::CompatibilityUnsatisfied { feature });
        }

        self.audit.emit(ContinuityEvent::DestinationAccepted {
            workload_id,
            source_generation,
        });
        Ok(())
    }

    /// RESTORE PHASE 2 — rebind resources.
    ///
    /// Walks `envelope.body.resource_state` and calls each profile's
    /// `restore_resource`. Emits
    /// [`ResourceRebound`](ContinuityEvent::ResourceRebound) per successful
    /// rebind. On any failure emits
    /// [`MigrationRejected`](ContinuityEvent::MigrationRejected) and returns.
    ///
    /// Does *not* roll back already-rebound resources — Phase 2 MVP assumes
    /// destination substrate handles cleanup on abort.
    pub fn restore_resources(
        &self,
        envelope: &ContinuityEnvelope,
        ctx: &RestoreContext,
    ) -> Result<(), DriverError> {
        let workload_id = envelope.body.workload_id;
        let source_generation = envelope.body.source_generation;

        for resource in &envelope.body.resource_state {
            let Some(profile) = self.profiles.get(&resource.profile) else {
                self.reject(
                    workload_id,
                    source_generation,
                    format!(
                        "unknown profile referenced by envelope resource: {}",
                        resource.profile
                    ),
                );
                return Err(DriverError::UnknownProfile(resource.profile.clone()));
            };
            profile.restore_resource(resource, ctx).map_err(|e| {
                self.reject(
                    workload_id,
                    source_generation,
                    format!(
                        "profile {} restore_resource failed for {}: {}",
                        resource.profile, resource.logical_id, e
                    ),
                );
                DriverError::from(e)
            })?;
            self.audit.emit(ContinuityEvent::ResourceRebound {
                workload_id,
                profile: resource.profile.clone(),
                logical_id: resource.logical_id.clone(),
            });
        }
        Ok(())
    }

    /// RESTORE PHASE 3 — reconcile effects.
    ///
    /// Walks `envelope.body.effect_state`. For each effect: look up the
    /// profile by `effect.profile`, call `reconcile_effect`, emit
    /// [`EffectReconciled`](ContinuityEvent::EffectReconciled). Returns a
    /// `Vec` of `(operation_id, outcome)` so the caller can decide what to do
    /// with them. Effects whose profile is unknown emit
    /// [`MigrationRejected`](ContinuityEvent::MigrationRejected) and return
    /// `Err`.
    pub fn reconcile_effects(
        &self,
        envelope: &ContinuityEnvelope,
    ) -> Result<Vec<(String, ReconciliationOutcome)>, DriverError> {
        let workload_id = envelope.body.workload_id;
        let source_generation = envelope.body.source_generation;

        let mut out = Vec::with_capacity(envelope.body.effect_state.len());
        for effect in &envelope.body.effect_state {
            let Some(profile) = self.profiles.get(&effect.profile) else {
                self.reject(
                    workload_id,
                    source_generation,
                    format!(
                        "unknown profile referenced by envelope effect: {}",
                        effect.profile
                    ),
                );
                return Err(DriverError::UnknownProfile(effect.profile.clone()));
            };
            let outcome = profile.reconcile_effect(effect).map_err(|e| {
                self.reject(
                    workload_id,
                    source_generation,
                    format!(
                        "profile {} reconcile_effect failed for {}: {}",
                        effect.profile, effect.operation_id, e
                    ),
                );
                DriverError::from(e)
            })?;
            self.audit.emit(ContinuityEvent::EffectReconciled {
                workload_id,
                operation_id: effect.operation_id.clone(),
                outcome,
            });
            out.push((effect.operation_id.clone(), outcome));
        }
        Ok(out)
    }

    /// Preflight + resource rebinding + effect reconciliation in sequence,
    /// short-circuiting on the first error. Emits
    /// [`DestinationActivated`](ContinuityEvent::DestinationActivated) at the
    /// end on success.
    ///
    /// If `activated_fence` is `Some`, it must already be `Active` at the
    /// generation `envelope.body.source_generation.next()` and refer to the
    /// same workload id the envelope carries. A mismatch is a
    /// [`DriverError::FenceRejected`] emitted before any rebinding runs.
    /// Passing `None` skips that check — appropriate for tests and for
    /// callers that construct the destination-side fence only after
    /// `restore` returns.
    ///
    /// The caller still has to reconstruct the workload from
    /// `envelope.body.logical_state` itself — the driver has no idea what
    /// shape the workload takes.
    pub fn restore(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
        activated_fence: Option<&FenceGuard>,
    ) -> Result<RestoreOutcome, DriverError> {
        self.preflight_restore(envelope, destination_generation)?;

        let workload_id = envelope.body.workload_id;
        let source_generation = envelope.body.source_generation;
        let activated_generation = source_generation.next().ok_or_else(|| {
            self.reject(
                workload_id,
                source_generation,
                format!("generation counter overflow at {source_generation}"),
            );
            DriverError::GenerationOverflow(source_generation)
        })?;

        if let Some(fence) = activated_fence {
            if fence.workload_id() != workload_id {
                let err = FenceError::InvalidTransition {
                    from: fence.state(),
                    to: "restore (workload id mismatch)",
                };
                self.reject(
                    workload_id,
                    source_generation,
                    format!("destination fence workload mismatch: {err}"),
                );
                return Err(DriverError::FenceRejected(err));
            }
            match fence.state() {
                FenceState::Active { generation } if generation == activated_generation => {}
                other => {
                    let err = FenceError::InvalidTransition {
                        from: other,
                        to: "restore (expected Active at activated generation)",
                    };
                    self.reject(
                        workload_id,
                        source_generation,
                        format!("destination fence not ready: {err}"),
                    );
                    return Err(DriverError::FenceRejected(err));
                }
            }
        }

        let ctx = RestoreContext::new(workload_id, activated_generation);
        self.restore_resources(envelope, &ctx)?;
        let reconciliations = self.reconcile_effects(envelope)?;

        self.audit.emit(ContinuityEvent::DestinationActivated {
            workload_id,
            activated_generation,
        });

        Ok(RestoreOutcome {
            activated_generation,
            reconciliations,
        })
    }

    fn verify_handle_matches(handle: &FreezeHandle, fence: &FenceGuard) -> Result<(), DriverError> {
        if fence.workload_id() != handle.workload_id {
            return Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                from: fence.state(),
                to: "commit/abort (workload id mismatch)",
            }));
        }
        match fence.state() {
            FenceState::Quiescing { since_generation }
                if since_generation == handle.source_generation =>
            {
                Ok(())
            }
            other => Err(DriverError::FenceRejected(FenceError::InvalidTransition {
                from: other,
                to: "commit/abort (expected Quiescing at freeze generation)",
            })),
        }
    }

    fn rollback_and_reject(
        &self,
        fence: &FenceGuard,
        workload_id: WorkloadId,
        source_generation: Generation,
        reason: String,
    ) {
        let _ = fence.resume();
        self.reject(workload_id, source_generation, reason);
    }

    fn reject(&self, workload_id: WorkloadId, source_generation: Generation, reason: String) {
        self.audit.emit(ContinuityEvent::MigrationRejected {
            workload_id,
            source_generation,
            reason,
        });
    }
}
