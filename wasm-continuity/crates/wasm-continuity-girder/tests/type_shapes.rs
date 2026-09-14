//! Compile-only integration test: proves the public type contract
//! assembles as documented. Actual end-to-end flow (real actor freeze →
//! transport → restore) is blocked on Girder providing a mock-actor
//! harness this crate can hit without pulling in `cargo-component`.
//!
//! Every function here is `#[allow(dead_code)]` on purpose — the test
//! bodies exist to force the compiler to check that the referenced
//! types compose. The `#[test]` at the bottom smoke-checks the
//! bindings compile-and-link at test time.

#![allow(dead_code)]

use std::sync::Arc;

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::{NodeId, Runtime};
use wasm_continuity::{Generation, ProfileRegistry, ResourceProfile, WorkloadId};
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_girder::{
    GirderActorProfile, GirderContinuity, GirderContinuityError, RelocationOutcome,
    RelocationRequest, LIFECYCLE_AT_SAFE_POINT_VERB, LIFECYCLE_FREEZE_VERB, LIFECYCLE_RESTORE_VERB,
    PROFILE_NAME,
};
use wasm_continuity_placement::{LocalPolicy, PlacementPolicy};

fn spawn_template() -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path("does-not-exist.wasm".into()),
        name: ActorName::new("compile-only"),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    }
}

fn construct_profile_and_register(runtime: Arc<Runtime>) -> Substrate {
    // A GirderActorProfile is a valid ResourceProfile trait object and
    // can be registered in a ProfileRegistry alongside any other
    // continuity profile.
    let profile = GirderActorProfile::new(runtime, spawn_template());
    let mut reg = ProfileRegistry::new();
    let boxed: Box<dyn ResourceProfile + Send + Sync> = Box::new(profile);
    reg.register(boxed);
    Substrate::new(reg)
}

fn construct_relocation_request(runtime: Arc<Runtime>) -> RelocationRequest {
    // The RelocationRequest shape composes with the fencing and
    // continuity types: Arc<Runtime>, ActorName, SpawnSpec, FenceGuard.
    RelocationRequest {
        source: runtime,
        actor: ActorName::new("compile-only"),
        spawn_spec: spawn_template(),
        fence: FenceGuard::new(WorkloadId::new(), Generation::new(1)),
    }
}

fn error_variants_exist() -> Vec<GirderContinuityError> {
    // Every variant that lives in the public error enum must remain
    // constructible from downstream code.
    vec![
        GirderContinuityError::Runtime("r".into()),
        GirderContinuityError::Placement("p".into()),
        GirderContinuityError::SafePointTimeout,
        GirderContinuityError::UnknownPeer("u".into()),
        GirderContinuityError::MalformedFreezeBytes("m".into()),
    ]
}

fn outcome_variants_exist() -> Vec<RelocationOutcome> {
    // NodeId is `pub struct NodeId(pub u128)` — constructible in tests.
    vec![
        RelocationOutcome::Relocated {
            destination_node: NodeId(0),
        },
        RelocationOutcome::StayedLocal,
        RelocationOutcome::RelocationRefused {
            reason: "test".into(),
        },
    ]
}

fn verbs_are_wire_paths() {
    // Constants must be non-empty strings pointing at our WIT world.
    assert_eq!(PROFILE_NAME, "girder-actor");
    assert!(LIFECYCLE_FREEZE_VERB.starts_with("wasm-continuity:actor/lifecycle."));
    assert!(LIFECYCLE_RESTORE_VERB.starts_with("wasm-continuity:actor/lifecycle."));
    assert!(LIFECYCLE_AT_SAFE_POINT_VERB.starts_with("wasm-continuity:actor/lifecycle."));
}

fn accepts_local_policy(gc: &GirderContinuity, req: RelocationRequest) {
    let policy: &dyn PlacementPolicy = &LocalPolicy;
    let _ = gc.relocate_with_continuity(req, policy);
}

#[test]
fn type_shapes_link() {
    // Trivial runtime-time smoke: nothing here needs a live Girder
    // runtime, only that the referenced items resolve at link time.
    verbs_are_wire_paths();
    assert_eq!(error_variants_exist().len(), 5);
    assert_eq!(outcome_variants_exist().len(), 3);
}
