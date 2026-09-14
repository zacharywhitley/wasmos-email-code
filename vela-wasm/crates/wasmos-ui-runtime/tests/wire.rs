//! Integration tests for `wasmos-ui-runtime`'s browser-facing wire.
//!
//! We drive the counter guest component the same way a Node consumer
//! would: build a `UiRuntime`, mount, exercise the surface, assert
//! observable state (patch stream, fault future, cancel outcome,
//! audit sink).
//!
//! Precondition: `just build-counter` has produced
//! `target/wasm32-unknown-unknown/release/counter.component.wasm`.
//! The tests skip themselves (via `println!` + early return) if the
//! file is missing so `cargo test --workspace` still succeeds on a
//! fresh checkout that hasn't run the wasm build.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wasmos_ui_runtime::{
    AuditEvent, AuditSink, MountRequest, SharedSink, UiCommand, UiRuntime, ViewError,
};

fn counter_component_path() -> PathBuf {
    // Test runs from crates/wasmos-ui-runtime; workspace root is two
    // levels up.
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("..")
        .join("..")
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("counter.component.wasm")
}

fn fault_injection_component_path() -> PathBuf {
    // Sibling to counter.component.wasm; built by
    // `just build-fault-injection-test`.
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("..")
        .join("..")
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("fault-injection-test.component.wasm")
}

/// A recording audit sink that keeps every event for later inspection.
#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<AuditEvent>>,
}

