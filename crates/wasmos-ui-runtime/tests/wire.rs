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
    AuditEvent, AuditSink, MountRequest, SharedSink, UiCommand, UiRuntime,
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
