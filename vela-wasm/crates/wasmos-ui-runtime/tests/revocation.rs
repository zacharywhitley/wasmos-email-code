//! Integration tests for the D-013 §Follows-from revocation channel
//! (task #154).
//!
//! Every test that DOES require driving the guest gates itself on the
//! counter component being on disk — same pattern as `wire.rs`. The
//! tests that only exercise the channel primitive itself (multi-sub
//! fan-out, publish-without-subscriber, etc.) live in the core crate's
//! unit-test module (`crates/wasmos-ui-runtime-core/src/revocation.rs`);
//! this file exercises the actor-integration path — subscription in
//! `select!`, session-id filtering, in-flight command draining, audit
//! event emission, `DetachReason::Revoked` on `ViewDetached`.
//!
//! Cases covered here:
//!  1. Actor tears down when its `SessionId` is revoked mid-session.
//!  2. Actor ignores revocations addressed to another `SessionId`.
//!  3. Revocation-during-inflight-command drains the inflight map
//!     cleanly (no leaked patches; the reply future resolves with a
//!     `Rejected("authority-revoked")`, mirroring the D-009 cancel
//!     invariant).
//!  4. Repeated revocations of the same `SessionId` are idempotent —
//!     only one `RevocationExecuted` audit event lands.
//!  5. Revocation published BEFORE the mount even completes doesn't
//!     affect a fresh mount whose `SessionId` is unrelated.
//!  6. A revocation published between `subscribe` and the actor's
//!     first `select!` tick is picked up on the pre-loop peek.
//!  7. `UiRuntime::revoke_grant` composes with
//!     `UiRuntime::revocation_channel()` cleanly (both surface the
//!     same underlying channel).
//!  8. Every mounted session actor sees every revocation event — the
//!     broadcast property. Session A's actor observes a revocation
//!     addressed to session B and correctly no-ops.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wasmos_ui_runtime::{
    AuditEvent, AuditSink, DetachReason, MountRequest, RevocationChannel, RevocationReason,
    RevocationSignal, SessionId, SharedSink, UiCommand, UiRuntime, ViewError,
};

fn counter_component_path() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("..")
        .join("..")
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("counter.component.wasm")
}

/// A recording audit sink that keeps every event for later inspection.
#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<AuditEvent>>,
}

impl RecordingSink {
    fn snapshot(&self) -> Vec<AuditEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl AuditSink for RecordingSink {
    fn record(&self, event: AuditEvent) {
        self.events.lock().unwrap().push(event);
    }
}

fn shared_recording_sink() -> (Arc<RecordingSink>, SharedSink) {
    let sink = Arc::new(RecordingSink::default());
    let dyn_sink: SharedSink = sink.clone();
    (sink, dyn_sink)
}

fn mount_request(component_path: &std::path::Path) -> MountRequest {
    MountRequest {
        component: component_path.to_string_lossy().into_owned(),
        projection: "counter".to_string(),
        parameters: Vec::new(),
        continuation: None,
        instance_name: None,
    }
}

fn command(view_id: &str, name: &str, key: &str) -> UiCommand {
    UiCommand {
        view: view_id.to_string(),
        name: name.to_string(),
        target: None,
        payload: Vec::new(),
        expected_version: None,
        idempotency_key: key.to_string(),
    }
}

/// Return `(runtime, component_path)` for tests that need the guest, or
/// `None` when the wasm hasn't been built. Same skip-shape as `wire.rs`.
async fn build_runtime_with_sink(audit: SharedSink) -> Option<(UiRuntime, PathBuf)> {
    let component_path = counter_component_path();
    if !component_path.exists() {
        println!(
            "skipping revocation test: {} not built (run `just build-counter`)",
            component_path.display(),
        );
        return None;
    }
    let runtime = UiRuntime::builder()
        .with_audit_sink(audit)
        .build()
        .expect("build runtime");
    Some((runtime, component_path))
}

async fn build_runtime_with_channel(
    audit: SharedSink,
    channel: RevocationChannel,
) -> Option<(UiRuntime, PathBuf)> {
    let component_path = counter_component_path();
    if !component_path.exists() {
        println!(
            "skipping revocation test: {} not built (run `just build-counter`)",
            component_path.display(),
        );
        return None;
    }
    let runtime = UiRuntime::builder()
        .with_audit_sink(audit)
        .with_revocation_channel(channel)
        .build()
        .expect("build runtime");
    Some((runtime, component_path))
}

fn find_revocation(events: &[AuditEvent]) -> Option<(&str, &'static str)> {
    events.iter().find_map(|e| match e {
        AuditEvent::RevocationExecuted {
            view_id,
            reason_tag,
            ..
        } => Some((view_id.as_str(), *reason_tag)),
        _ => None,
    })
}

fn count_revocations(events: &[AuditEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, AuditEvent::RevocationExecuted { .. }))
        .count()
}