impl RecordingSink {
    fn take(&self) -> Vec<AuditEvent> {
        self.events.lock().unwrap().drain(..).collect()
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

async fn build_runtime(audit: SharedSink) -> Option<(UiRuntime, PathBuf)> {
    let component_path = counter_component_path();
    if !component_path.exists() {
        println!(
            "skipping wire test: {} not built (run `just build-counter`)",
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

// --------------------------------------------------------------------
// cancel
// --------------------------------------------------------------------

/// Baseline: cancelling an idempotency-key that never mapped to an
/// in-flight command returns `false` (NoMatch) — and doesn't hang.
#[tokio::test(flavor = "current_thread")]
async fn cancel_unknown_key_returns_false() {
    let (_sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");

    let observed = tokio::time::timeout(
        Duration::from_secs(2),
        session.cancel("never-issued"),
    )
    .await
    .expect("cancel didn't hang")
    .expect("cancel didn't error");
    assert!(!observed, "cancel of unknown key should return false");
}

/// Cancelling after a command has already completed is a legal no-op
/// (NoMatch) — the actor removes the reply from `inflight` as it
/// resolves, so the follow-up cancel finds nothing to do.
#[tokio::test(flavor = "current_thread")]
async fn cancel_after_completion_is_noop() {
    let (sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");

    let key = "cnt-1".to_string();
    let _outcome = session
        .command(command(&session.view_id().to_string(), "increment", &key))
        .await
        .expect("command");

    let observed = session.cancel(key.clone()).await.expect("cancel");
    assert!(!observed, "cancel after completion should return false");

    // The audit trail should contain the CommandAccepted for the
    // increment; it should NOT contain a CommandCancelled — the
    // NoMatch path skips the audit event.
    let events = sink.take();
    let has_accepted = events
        .iter()
        .any(|e| matches!(e, AuditEvent::CommandAccepted { .. }));
    let has_cancelled = events
        .iter()
        .any(|e| matches!(e, AuditEvent::CommandCancelled { .. }));
    assert!(has_accepted, "expected CommandAccepted in {events:?}");
    assert!(
        !has_cancelled,
        "expected no CommandCancelled for NoMatch path in {events:?}",
    );
}

// --------------------------------------------------------------------
// fault
// --------------------------------------------------------------------

/// Fault future on a clean-tear-down session resolves to `None` —
/// the actor drops fault_tx without publishing, so `changed()` errors
/// and we fall through to the last-value borrow (still `None`).
#[tokio::test(flavor = "current_thread")]
async fn fault_returns_none_on_clean_detach() {
    let (_sink, dyn_sink) = shared_recording_sink();
    let Some((runtime, component_path)) = build_runtime(dyn_sink).await else {
        return;
    };
    let session = runtime
        .mount(mount_request(&component_path))
        .await
        .expect("mount");

    // Drive one command to prove the session is functional, then
    // detach. `fault()` should resolve to None once the actor exits.
    let _ = session
        .command(command(&session.view_id().to_string(), "increment", "k"))
        .await
        .expect("command");
    session.detach().await;

    let fault = tokio::time::timeout(Duration::from_secs(2), session.fault())
        .await
        .expect("fault() shouldn't hang");
    assert!(fault.is_none(), "clean detach should yield fault() == None");
}

// --------------------------------------------------------------------
// fault-injection: guest traps AFTER emitting one legitimate patch.
// --------------------------------------------------------------------
//
// Drives the `wasmos-fault-injection-test-component` guest. Its
// `panic-mid-patch` projection's `trigger-panic` command writes one
// `PatchSet` via `writer.write(...).await`, then `panic!()`s on the
// continuation. In wasm the panic lowers to `unreachable`, which
// surfaces to `store.run_concurrent` as an error. The session actor's
// post-run cleanup materialises that into `ViewError::Internal(...)`,
// publishes it via the fault watch channel BEFORE dropping the
// patch-side sender, and records `AuditEvent::PatchStreamFaulted`.
//
// The test asserts every hop of that chain so a future refactor of
// the actor's fault-visibility ordering fails loudly here rather than
// silently on the SDK side.

/// Full contract for a mid-stream guest fault:
///   (a) the first legitimate patch arrives before the trap fires;
///   (b) `session.fault().await` resolves to `Some(Internal(_))`;
///   (c) `patch_rx.recv().await` returns `None` (stream closed);
///   (d) at least one `PatchStreamFaulted` event landed on the audit
///       sink (either the actor's post-run "internal" record or the
///       consumer's own record, depending on which side observed the
///       fault first — both are valid outcomes).
#[tokio::test(flavor = "current_thread")]
async fn fault_after_first_patch_surfaces_internal_error() {
    let component_path = fault_injection_component_path();
    if !component_path.exists() {
        println!(
            "skipping fault-injection wire test: {} not built (run `just build-fault-injection-test`)",
            component_path.display(),
        );
        return;
    }
    let (sink, dyn_sink) = shared_recording_sink();
    let runtime = UiRuntime::builder()
        .with_audit_sink(dyn_sink)
        .build()
        .expect("build runtime");

    let session = runtime
        .mount(MountRequest {
            component: component_path.to_string_lossy().into_owned(),
            projection: "panic-mid-patch".to_string(),
            parameters: Vec::new(),
            continuation: None,
            instance_name: None,
        })
        .await
        .expect("mount fault-injection guest");

    let mut patches = session
        .subscribe_patches()
        .expect("subscribe_patches: first take should succeed");

    // Kick the guest — this command panics on the continuation after
    // the first patch's write. `session.command(...)` borrows `&session`,
    // so we can't `tokio::spawn` the returned future (not `'static`).
    // Race it inline against `patches.recv()` via `tokio::select!` —
    // biased so that if a patch is already sitting on the channel we
    // observe it before polling the command future's inevitable
    // `SessionGone` return. Nested in a scope so `cmd_fut` is dropped
    // (releasing its `&session` borrow) before the later `session.fault()`.
    let view_id = session.view_id().to_string();
    let first_patch = {
        let cmd_fut = session.command(command(&view_id, "trigger-panic", "panic-1"));
        tokio::pin!(cmd_fut);
        // (a) First patch should land before the trap fires. Generous
        // timeout — the runtime boots wasmtime, instantiates the
        // component, drives mount + subscribe + command + one stream
        // write on a single-threaded tokio runtime.
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                biased;
                p = patches.recv() => p,
                res = &mut cmd_fut => {
                    // Command returned before any patch arrived. Give
                    // the patch channel one last chance to drain in
                    // case both fire in the same wake.
                    if let Ok(Some(patch)) = tokio::time::timeout(
                        Duration::from_millis(100), patches.recv(),
                    ).await {
                        Some(patch)
                    } else {
                        panic!(
                            "command returned before first patch (got {res:?}); \
                             expected the legitimate first patch to arrive first",
                        );
                    }
                }
            }
        })
        .await
        .expect("first patch didn't arrive within 5s")
        .expect("first patch was None — actor closed before writing")
    };
    assert_eq!(
        first_patch.from_version, 0,
        "expected legitimate first patch at from_version=0, got {first_patch:?}",
    );
    assert_eq!(
        first_patch.to_version, 1,
        "expected first patch to_version=1, got {first_patch:?}",
    );

    // (b) fault() should resolve to Some(Internal(_)) — the trap
    // becomes a run_concurrent error, which the actor materialises
    // into ViewError::Internal in its post-run cleanup.
    let fault = tokio::time::timeout(Duration::from_secs(5), session.fault())
        .await
        .expect("fault() didn't resolve within 5s");
    match fault {
        Some(ViewError::Internal(msg)) => {
            assert!(
                !msg.is_empty(),
                "internal fault should carry a diagnostic string",
            );
        }
        other => panic!("expected fault() == Some(Internal(_)), got {other:?}"),
    }

    // (c) patch_rx should now return None — the actor drops patch_tx
    // AFTER publishing the fault, so a caller draining the stream
    // sees end-of-stream once fault() has resolved.
    let next = tokio::time::timeout(Duration::from_secs(2), patches.recv())
        .await
        .expect("patch_rx.recv() didn't resolve within 2s");
    assert!(
        next.is_none(),
        "expected patch stream to be closed after fault, got {next:?}",
    );

    // (d) The audit sink should have recorded at least one
    // PatchStreamFaulted event. Two records are legitimate — the
    // PatchConsumer notices "receiver dropped" on the send side and
    // the actor's post-run cleanup synthesises an "internal" record
    // from the wasmtime error. Assert on presence, not count, so the
    // test doesn't flake on which side observed the fault first.
    let events = sink.take();
    let faulted_count = events
        .iter()
        .filter(|e| matches!(e, AuditEvent::PatchStreamFaulted { .. }))
        .count();
    assert!(
        faulted_count >= 1,
        "expected at least one PatchStreamFaulted event in {events:?}",
    );
}
