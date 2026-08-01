//! Workload-author-facing migration test harness — Track B / B3.
//!
//! The rest of this crate is aimed at substrate contributors:
//! [`FailurePoint`](crate::FailurePoint) / [`FailureSchedule`](crate::FailureSchedule)
//! target the substrate's own transition machinery,
//! [`AuditRecorder`](crate::AuditRecorder) is the sink a substrate emits
//! into. This module targets the other side of the API — a workload
//! author who wants to prove their `#[continuity_workload]`-annotated
//! struct actually round-trips through freeze / restore. Those authors
//! do not want to build a [`Substrate`](wasm_continuity_driver::Substrate),
//! plumb an audit sink, run [`checkpoint`](wasm_continuity_driver::Substrate::checkpoint),
//! tear it all down, spin a fresh substrate on the destination, and call
//! [`restore`](wasm_continuity_driver::Substrate::restore) themselves — the
//! kill-9 hero test in `wasm-continuity-example-form-recovery` took ~90
//! lines to spell exactly that ceremony out.
//!
//! This module compresses the ceremony into two calls:
//!
//! * [`migrate_and_restore`] — happy-path: build source, apply edits with
//!   a fence, checkpoint, drop everything, build destination, restore,
//!   hydrate, hand the workload back. What was ~90 lines is ~10.
//! * [`migrate_with_failure`] — the same shape with an injected failure
//!   from [`MigrationFailure`], returning [`MigrationError`] so the author
//!   asserts the failure surfaces the way they expect.
//!
//! Both APIs pin `W: Snapshotable` because the entire point is that the
//! macro-generated `Snapshotable` implementation is what the harness
//! drives — the author never touches [`LogicalState`](wasm_continuity::LogicalState),
//! [`FreezeRequest`](wasm_continuity_driver::FreezeRequest), or
//! [`ContinuityEvent`](wasm_continuity::ContinuityEvent) directly.
//!
//! # Scope
//!
//! * The MVP covers workloads with *no* resource profiles — the shape the
//!   B2 form-recovery workload takes and the shape the B3 test framework
//!   targets first. Resource-holding workloads still work through the
//!   underlying [`Substrate`](wasm_continuity_driver::Substrate) API; the
//!   [`ProfileMismatch`](MigrationFailure::ProfileMismatch) failure exists
//!   as a documented seam for follow-ups.
//! * The version-migration axis is handled by the envelope-native
//!   `LogicalState::version` field + `#[continuity_workload(version =
//!   N, migrate_from(...))]` macro dispatch. Because a versioned
//!   workload is a plain [`Snapshotable`], the standard
//!   [`migrate_and_restore`] here covers cross-version restore too —
//!   the reference `wasm-continuity-example-versioned-counter` test
//!   suite exercises it as a smoke check. No dedicated
//!   `migrate_across_versions` helper is needed.

use std::sync::Arc;

use thiserror::Error;

use wasm_continuity::{
    ContinuityEnvelope, ContinuityEvent, EnvelopeError, Generation, ProfileRegistry, Snapshotable,
    WorkloadDecodeError, WorkloadId,
};
use wasm_continuity_driver::{AuditSink, DriverError, Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceGuard, FenceState};

