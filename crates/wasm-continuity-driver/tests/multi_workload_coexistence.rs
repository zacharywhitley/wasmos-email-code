//! Composability proof: one [`Substrate`] hosts multiple workloads with
//! distinct identities cleanly.
//!
//! `Substrate` carries only a [`ProfileRegistry`] and an audit sink — no
//! per-workload state. Workload identity is fence-side (each
//! [`FenceGuard`] holds its own `workload_id`) and envelope-side (each
//! [`ContinuityEnvelope`]'s body carries the `workload_id` of the
//! workload it was frozen from). Nothing in the driver assumes a
//! substrate is dedicated to a single workload.
//!
//! These tests prove that assumption directly:
//!
//! * `one_substrate_checkpoints_two_workloads_with_distinct_identities`
//!   — two different [`Snapshotable`] shapes, two different
//!   [`WorkloadId`]s, one substrate.
//! * `freezing_workload_a_does_not_touch_workload_b_fence` — the fence
//!   is per-workload; committing (or aborting) A's fence leaves B's
//!   untouched.
//! * `restoring_two_workloads_in_the_same_substrate_does_not_cross_contaminate`
//!   — restoring both envelopes into a fresh substrate hydrates each
//!   workload with its own state, no mixing.
//! * `restoring_workload_a_envelope_in_substrate_where_b_is_active_does_not_interfere`
//!   — even when B is mid-flight in the same substrate, restoring an
//!   envelope for A rehydrates A cleanly and leaves B's fence
//!   undisturbed.
//!
//! The two workloads here are hand-authored `Snapshotable` stubs (Alpha
//! and Beta) so the test is self-contained and does not need to reach
//! for an example crate — the driver's `Cargo.toml` deliberately depends
//! on nothing above the semantic core.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, Generation, LogicalEncoding, LogicalState, ProfileRegistry,
    Snapshotable, WorkloadDecodeError, WorkloadId,
};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceGuard, FenceState};

/// A tiny Snapshotable workload: an `u64` counter.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Alpha {
    value: u64,
}

impl Alpha {
    fn increment(&mut self, fence: &FenceGuard) -> Result<(), wasm_continuity_fencing::FenceError> {
        fence.verify_active()?;
        self.value += 1;
        Ok(())
    }
}

impl Snapshotable for Alpha {
    fn workload_identity() -> ComponentIdentity {
        ComponentIdentity {
            name: "alpha".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"alpha-component"),
        }
    }

    fn encoding() -> LogicalEncoding {
        LogicalEncoding::Json
    }

    fn snapshot_state(&self) -> LogicalState {
        LogicalState::new(
            LogicalEncoding::Json,
            serde_json::to_vec(self).expect("alpha serialises"),
        )
    }

    fn hydrate(state: &LogicalState) -> Result<Self, WorkloadDecodeError> {
        serde_json::from_slice(&state.bytes)
            .map_err(|e| WorkloadDecodeError::Decode(format!("{e}")))
    }
}

/// A second Snapshotable workload with a different shape and identity.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Beta {
    title: String,
    dirty: bool,
}

impl Beta {
    fn set_title(
        &mut self,
        fence: &FenceGuard,
        title: impl Into<String>,
    ) -> Result<(), wasm_continuity_fencing::FenceError> {
        fence.verify_active()?;
        self.title = title.into();
        self.dirty = true;
        Ok(())
    }
}

impl Snapshotable for Beta {
    fn workload_identity() -> ComponentIdentity {
        ComponentIdentity {
            name: "beta".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"beta-component"),
        }
    }

    fn encoding() -> LogicalEncoding {
        LogicalEncoding::Json
    }

    fn snapshot_state(&self) -> LogicalState {
        LogicalState::new(
            LogicalEncoding::Json,
            serde_json::to_vec(self).expect("beta serialises"),
        )
    }

    fn hydrate(state: &LogicalState) -> Result<Self, WorkloadDecodeError> {
        serde_json::from_slice(&state.bytes)
            .map_err(|e| WorkloadDecodeError::Decode(format!("{e}")))
    }
}

fn make_substrate() -> (Substrate, Arc<VecAuditSink>) {
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(ProfileRegistry::new()).with_audit(audit.clone());
    (substrate, audit)
}

// ---------------------------------------------------------------------
// 1. Two workloads, two identities, one substrate — the headline claim.
// ---------------------------------------------------------------------