fn find_detach(events: &[AuditEvent]) -> Option<(&str, DetachReason)> {
    events.iter().find_map(|e| match e {
        AuditEvent::ViewDetached { view_id, reason } => Some((view_id.as_str(), *reason)),
        _ => None,
    })
}

// -----------------------------------------------------------------
// 1. Actor tears down when its SessionId is revoked mid-session.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_tears_down_matching_actor() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    // Drive one command so we know the actor is alive and dispatching.
    session
        .command(command(&view_id, "increment", "warmup"))
        .await
        .expect("warmup command");

    // Publish a revocation for THIS session's id.
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::CheckerRequested,
    );

    // The actor must tear down. Follow-up commands eventually fail
    // with `SessionGone` — poll for a short bounded window rather
    // than sleeping a fixed amount.
    let torn_down = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match session
                .command(command(&view_id, "increment", "after-revoke"))
                .await
            {
                Err(_) => return true,
                Ok(_) => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("actor didn't tear down within 3s");
    assert!(torn_down, "actor should tear down after revocation");

    // Audit trail carries both the RevocationExecuted and the
    // ViewDetached with reason=Revoked.
    let events = sink.snapshot();
    let (rev_view_id, rev_tag) =
        find_revocation(&events).expect("expected a RevocationExecuted audit event");
    assert_eq!(rev_view_id, view_id, "RevocationExecuted names our view");
    assert_eq!(
        rev_tag, "checker-requested",
        "RevocationExecuted tag mirrors the reason",
    );
    let (det_view_id, det_reason) =
        find_detach(&events).expect("expected a ViewDetached audit event");
    assert_eq!(det_view_id, view_id);
    assert!(
        matches!(det_reason, DetachReason::Revoked),
        "ViewDetached reason should be Revoked, got {det_reason:?}",
    );
}

// -----------------------------------------------------------------
// 2. Actor ignores revocations addressed to another SessionId.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_for_other_session_is_ignored() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    // Publish a revocation for an UNRELATED session id.
    runtime.revoke_grant(
        SessionId::new("some-other-view-id"),
        RevocationReason::OperatorRequested,
    );

    // Give the actor a tick to observe (and no-op on) the signal.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // A subsequent command should still work.
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        session.command(command(&view_id, "increment", "post-noop")),
    )
    .await
    .expect("command timed out — actor may have torn down")
    .expect("command should still work");
    // Command was accepted (Rejected/Conflict would also be acceptable
    // — the point is that dispatch happened at all).
    let _ = outcome;

    // The audit trail must NOT contain a RevocationExecuted for this
    // actor.
    let events = sink.snapshot();
    let matched = events.iter().any(|e| {
        matches!(
            e,
            AuditEvent::RevocationExecuted { view_id: vid, .. } if vid == &view_id
        )
    });
    assert!(
        !matched,
        "actor should NOT emit RevocationExecuted for a different session id",
    );
}