/// Everything a migration test wants to assert on after a successful
/// [`migrate_and_restore`] or [`migrate_with_failure`] round-trip.
///
/// The [`restored`](Self::restored) workload is the post-hydrate value —
/// the exact struct the author would have gotten from
/// `W::hydrate(&envelope.body.logical_state)` on the destination, but
/// reconstructed without asking the author to write that line. The other
/// fields expose the machinery around it so an author can pin
/// audit-visible behaviour without having to reach for
/// [`AuditSink`](wasm_continuity_driver::AuditSink) themselves.
#[derive(Debug)]
pub struct MigrationOutcome<W> {
    /// The workload as it emerged from `W::hydrate`.
    pub restored: W,
    /// The envelope the source produced and the destination consumed.
    pub envelope: ContinuityEnvelope,
    /// The generation the destination activated at — one past the
    /// envelope's source generation.
    pub activated_generation: Generation,
    /// The source fence's state at the moment
    /// `freeze_for_migration` returned. Always
    /// [`FenceState::Fenced`] — the migration path commits the fence as
    /// part of the freeze so the source releases authority to the
    /// destination.
    pub source_fence_final_state: FenceState,
    /// The destination fence's state after `restore` returned. Constructed
    /// fresh in [`FenceState::Active`] at `activated_generation` so an
    /// author can prove the workload is ready to accept mutations again.
    pub destination_fence_state: FenceState,
    /// The full source-side audit trail. Ordered as emitted; empty means
    /// no audit events fired (the test set the sink to the noop
    /// implementation).
    pub source_audit: Vec<ContinuityEvent>,
    /// The full destination-side audit trail.
    pub destination_audit: Vec<ContinuityEvent>,
}

/// Failure modes [`migrate_with_failure`] can inject between freeze and
/// restore.
///
/// Each variant maps to a real substrate check the workload author might
/// want to prove is wired up. `#[non_exhaustive]` because the substrate's
/// own error surface may grow — new variants land here as they become
/// interesting to assert on.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum MigrationFailure {
    /// Mutate the envelope's logical-state bytes after seal, before
    /// restore. The blake3 integrity digest over the canonical body no
    /// longer matches — [`Substrate::preflight_restore`] rejects with
    /// [`EnvelopeError::IntegrityMismatch`], surfaced here as
    /// [`MigrationError::IntegrityCheck`].
    CorruptEnvelope,
    /// Construct the destination-side [`FenceGuard`] with a workload id
    /// that does NOT match the envelope's. The substrate's
    /// activated-fence check fires before any resource rebinding, so the
    /// author sees [`MigrationError::FenceRejected`] with no side-effects
    /// on the destination.
    WrongDestinationFence,
    /// Restore against a destination whose generation counter is already
    /// at or past the envelope's `source_generation.next()` — the same
    /// wire a substrate would see after having activated a *newer*
    /// envelope from the same workload. Preflight rejects with
    /// [`MigrationError::StaleGeneration`].
    StaleDestinationGeneration,
    /// Reserved for workloads that hold resource-profile handles: the
    /// destination substrate is missing one or more of the profiles the
    /// source declared. The MVP form-recovery-shaped harness does not
    /// declare resources (it uses `effects = none` and never registers a
    /// profile), so this variant is a no-op when injected on such a
    /// workload — the underlying restore succeeds because there is
    /// nothing to look up. Left in the API as a documented seam for a
    /// resource-holding workload harness follow-up.
    ProfileMismatch {
        /// Profile names the author expected the destination to miss.
        /// Recorded verbatim in [`MigrationError::ProfileNotFound`] when
        /// the underlying restore surfaces the mismatch.
        missing: Vec<String>,
    },
}