#[test]
fn one_substrate_checkpoints_two_workloads_with_distinct_identities() {
    let (substrate, _audit) = make_substrate();

    // Two workloads with independent identities and independent fences.
    let alpha_id = WorkloadId::new();
    let beta_id = WorkloadId::new();
    assert_ne!(
        alpha_id, beta_id,
        "the two workloads must have distinct identities"
    );

    let alpha_fence = FenceGuard::new(alpha_id, Generation::new(0));
    let beta_fence = FenceGuard::new(beta_id, Generation::new(0));

    let mut alpha = Alpha::default();
    let mut beta = Beta::default();

    // Mutate each workload independently.
    alpha.increment(&alpha_fence).unwrap();
    alpha.increment(&alpha_fence).unwrap();
    beta.set_title(&beta_fence, "hi").unwrap();

    // Checkpoint each on the SAME substrate. Neither call touches the
    // other's fence or state.
    let alpha_env = substrate
        .checkpoint(&alpha_fence, &alpha)
        .expect("alpha checkpoint");
    let beta_env = substrate
        .checkpoint(&beta_fence, &beta)
        .expect("beta checkpoint");

    // Envelopes carry the correct per-workload identity.
    assert_eq!(alpha_env.body.workload_id, alpha_id);
    assert_eq!(beta_env.body.workload_id, beta_id);
    assert_ne!(alpha_env.body.workload_id, beta_env.body.workload_id);

    // ComponentIdentity is per-workload — the substrate did not smear
    // one workload's identity onto the other.
    assert_eq!(alpha_env.body.component, Alpha::workload_identity());
    assert_eq!(beta_env.body.component, Beta::workload_identity());
    assert_ne!(alpha_env.body.component, beta_env.body.component);

    // Both envelopes are individually well-formed.
    alpha_env.verify_integrity().expect("alpha integrity");
    beta_env.verify_integrity().expect("beta integrity");

    // checkpoint-in-place leaves BOTH fences Active — the substrate
    // has not accidentally quiesced or fenced anyone.
    assert!(matches!(alpha_fence.state(), FenceState::Active { .. }));
    assert!(matches!(beta_fence.state(), FenceState::Active { .. }));
}

// ---------------------------------------------------------------------
// 2. Freezing workload A does not touch workload B's fence.
// ---------------------------------------------------------------------

#[test]
fn freezing_workload_a_does_not_touch_workload_b_fence() {
    let (substrate, _audit) = make_substrate();

    let alpha_id = WorkloadId::new();
    let beta_id = WorkloadId::new();
    let alpha_fence = FenceGuard::new(alpha_id, Generation::new(0));
    let beta_fence = FenceGuard::new(beta_id, Generation::new(0));

    let mut alpha = Alpha::default();
    alpha.increment(&alpha_fence).unwrap();
    let beta = Beta::default();

    // Freeze-for-migration on alpha — this DOES commit alpha's fence
    // to Fenced. Beta must be entirely untouched.
    let _env = substrate
        .freeze_for_migration(&alpha_fence, &alpha)
        .expect("alpha freeze_for_migration");

    assert!(
        matches!(
            alpha_fence.state(),
            FenceState::Fenced { at_generation } if at_generation == Generation::new(0),
        ),
        "alpha's fence should be Fenced at gen 0, got {:?}",
        alpha_fence.state()
    );
    assert!(
        matches!(
            beta_fence.state(),
            FenceState::Active { generation } if generation == Generation::new(0),
        ),
        "beta's fence must remain Active at its original generation, got {:?}",
        beta_fence.state()
    );

    // And beta can still be checkpointed on the same substrate even
    // though alpha has released authority — proves the substrate did
    // not enter a "fenced" mode itself.
    let beta_env = substrate
        .checkpoint(&beta_fence, &beta)
        .expect("beta checkpoint still succeeds after alpha handoff");
    assert_eq!(beta_env.body.workload_id, beta_id);
    assert!(matches!(beta_fence.state(), FenceState::Active { .. }));
}

// ---------------------------------------------------------------------
// 3. Restoring two workloads' envelopes into a fresh substrate
//    hydrates each with its own state — no cross-contamination.
// ---------------------------------------------------------------------

