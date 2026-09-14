//! B2 narrative — a browser tab that survives close.
//!
//! The hero `form_state_survives_full_teardown` test used to spell out
//! the substrate + fence + envelope-sink + kill-simulation + fresh-
//! substrate + restore ceremony by hand (~90 lines). The B3 framework
//! ([`wasm_continuity_testkit::migrate_and_restore`]) collapses that
//! ceremony to two arguments — the initial workload and the edits the
//! author wants applied under a live fence. Assertions on the restored
//! state stay verbatim; the machinery in between is no longer the test's
//! problem.
//!
//! The remaining tests exercise shapes the framework deliberately does
//! *not* wrap — the raw `begin_freeze` + `abort_freeze` dance behind
//! autosave, and the pure-serialization round-trips that never touch a
//! substrate. Those stay hand-rolled because their whole point is to
//! drill into the seams the framework abstracts over.

use tempfile::TempDir;

use wasm_continuity::{Generation, WorkloadId};
use wasm_continuity_driver::{FreezeRequest, Substrate};
use wasm_continuity_example_durable_continuation::EnvelopeSink;
use wasm_continuity_example_form_recovery::{component_identity, Form, Priority};
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasm_continuity_testkit::{migrate_and_restore, MigrationError, MigrationFailure};

/// Kill-9 hero test — the user was typing when everything died, the
/// tab reopened, every field is exactly where it was. Rewritten on top
/// of the B3 harness so the whole test is 13 lines of intent.
#[test]
fn form_state_survives_full_teardown() {
    let outcome = migrate_and_restore(Form::default(), |form, fence| {
        form.set_title(fence, "Login button spins forever on Safari")
            .unwrap();
        form.set_body(
            fence,
            "Steps: 1. Open the app 2. Click login 3. Watch the spinner",
        )
        .unwrap();
        form.set_priority(fence, Priority::High).unwrap();
        form.set_cursor(fence, 25).unwrap();
    });

    assert_eq!(
        outcome.restored.title,
        "Login button spins forever on Safari"
    );
    assert_eq!(
        outcome.restored.body,
        "Steps: 1. Open the app 2. Click login 3. Watch the spinner"
    );
    assert_eq!(outcome.restored.priority, Priority::High);
    assert!(
        outcome.restored.dirty,
        "unsaved-changes marker is preserved on resume"
    );
    assert_eq!(outcome.restored.cursor_offset, 25);
    assert_eq!(outcome.activated_generation, Generation::new(1));
    assert!(matches!(
        outcome.source_fence_final_state,
        FenceState::Fenced { .. }
    ));
    assert!(matches!(
        outcome.destination_fence_state,
        FenceState::Active { .. }
    ));
    assert!(
        outcome.envelope.body.effect_state.is_empty(),
        "form workload holds no effects"
    );
}

/// Corollary: a corrupted envelope on the way back must be rejected by
/// the destination's integrity check — proof the framework surfaces
/// tampering, not silently restores garbage.
#[test]
fn form_restore_rejects_a_tampered_envelope() {
    let err = wasm_continuity_testkit::migrate_with_failure(
        Form::default(),
        |form, fence| {
            form.set_title(fence, "important draft").unwrap();
        },
        MigrationFailure::CorruptEnvelope,
    )
    .expect_err("tampered envelope must be rejected");
    assert!(
        matches!(err, MigrationError::IntegrityCheck(_)),
        "got {err:?}"
    );
}