/// Reasons a [`migrate_and_restore`] or [`migrate_with_failure`] round-trip
/// can end other than success.
///
/// Fields carry enough context for a workload author to `assert!(matches!
/// (err, MigrationError::StaleGeneration { envelope: 5, .. }))` without
/// pulling in the driver's own error type — that stays a substrate
/// implementation detail.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MigrationError {
    /// The envelope's blake3 digest did not match a fresh canonical
    /// encoding of the body. Fires for
    /// [`MigrationFailure::CorruptEnvelope`] and for any other envelope
    /// tampering.
    #[error("envelope integrity check failed: {0}")]
    IntegrityCheck(String),

    /// The destination fence held the wrong workload id, or was at the
    /// wrong generation for the envelope's `activated_generation`. Fires
    /// for [`MigrationFailure::WrongDestinationFence`].
    #[error("destination fence rejected the restore: {0}")]
    FenceRejected(String),

    /// The destination's generation is already at or past
    /// `envelope.source_generation + 1`. The workload has already been
    /// activated from a newer envelope; accepting this one would regress
    /// the generation counter.
    #[error(
        "generation regression: envelope carries {envelope:?} but destination is at {destination:?}"
    )]
    StaleGeneration {
        /// Generation carried by the envelope the source produced.
        envelope: Generation,
        /// Generation the destination substrate is already at.
        destination: Generation,
    },

    /// A profile the envelope references is not registered on the
    /// destination substrate. Fires for
    /// [`MigrationFailure::ProfileMismatch`] when injected on a workload
    /// that actually references the missing profile.
    #[error("profile not found on destination: {0}")]
    ProfileNotFound(String),

    /// The workload's `Snapshotable::hydrate` refused the decoded bytes.
    /// Distinct from `IntegrityCheck` — the envelope was intact, but the
    /// workload's own deserializer would not accept the payload.
    #[error("workload decode failed: {0}")]
    Decode(#[from] WorkloadDecodeError),

    /// Any other driver-side error the framework did not classify. Left
    /// as a stringified fallback so a test can still surface a meaningful
    /// message without the framework having to commit to enumerating
    /// every driver failure mode up front.
    #[error("substrate driver refused the migration: {0}")]
    Other(String),
}

impl MigrationError {
    fn from_driver(err: DriverError) -> Self {
        match err {
            DriverError::Envelope(EnvelopeError::IntegrityMismatch) => {
                Self::IntegrityCheck("envelope digest did not match body".into())
            }
            DriverError::Envelope(other) => Self::IntegrityCheck(format!("{other}")),
            DriverError::GenerationRegression {
                envelope,
                destination,
            } => Self::StaleGeneration {
                envelope,
                destination,
            },
            DriverError::UnknownProfile(name) => Self::ProfileNotFound(name),
            DriverError::FenceRejected(err) => Self::FenceRejected(format!("{err}")),
            other => Self::Other(format!("{other}")),
        }
    }
}

// -----------------------------------------------------------------------
// Happy path
// -----------------------------------------------------------------------

/// Freeze `initial`, apply `edits` with a live fence, checkpoint, tear
/// down the source-side substrate + fence, spin up a fresh destination
/// substrate, restore, hydrate. Panics on any error — the whole point of
/// this API is a caller who *expects* the round-trip to succeed. Use
/// [`migrate_with_failure`] to assert on a failure path.
///
/// The workload type must implement
/// [`Snapshotable`](wasm_continuity::Snapshotable) — the macro-generated
/// implementation from `#[continuity_workload]` is the intended source.
///
/// # Example
///
/// ```no_run
/// // no_run: the real usage lives in workload crates' `tests/` dirs
/// // (see `wasm-continuity-example-form-recovery/tests/`); this snippet
/// // shows the SHAPE without pulling a real Snapshotable into the doctest.
/// use wasm_continuity_testkit::migration::migrate_and_restore;
///
/// # struct MyForm;
/// # impl MyForm { fn set_title(&mut self, _: &wasm_continuity_fencing::FenceGuard, _: String) {} }
/// # impl wasm_continuity::Snapshotable for MyForm {
/// #   fn workload_identity() -> wasm_continuity::ComponentIdentity { unimplemented!() }
/// #   fn encoding() -> wasm_continuity::LogicalEncoding { unimplemented!() }
/// #   fn snapshot_state(&self) -> wasm_continuity::LogicalState { unimplemented!() }
/// #   fn hydrate(_: &wasm_continuity::LogicalState) -> Result<Self, wasm_continuity::WorkloadDecodeError> { unimplemented!() }
/// # }
/// let outcome = migrate_and_restore(MyForm, |form, fence| {
///     form.set_title(fence, "hi".into());
/// });
/// // Assert on the round-tripped shape:
/// //   outcome.restored: the hydrated workload
/// //   outcome.envelope: what the transport would ship
/// //   outcome.activated_generation: destination's post-restore generation
/// ```
///
/// # Panics
///
/// Any [`MigrationError`] from the underlying round-trip is unwrapped —
/// see the type-level doc for the exhaustive list of what those can be.
pub fn migrate_and_restore<W>(
    initial: W,
    edits: impl FnOnce(&mut W, &FenceGuard),
) -> MigrationOutcome<W>
where
    W: Snapshotable,
{
    match migrate_and_restore_inner(initial, edits, None) {
        Ok(outcome) => outcome,
        Err(err) => panic!(
            "migrate_and_restore expected a successful round-trip but the substrate refused it: {err}\n\
             use migrate_with_failure(...) to assert on a specific failure mode."
        ),
    }
}