#[test]
fn restoring_two_workloads_in_the_same_substrate_does_not_cross_contaminate() {
    // Produce two envelopes on a source substrate.
    let (source, _src_audit) = make_substrate();

    let alpha_id = WorkloadId::new();
    let beta_id = WorkloadId::new();
    let alpha_fence = FenceGuard::new(alpha_id, Generation::new(0));
    let beta_fence = FenceGuard::new(beta_id, Generation::new(0));

    let mut alpha = Alpha::default();
    alpha.increment(&alpha_fence).unwrap();
    alpha.increment(&alpha_fence).unwrap();
    alpha.increment(&alpha_fence).unwrap();

    let mut beta = Beta::default();
    beta.set_title(&beta_fence, "coexistence").unwrap();

    let alpha_env = source.checkpoint(&alpha_fence, &alpha).unwrap();
    let beta_env = source.checkpoint(&beta_fence, &beta).unwrap();

    // Restore both envelopes on ONE fresh substrate — the destination
    // has no idea which workload each envelope belongs to, and that's
    // fine because the workload_id lives on the envelope itself.
    let (destination, dst_audit) = make_substrate();

    let alpha_outcome = destination
        .restore(&alpha_env, Generation::new(0), None)
        .expect("alpha restore");
    let beta_outcome = destination
        .restore(&beta_env, Generation::new(0), None)
        .expect("beta restore");

    assert_eq!(alpha_outcome.activated_generation, Generation::new(1));
    assert_eq!(beta_outcome.activated_generation, Generation::new(1));

    // Hydrate each workload from its own envelope; the substrate does
    // not do this itself.
    let restored_alpha = Alpha::hydrate(&alpha_env.body.logical_state).expect("alpha hydrate");
    let restored_beta = Beta::hydrate(&beta_env.body.logical_state).expect("beta hydrate");

    // Alpha carries value=3, Beta carries title="coexistence" — no
    // mixing.
    assert_eq!(
        restored_alpha,
        Alpha { value: 3 },
        "alpha must hydrate to its own state"
    );
    assert_eq!(
        restored_beta,
        Beta {
            title: "coexistence".into(),
            dirty: true,
        },
        "beta must hydrate to its own state"
    );

    // Cross-check: hydrating alpha's envelope as Beta or vice versa
    // fails at the workload decoder, not silently. This confirms the
    // envelopes are not interchangeable — the substrate did not
    // homogenise them.
    let cross = Beta::hydrate(&alpha_env.body.logical_state);
    assert!(
        cross.is_err() || cross.as_ref().unwrap() != &restored_beta,
        "beta hydrate of alpha's envelope must not accidentally produce beta's state"
    );

    // Audit trail records both destination activations under their own
    // workload ids — no substrate-level merging.
    let dst_activated_ids: Vec<WorkloadId> = dst_audit
        .events()
        .into_iter()
        .filter_map(|e| match e {
            wasm_continuity::ContinuityEvent::DestinationActivated { workload_id, .. } => {
                Some(workload_id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(dst_activated_ids.len(), 2);
    assert!(dst_activated_ids.contains(&alpha_id));
    assert!(dst_activated_ids.contains(&beta_id));
}

// ---------------------------------------------------------------------
// 4. Restoring workload A's envelope in a substrate where B is
//    actively mutating leaves B's fence untouched.
// ---------------------------------------------------------------------

#[test]
fn restoring_workload_a_envelope_in_substrate_where_b_is_active_does_not_interfere() {
    // Produce an alpha envelope on one substrate.
    let (source, _) = make_substrate();
    let alpha_id = WorkloadId::new();
    let alpha_src_fence = FenceGuard::new(alpha_id, Generation::new(0));
    let mut alpha = Alpha::default();
    alpha.increment(&alpha_src_fence).unwrap();
    alpha.increment(&alpha_src_fence).unwrap();
    let alpha_env = source.checkpoint(&alpha_src_fence, &alpha).unwrap();

    // On a second substrate, beta is live and being mutated.
    let (host, _) = make_substrate();
    let beta_id = WorkloadId::new();
    let beta_fence = FenceGuard::new(beta_id, Generation::new(0));
    let mut beta = Beta::default();
    beta.set_title(&beta_fence, "before-restore").unwrap();

    let beta_state_before = beta.clone();
    let beta_fence_state_before = beta_fence.state();

    // Now restore alpha's envelope on the host substrate. Beta must
    // be entirely undisturbed — no shared cache, no cross-workload
    // fence side-effect.
    let outcome = host
        .restore(&alpha_env, Generation::new(0), None)
        .expect("alpha restore on beta's host");
    assert_eq!(outcome.activated_generation, Generation::new(1));

    // Beta's fence and state are byte-for-byte identical.
    assert_eq!(beta_fence.state(), beta_fence_state_before);
    assert_eq!(beta, beta_state_before);

    // And beta can still be mutated + checkpointed on the same
    // substrate afterwards.
    beta.set_title(&beta_fence, "after-restore").unwrap();
    let beta_env = host.checkpoint(&beta_fence, &beta).unwrap();
    assert_eq!(beta_env.body.workload_id, beta_id);
    let restored_beta = Beta::hydrate(&beta_env.body.logical_state).unwrap();
    assert_eq!(restored_beta.title, "after-restore");
}