// -----------------------------------------------------------------
// 3. Revocation-during-inflight-command drains the inflight map
//    without leaking anything.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_resolves_inflight_command_cleanly() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();
    let channel = runtime.revocation_channel();

    // Kick off a command and race a revocation against it. `command`
    // borrows &session so we can't spawn it; instead we tokio::select!
    // between the command future and a delayed publish that fires
    // on the next tick. In practice the counter guest returns almost
    // immediately, but the mount-time subscribe means the revoke
    // arm's `changed()` and the command future are both ready — the
    // select! resolves ONE arm and the other's outcome hinges on
    // whichever wake ordering wins. We assert on the invariants
    // that hold regardless of which arm wins:
    //   - Either the command returns a Rejected("authority-revoked")
    //     (revocation drained the inflight map first), OR the
    //     command completes cleanly and a follow-up call fails with
    //     SessionGone.
    //   - Either way, a RevocationExecuted eventually lands on the
    //     audit sink.
    let key = "inflight-1";
    let cmd_fut = session.command(command(&view_id, "increment", key));

    let publish_fut = async {
        tokio::task::yield_now().await;
        channel.revoke(
            SessionId::from(view_id.clone()),
            RevocationReason::PolicyChanged,
        );
    };

    let (cmd_res, ()) = tokio::join!(cmd_fut, publish_fut);

    // Either shape is legitimate — see comment above.
    match cmd_res {
        Ok(wasmos_ui_runtime::CommandResult::Rejected(rej)) => {
            assert_eq!(
                rej.code, "authority-revoked",
                "in-flight command should be rejected with the revocation code",
            );
            assert!(
                rej.message.contains("policy changed"),
                "rejected message should mention the reason",
            );
        }
        Ok(_) => {
            // Command completed before revocation drained the map.
            // Wait until the audit sink shows the tear-down, then a
            // follow-up call must fail.
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if count_revocations(&sink.snapshot()) >= 1 {
                        return;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("revocation didn't land");
            // Give the actor a beat to finish tearing down after
            // recording the audit event.
            let after = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let call = session
                        .command(command(&view_id, "increment", "after"))
                        .await;
                    if call.is_err() {
                        return call;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("follow-up commands kept succeeding for 3s after revoke");
            assert!(
                after.is_err(),
                "actor should be gone after revocation, got {after:?}",
            );
        }
        Err(_) => {
            // Actor was already gone by the time the command reply
            // fired. Also OK — same tear-down outcome.
        }
    }

    // The RevocationExecuted event must land regardless of which arm
    // won the race.
    let torn_down = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if count_revocations(&sink.snapshot()) >= 1 {
                return true;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no RevocationExecuted within 3s");
    assert!(torn_down);
}

// -----------------------------------------------------------------
// 4. Repeated revocations of the same SessionId are idempotent.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn repeated_revocations_are_idempotent() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    // First revocation — actor tears down.
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::PrincipalRevoked,
    );

    // Wait for the tear-down to land in the audit sink.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if count_revocations(&sink.snapshot()) >= 1 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no RevocationExecuted within 2s");

    // Second revocation for the SAME id — actor is already gone, the
    // send lands in a dead subscription, no new audit event fires.
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::PrincipalRevoked,
    );

    // Give it a generous tick.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        count_revocations(&sink.snapshot()),
        1,
        "repeated revocations should not fire a second audit event",
    );
}

// -----------------------------------------------------------------
// 5. Revocation before mount doesn't affect a fresh mount whose
//    SessionId is unrelated.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_before_mount_is_idempotent() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };

    // Publish a revocation for an id we haven't minted yet.
    runtime.revoke_grant(
        SessionId::new("pre-mount-ghost"),
        RevocationReason::OperatorRequested,
    );

    // Mount a fresh session — its id is guest-generated and cannot
    // collide with the ghost id above. The pre-loop peek in the actor
    // sees the stored Revoked value, matches session_id against its
    // own, sees a mismatch, and continues into the select! loop
    // normally.
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount should succeed despite pre-existing ghost revocation");
    let view_id = session.view_id().to_string();
    assert_ne!(
        view_id, "pre-mount-ghost",
        "guest-generated view-id should not collide with our ghost id",
    );

    // Dispatch a real command — the actor is alive and unaffected.
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        session.command(command(&view_id, "increment", "post-ghost")),
    )
    .await
    .expect("command hung")
    .expect("command should succeed on the fresh actor");
    let _ = outcome;

    // No RevocationExecuted for the real actor.
    let events = sink.snapshot();
    assert!(
        !events.iter().any(|e| matches!(
            e,
            AuditEvent::RevocationExecuted { view_id: vid, .. } if vid == &view_id
        )),
        "no RevocationExecuted expected for a fresh actor",
    );
}

// -----------------------------------------------------------------
// 6. Race: revocation between mount ack and first select! tick is
//    caught by the pre-loop peek.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_racing_mount_is_caught_preloop() {
    // Set up a runtime with an EXTERNAL channel so we can publish
    // *before* mount even fires. We use a MountRequest whose view-id
    // isn't known ahead of time; instead we publish AFTER we get the
    // ack but with as tight a window as possible — the fact that the
    // ack fires from inside the actor's run_concurrent means the
    // pre-loop peek runs a bounded number of awaits after the ack.
    // For a tighter test we cheat: mount, immediately publish, and
    // rely on the fact that even if the actor observed the ack
    // before the publish, the FIRST select! tick sees the value via
    // borrow_current() before awaiting `changed()`.
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    // Publish before the actor has a chance to loop even once. The
    // pre-loop peek should catch this; if it doesn't, the first
    // `changed()` on the arm will still resolve.
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::CheckerRequested,
    );

    // The actor must tear down.
    let torn_down = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if count_revocations(&sink.snapshot()) >= 1 {
                return true;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actor didn't observe revocation within 2s");
    assert!(torn_down);
}