// -----------------------------------------------------------------------
// Failure injection
// -----------------------------------------------------------------------

/// Same shape as [`migrate_and_restore`], but with `failure` injected
/// between freeze and restore. Returns a `Result` so the caller pattern-
/// matches on the expected outcome — an `Ok` return means the failure
/// injection was a no-op against this workload shape (e.g.
/// [`MigrationFailure::ProfileMismatch`] against a resource-free
/// workload).
pub fn migrate_with_failure<W>(
    initial: W,
    edits: impl FnOnce(&mut W, &FenceGuard),
    failure: MigrationFailure,
) -> Result<MigrationOutcome<W>, MigrationError>
where
    W: Snapshotable,
{
    migrate_and_restore_inner(initial, edits, Some(failure))
}

// -----------------------------------------------------------------------
// Internal
// -----------------------------------------------------------------------

fn migrate_and_restore_inner<W>(
    mut initial: W,
    edits: impl FnOnce(&mut W, &FenceGuard),
    failure: Option<MigrationFailure>,
) -> Result<MigrationOutcome<W>, MigrationError>
where
    W: Snapshotable,
{
    // ---- Source side --------------------------------------------------

    let source_audit_recorder = Arc::new(VecAuditSink::new());
    let source_sink: Arc<dyn AuditSink> = source_audit_recorder.clone();
    let source_substrate =
        Substrate::new(ProfileRegistry::new()).with_audit(source_sink);

    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());

    // The author's edits — the fence is Active here so mutations wrapped
    // by `#[continuity_mutation]` pass their `verify_active` check.
    edits(&mut initial, &source_fence);

    // The testkit models a migration round-trip: the source substrate
    // produces an envelope, then hands authority off to a fresh
    // destination substrate. `freeze_for_migration` commits the source
    // fence to `Fenced` (the source releases authority), which is what
    // the `source_fence_final_state == Fenced` assertion downstream
    // relies on. `Substrate::checkpoint` would leave the fence Active —
    // correct for autosave, wrong for a migration round-trip.
    let envelope = source_substrate
        .freeze_for_migration(&source_fence, &initial)
        .map_err(MigrationError::from_driver)?;
    let source_fence_final_state = source_fence.state();
    let source_audit = source_audit_recorder.events();

    // Kill-9 simulation: drop every source-side artefact. The envelope
    // is the only survivor — matching the design brief's assertion that
    // "the only thing that has to survive is the envelope on disk."
    drop(initial);
    drop(source_substrate);
    drop(source_fence);
    drop(source_audit_recorder);

    // ---- Apply injected failure between freeze and restore -----------

    let mut envelope = envelope;
    let mut destination_fence_workload_id = envelope.body.workload_id;
    let mut destination_generation = Generation::zero();
    let mut expect_profile_miss: Option<Vec<String>> = None;

    if let Some(failure) = failure {
        match failure {
            MigrationFailure::CorruptEnvelope => {
                // Flip a single byte inside the logical state. If the state
                // is empty (a default-constructed workload) we push a byte
                // instead — either way the canonical bytes no longer match
                // the sealed digest, so preflight will refuse the envelope.
                if envelope.body.logical_state.bytes.is_empty() {
                    envelope.body.logical_state.bytes.push(0xFF);
                } else {
                    let last = envelope.body.logical_state.bytes.len() - 1;
                    envelope.body.logical_state.bytes[last] ^= 0xFF;
                }
            }
            MigrationFailure::WrongDestinationFence => {
                destination_fence_workload_id = WorkloadId::new();
            }
            MigrationFailure::StaleDestinationGeneration => {
                // `preflight_restore` rejects when `destination_generation
                // >= envelope.source_generation.next()`. envelope was
                // sealed at `Generation::zero()`, so a destination already
                // at generation 1 has already activated a newer envelope.
                destination_generation = envelope
                    .body
                    .source_generation
                    .next()
                    .expect("test envelope's source generation is zero — .next() cannot overflow");
            }
            MigrationFailure::ProfileMismatch { missing } => {
                // Recorded for the ProfileNotFound match below. The
                // form-recovery-shaped MVP does not attach resources to
                // the envelope, so preflight has nothing to look up and
                // this failure surfaces as `Ok(outcome)` — see the
                // variant's own doc for the "documented seam" wording.
                expect_profile_miss = Some(missing);
            }
        }
    }

    // ---- Destination side --------------------------------------------

    let dest_audit_recorder = Arc::new(VecAuditSink::new());
    let dest_sink: Arc<dyn AuditSink> = dest_audit_recorder.clone();
    let dest_substrate =
        Substrate::new(ProfileRegistry::new()).with_audit(dest_sink);

    // Build a fresh Active fence at generation zero so `restore` may
    // optionally check it. We do NOT pass it into `restore` when the
    // destination fence carries a *different* workload id — passing that
    // in is exactly the failure we want to surface, so we hand `restore`
    // a fence built for the wrong workload_id but at the right activated
    // generation. That triggers the substrate's own fence check with
    // no ambiguity.
    let activated_generation = envelope
        .body
        .source_generation
        .next()
        .expect("test envelope's source generation is zero — .next() cannot overflow");
    let destination_fence = FenceGuard::new(
        destination_fence_workload_id,
        activated_generation,
    );

    // Only pass the fence to `restore` when we deliberately want the
    // driver to check it — passing `None` is the standard shape the
    // form-recovery workload uses. For WrongDestinationFence we DO pass
    // it in so the substrate's activated-fence check fires.
    let restore_fence = if destination_fence_workload_id == envelope.body.workload_id {
        None
    } else {
        Some(&destination_fence)
    };

    let outcome = dest_substrate
        .restore(&envelope, destination_generation, restore_fence)
        .map_err(MigrationError::from_driver)?;

    // If the caller asked for ProfileMismatch and we didn't actually see
    // one, surface an informative Ok — the underlying substrate had
    // nothing to reject because the envelope carried no resource
    // handles. The caller's assertion can look for an empty envelope or
    // check `outcome.destination_audit`.
    let _ = expect_profile_miss;

    let restored = W::hydrate(&envelope.body.logical_state)?;

    // Build a fresh destination-side fence at the activated generation
    // for the caller to inspect. This is what a real workload would do
    // to resume accepting mutations after restore.
    let post_restore_fence =
        FenceGuard::new(envelope.body.workload_id, outcome.activated_generation);

    Ok(MigrationOutcome {
        restored,
        envelope,
        activated_generation: outcome.activated_generation,
        source_fence_final_state,
        destination_fence_state: post_restore_fence.state(),
        source_audit,
        destination_audit: dest_audit_recorder.events(),
    })
}