/// Two writes in a row — the second one atomically replaces the first.
/// This is the "autosave every keystroke" model: many envelopes, only
/// the latest one has to be observed on resume.
///
/// Deliberately hand-rolled: the framework wraps `checkpoint` (which
/// commits the fence). This test drives `begin_freeze` + `abort_freeze`
/// so the fence stays Active for further mutations — the exact shape
/// autosave needs and the exact shape the framework does not cover.
#[test]
fn latest_envelope_wins_after_repeated_autosave() {
    let tmp = TempDir::new().unwrap();
    let envelope_path = tmp.path().join("form.envelope");

    let workload_id = WorkloadId::new();
    let sink = EnvelopeSink::new(&envelope_path);

    // First "keystroke" — draft title only. We drive the raw
    // begin_freeze + abort_freeze API here rather than the checkpoint
    // shortcut because the story models a workload that keeps typing
    // after taking a snapshot (no source-fenced commit).
    {
        let fence = FenceGuard::new(workload_id, Generation::zero());
        let mut form = Form::default();
        form.set_title(&fence, "draft").unwrap();
        let (logical, effects) = form.snapshot_for_freeze();
        let s = Substrate::new(wasm_continuity::ProfileRegistry::new());
        let (envelope, handle) = s
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::zero(),
                    component: component_identity(),
                    logical_state: logical,
                    resource_handles: vec![],
                    effects,
                    reason: None,
                },
                &fence,
            )
            .unwrap();
        sink.write(&envelope).unwrap();
        // Abort rather than commit — the workload keeps typing. The
        // next envelope will be taken at the same source generation.
        s.abort_freeze(handle, &fence, "keep-editing".to_string())
            .unwrap();
    }

    // Second "keystroke" — user extended the title and added a body.
    let final_envelope = {
        let fence = FenceGuard::new(workload_id, Generation::zero());
        let mut form = Form::default();
        form.set_title(&fence, "draft with detail").unwrap();
        form.set_body(&fence, "more context here").unwrap();
        form.set_cursor(&fence, 4).unwrap();
        let s = Substrate::new(wasm_continuity::ProfileRegistry::new());
        let envelope = s.checkpoint(&fence, &form).unwrap();
        sink.write(&envelope).unwrap();
        envelope
    };

    // Reading back returns the second envelope — the first is gone.
    let read_back = sink.read().unwrap();
    assert_eq!(read_back, final_envelope);
    let state = Form::hydrate(&read_back.body.logical_state).unwrap();
    assert_eq!(state.title, "draft with detail");
    assert_eq!(state.body, "more context here");
    assert_eq!(state.cursor_offset, 4);
    assert!(state.dirty);
}

/// The workload models "saved" as an explicit state clear. Round-tripping
/// a saved form must preserve `dirty == false`.
#[test]
fn saved_state_round_trips_as_clean() {
    let outcome = migrate_and_restore(Form::default(), |form, fence| {
        form.set_title(fence, "scoped work item").unwrap();
        form.set_body(fence, "done for now").unwrap();
        form.mark_saved(fence).unwrap();
    });
    assert_eq!(outcome.restored.title, "scoped work item");
    assert_eq!(outcome.restored.body, "done for now");
    assert!(
        !outcome.restored.dirty,
        "cleared dirty flag survives round trip"
    );
}

/// A shrinking edit must not leave the cursor pointing past the new
/// body length — the workload clamps on `set_body`, and the freeze/
/// restore path preserves the clamp faithfully.
#[test]
fn shrinking_body_clamps_cursor_offset() {
    let workload_id = WorkloadId::new();
    let fence = FenceGuard::new(workload_id, Generation::zero());
    let mut form = Form::default();

    form.set_body(&fence, "a long paragraph the user has typed")
        .unwrap();
    form.set_cursor(&fence, 30).unwrap();
    assert_eq!(form.cursor_offset, 30);

    // User selects and deletes most of the paragraph.
    form.set_body(&fence, "short").unwrap();
    assert_eq!(form.cursor_offset, 5, "cursor clamped to new body length");

    let (logical, _) = form.snapshot_for_freeze();
    let state = Form::hydrate(&logical).unwrap();
    assert_eq!(state.cursor_offset, 5);
    assert_eq!(state.body, "short");
}

/// The workload defaults to `Priority::Normal` and `dirty == false`.
/// A restore from a default-state envelope reconstructs those defaults
/// exactly.
#[test]
fn default_form_state_round_trips() {
    let form = Form::default();
    assert_eq!(form, Form::default());

    let (logical, effects) = form.snapshot_for_freeze();
    assert!(effects.is_empty());
    let state = Form::hydrate(&logical).unwrap();
    assert_eq!(state.title, "");
    assert_eq!(state.body, "");
    assert_eq!(state.priority, Priority::Normal);
    assert!(!state.dirty);
    assert_eq!(state.cursor_offset, 0);
}
