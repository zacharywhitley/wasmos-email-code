//! End-to-end tests for the versioned-counter demo.
//!
//! These are the two tests the design brief calls out as the point of
//! the whole exercise: prove that a v1-shaped freeze can be restored by
//! the v2 workload, and prove that a v2-shaped freeze restores as a
//! no-op — same call, no side registry.
//!
//! Both tests now exercise the envelope-native versioning path (the
//! `state.version` field + macro-emitted `hydrate` dispatch), instead of
//! the retired `TaggedBytes` + `MigrationRegistry` opt-in.

use wasm_continuity::{LogicalEncoding, LogicalState, WorkloadDecodeError};
use wasm_continuity_example_versioned_counter::{
    migrate_v1_to_v2, VersionedCounter, VersionedCounterV1,
};

/// Hand-craft the LogicalState a v1 node would have produced. The
/// version tag is 1 (workload was v1); the bytes are the v1 encoding of
/// `{ value: 42 }` (this workload uses the `json` encoding so
/// hand-crafting bytes for a v1 shape is straightforward).
fn v1_frozen_snapshot(value: u64) -> LogicalState {
    let v1 = VersionedCounterV1 { value };
    let bytes = serde_json::to_vec(&v1).expect("v1 encodes");
    LogicalState::with_version(LogicalEncoding::Json, 1, bytes)
}

#[test]
fn v1_freeze_then_v2_restore_preserves_value_and_defaults_new_field() {
    // "Node A" (v1 code) froze the workload at value=42 before the
    // rolling upgrade. Node B is running v2 code and picks it up.
    let frozen_by_v1_node = v1_frozen_snapshot(42);

    let counter = VersionedCounter::hydrate(&frozen_by_v1_node)
        .expect("v2 workload restores a v1 freeze via the macro-generated dispatch");

    // The pinned assertions:
    assert_eq!(counter.value(), 42);
    assert_eq!(counter.last_incremented_at(), None);
}

#[test]
fn v2_to_v2_restore_is_a_noop() {
    let mut counter = VersionedCounter::new();
    counter.increment();
    counter.increment();
    counter.set_time(1_700_000_000);

    let state = counter.snapshot_state();
    assert_eq!(state.version, 2, "workload stamps its current version");

    let restored = VersionedCounter::hydrate(&state).expect("v2 → v2 is straight decode");
    assert_eq!(restored.value(), 2);
    assert_eq!(restored.last_incremented_at(), Some(1_700_000_000));
}

#[test]
fn unknown_version_is_rejected() {
    // A v3 blob arriving at a v2 node — the workload doesn't know how
    // to widen it, and there is no down-migration path either.
    let bytes =
        serde_json::to_vec(&serde_json::json!({"value": 1, "future": 42})).expect("json encodes");
    let state = LogicalState::with_version(LogicalEncoding::Json, 3, bytes);

    let err = VersionedCounter::hydrate(&state)
        .expect_err("v3 envelope is not something a v2 node accepts");
    assert!(
        matches!(err, WorkloadDecodeError::UnsupportedVersion(3)),
        "got {err:?}"
    );
}

#[test]
fn migrate_v1_to_v2_is_a_pure_widening() {
    // Sanity check the transform in isolation — the macro-generated
    // hydrate is what wires it into the version dispatch above, but the
    // fn itself should be a pure widening that defaults the new field.
    let v1 = VersionedCounterV1 { value: 7 };
    let v2 = migrate_v1_to_v2(v1);
    assert_eq!(v2.value, 7);
    assert_eq!(v2.last_incremented_at, None);
}

/// B3 framework smoke test: `VersionedCounter` is now `Snapshotable`,
/// so it composes with `migrate_and_restore` just like any other
/// workload. The round-trip carries the v2-tagged envelope through
/// freeze / restore without the caller having to know about the
/// versioning field. Ten-line proof-of-life the design brief called
/// out.
#[test]
fn versioned_counter_round_trips_through_testkit() {
    let outcome =
        wasm_continuity_testkit::migrate_and_restore(VersionedCounter::default(), |c, _| {
            c.increment();
            c.increment();
            c.increment();
            c.set_time(2_000_000_000);
        });

    assert_eq!(outcome.restored.value(), 3);
    assert_eq!(outcome.restored.last_incremented_at(), Some(2_000_000_000));
    assert_eq!(
        outcome.envelope.body.logical_state.version, 2,
        "envelope carries the workload's current schema version"
    );
}