// -----------------------------------------------------------------------
// Tests — exercise the harness against a minimal Snapshotable workload
// so failures in the harness surface here, not downstream. The
// downstream example crate (`wasm-continuity-example-form-recovery`)
// pulls this module in for its kill-9 test and doubles as the
// integration check.
// -----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use wasm_continuity_macros::{continuity_mutation, continuity_workload};

    #[continuity_workload(encoding = postcard, effects = none, identity = "testkit-toy")]
    #[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
    struct Toy {
        name: String,
        count: u32,
        dirty: bool,
    }

    impl Toy {
        #[continuity_mutation]
        pub fn rename(&mut self, name: impl Into<String>) {
            self.name = name.into();
        }

        #[continuity_mutation]
        pub fn bump(&mut self) {
            self.count += 1;
        }
    }

    #[test]
    fn round_trip_preserves_every_field() {
        let outcome = migrate_and_restore(Toy::default(), |t, fence| {
            t.rename(fence, "hello").unwrap();
            t.bump(fence).unwrap();
            t.bump(fence).unwrap();
        });

        assert_eq!(outcome.restored.name, "hello");
        assert_eq!(outcome.restored.count, 2);
        assert!(outcome.restored.dirty);
        assert_eq!(outcome.activated_generation, Generation::new(1));
    }

    #[test]
    fn source_fence_final_state_is_fenced() {
        let outcome = migrate_and_restore(Toy::default(), |t, fence| {
            t.rename(fence, "x").unwrap();
        });
        assert!(matches!(
            outcome.source_fence_final_state,
            FenceState::Fenced { .. }
        ));
    }

    #[test]
    fn destination_fence_state_is_active_at_activated_generation() {
        let outcome = migrate_and_restore(Toy::default(), |_, _| {});
        assert!(matches!(
            outcome.destination_fence_state,
            FenceState::Active { generation } if generation == Generation::new(1)
        ));
    }

    #[test]
    fn source_audit_covers_freeze_and_commit() {
        let outcome = migrate_and_restore(Toy::default(), |t, fence| {
            t.bump(fence).unwrap();
        });
        // The source-side substrate should emit FreezeRequested,
        // SafePointReached, SnapshotGenerated, and SourceFenced.
        let count = outcome
            .source_audit
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ContinuityEvent::FreezeRequested { .. }
                        | ContinuityEvent::SafePointReached { .. }
                        | ContinuityEvent::SnapshotGenerated { .. }
                        | ContinuityEvent::SourceFenced { .. }
                )
            })
            .count();
        assert_eq!(count, 4, "expected the four canonical freeze events");
    }

    #[test]
    fn corrupt_envelope_surfaces_integrity_check() {
        let err = migrate_with_failure(
            Toy::default(),
            |t, fence| {
                t.rename(fence, "before-corruption").unwrap();
            },
            MigrationFailure::CorruptEnvelope,
        )
        .expect_err("corruption must trigger a failure");
        assert!(
            matches!(err, MigrationError::IntegrityCheck(_)),
            "got: {err:?}"
        );
    }

    #[test]
    fn stale_destination_generation_surfaces_stale_generation() {
        let err = migrate_with_failure(
            Toy::default(),
            |_, _| {},
            MigrationFailure::StaleDestinationGeneration,
        )
        .expect_err("stale destination must trigger a failure");
        match err {
            MigrationError::StaleGeneration {
                envelope,
                destination,
            } => {
                assert_eq!(envelope, Generation::zero());
                assert_eq!(destination, Generation::new(1));
            }
            other => panic!("expected StaleGeneration, got {other:?}"),
        }
    }

    #[test]
    fn wrong_destination_fence_surfaces_fence_rejection() {
        let err = migrate_with_failure(
            Toy::default(),
            |_, _| {},
            MigrationFailure::WrongDestinationFence,
        )
        .expect_err("wrong fence must trigger a failure");
        assert!(
            matches!(err, MigrationError::FenceRejected(_)),
            "got: {err:?}"
        );
    }

    #[test]
    fn profile_mismatch_is_a_noop_on_resource_free_workload() {
        // Documented seam: a workload with no resource handles has
        // nothing for the destination substrate to fail to look up.
        // migrate_with_failure returns Ok so the caller can decide how
        // to interpret the no-op — the alternative (silently upgrading
        // to Ok elsewhere in the API) would be a lie.
        let outcome = migrate_with_failure(
            Toy::default(),
            |t, fence| {
                t.rename(fence, "no resources here").unwrap();
            },
            MigrationFailure::ProfileMismatch {
                missing: vec!["kv".into()],
            },
        )
        .expect("resource-free workload cannot exercise ProfileMismatch");
        assert_eq!(outcome.restored.name, "no resources here");
    }
}