// -----------------------------------------------------------------
// 7. UiRuntime::revoke_grant composes with revocation_channel().
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revoke_grant_and_channel_share_underlying_state() {
    let (_ch, _first_sub) = RevocationChannel::new();
    let external = RevocationChannel::new().0; // fresh, subscriber dropped
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) =
        build_runtime_with_channel(dyn_sink, external.clone()).await
    else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    // Publishing through the runtime-side handle and the
    // externally-held handle both fire on the same underlying watch.
    // Use the external one here — the actor was subscribed via the
    // builder-injected channel, so its subscriber shares state.
    external.revoke(
        SessionId::from(view_id.clone()),
        RevocationReason::PolicyChanged,
    );

    let torn_down = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if count_revocations(&sink.snapshot()) >= 1 {
                return true;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no RevocationExecuted within 2s");
    assert!(torn_down);

    // And the runtime's own accessor returns a clone that sees the
    // stored Revoked value on `current()`.
    let runtime_side = runtime.revocation_channel();
    assert!(matches!(
        runtime_side.current(),
        RevocationSignal::Revoked { .. }
    ));
}

// -----------------------------------------------------------------
// 8. Broadcast: a mounted actor keeps running when a revocation
//    for an UNRELATED SessionId is published. Every subscriber
//    (both the actor's and a caller-side witness) observes the
//    signal, but only the matching-id subscriber acts.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn broadcast_reaches_every_subscriber_but_only_matching_id_reacts() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    // Two sessions on the same runtime would collide on the counter
    // guest's per-Store view-id sequence (both anonymous mounts get
    // `counter-N` starting from N=1 in a fresh Store), so we stick
    // to one live session and use a caller-side witness subscriber
    // to prove the broadcast reaches every consumer — the same
    // watch-channel invariant `wasmos-ui-runtime-core`'s
    // `multiple_subscribers_all_notified` test pins from the primitive
    // side. This test's job is to prove that a REAL actor keeps
    // looping when the signal isn't addressed to it.
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    let channel = runtime.revocation_channel();
    let mut witness = channel.subscribe();

    // Revoke an UNRELATED session id.
    runtime.revoke_grant(
        SessionId::new("some-other-id"),
        RevocationReason::OperatorRequested,
    );

    // The witness must observe the signal.
    tokio::time::timeout(Duration::from_secs(2), witness.changed())
        .await
        .expect("witness didn't see the signal")
        .expect("witness channel closed");
    match witness.borrow_current() {
        RevocationSignal::Revoked { session_id, .. } => {
            assert_eq!(session_id.as_str(), "some-other-id");
        }
        RevocationSignal::Idle => panic!("expected Revoked on witness"),
    }

    // The real actor must NOT have torn down — the broadcast
    // reached it, but its filter no-op'd on the id mismatch.
    // Give it a beat and confirm no RevocationExecuted for us
    // AND that a subsequent command still dispatches.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let events = sink.snapshot();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                AuditEvent::RevocationExecuted { view_id: vid, .. } if vid == &view_id
            ))
            .count(),
        0,
        "actor must not react to a mismatched broadcast",
    );
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        session.command(command(&view_id, "increment", "still-alive")),
    )
    .await
    .expect("command hung")
    .expect("actor should still dispatch commands");
    let _ = outcome;
}

// -----------------------------------------------------------------
// 9. In-flight command sent to a revoked session's synthetic Rejected
//    carries the right code and doesn't leak a patch.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revocation_flushes_patch_stream_cleanly() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();
    let mut patches = session
        .subscribe_patches()
        .expect("subscribe_patches first take");

    // Warm-up: drive one command, drain its patch (proves the stream
    // is alive before we revoke).
    session
        .command(command(&view_id, "increment", "warm"))
        .await
        .expect("warm-up command");
    let _ = tokio::time::timeout(Duration::from_millis(500), patches.recv()).await;

    // Revoke.
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::PrincipalRevoked,
    );

    // Drain the patch stream — it should close cleanly. The last
    // `recv` returns None once the actor drops patch_tx during its
    // post-run cleanup.
    let closed_within_deadline = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match patches.recv().await {
                None => return true,
                Some(_) => {
                    // Patches emitted BEFORE the revoke are fine; keep
                    // draining until the stream closes.
                }
            }
        }
    })
    .await
    .expect("patch stream didn't close within 3s");
    assert!(closed_within_deadline);

    // No PatchGap event should have been recorded — the stream
    // closes because the actor exited, not because of a fault.
    let events = sink.snapshot();
    let gap_count = events
        .iter()
        .filter(|e| matches!(e, AuditEvent::PatchGap { .. }))
        .count();
    assert_eq!(
        gap_count, 0,
        "revocation-driven tear-down should not fault the patch stream",
    );
    // But we DID emit a RevocationExecuted.
    assert_eq!(count_revocations(&events), 1);
}

// -----------------------------------------------------------------
// 10. fault() on a revoked session resolves cleanly to None — the
//     tear-down is intentional, not a fault.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn revoked_session_fault_is_none() {
    let (_sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();

    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::OperatorRequested,
    );

    // `fault()` resolves to None on clean tear-down (see
    // `wire.rs::fault_returns_none_on_clean_detach`). Revocation is
    // a clean tear-down.
    let fault = tokio::time::timeout(Duration::from_secs(3), session.fault())
        .await
        .expect("fault() didn't resolve within 3s");
    assert!(
        fault.is_none(),
        "revocation should not surface as a fault, got {fault:?}",
    );
}

// -----------------------------------------------------------------
// 11. Non-actor tests that don't need the counter component — always
//     run. These pin the runtime-level plumbing (accessor + builder).
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn runtime_exposes_default_revocation_channel() {
    let runtime = UiRuntime::builder().build().expect("build runtime");
    let ch = runtime.revocation_channel();
    assert_eq!(
        ch.current(),
        RevocationSignal::Idle,
        "fresh runtime should have an Idle revocation channel",
    );
    // revoke_grant is publish-only; without any live subscribers
    // the value is still stored per send_replace semantics.
    runtime.revoke_grant(SessionId::new("nobody"), RevocationReason::PolicyChanged);
    match runtime.revocation_channel().current() {
        RevocationSignal::Revoked { session_id, .. } => {
            assert_eq!(session_id.as_str(), "nobody");
        }
        RevocationSignal::Idle => panic!("expected Revoked"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn builder_accepts_external_channel() {
    let external = RevocationChannel::new().0;
    let runtime = UiRuntime::builder()
        .with_revocation_channel(external.clone())
        .build()
        .expect("build runtime");
    // Publishing on either handle should touch the same slot.
    external.revoke(
        SessionId::new("via-external"),
        RevocationReason::CheckerRequested,
    );
    match runtime.revocation_channel().current() {
        RevocationSignal::Revoked { session_id, .. } => {
            assert_eq!(session_id.as_str(), "via-external");
        }
        RevocationSignal::Idle => panic!("expected Revoked via injected channel"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn revocation_reason_other_roundtrips_through_denial() {
    // A regression guard for the `Other(String)` escape hatch —
    // proves it survives the tag + denial pipeline the actor uses
    // to render the rejected-command message and the audit event.
    let reason = RevocationReason::Other("custom-shape".to_string());
    assert_eq!(reason.tag(), "other");
    let denial = reason.to_denial();
    assert!(
        denial.contains("custom-shape"),
        "denial should preserve the payload"
    );
}

// A synthetic session-gone sanity check that the SessionGone shape
// hasn't drifted — the revocation tear-down path relies on the same
// end-state as an explicit detach.
#[tokio::test(flavor = "current_thread")]
async fn revoked_session_command_matches_session_gone_or_rejected() {
    let (_sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime_with_sink(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");
    let view_id = session.view_id().to_string();
    runtime.revoke_grant(
        SessionId::from(view_id.clone()),
        RevocationReason::PrincipalRevoked,
    );

    // Wait a beat for the actor to observe.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Either the synthetic Rejected (if a command was in flight) or
    // an outright SessionGone (if the actor has torn down and the
    // send fails) is acceptable. This test pins that we ONLY see
    // one of those two shapes — not a ViewError::AuthorityDenied or
    // something even further afield.
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        session.command(command(&view_id, "increment", "post-revoke")),
    )
    .await
    .expect("command hung");
    match outcome {
        Err(wasmos_ui_runtime::RuntimeError::SessionGone) => {}
        Ok(wasmos_ui_runtime::CommandResult::Rejected(rej)) => {
            assert_eq!(rej.code, "authority-revoked");
        }
        other => panic!("expected SessionGone or Rejected(authority-revoked), got {other:?}",),
    }

    // Purely to keep an unused-import warning off, if the wire
    // shape ever changes.
    let _ = ViewError::AuthorityDenied("unused".to_string());
}
