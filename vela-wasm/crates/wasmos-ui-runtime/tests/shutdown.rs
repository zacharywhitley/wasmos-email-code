//! Regression tests for `UiRuntime::shutdown()`.
//!
//! The sweeper is a `tokio::spawn`ed task with a `loop { ticker.tick()
//! .await; ... }`. Dropping its `JoinHandle` *detaches* the task
//! instead of aborting it, so before the shutdown signal was wired
//! up, `shutdown()` would return while the sweeper kept ticking until
//! the tokio runtime itself was torn down. These tests pin the fix:
//! after `shutdown()` returns, the sweeper task is definitely gone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wasmos_ui_runtime::{
    AuditEvent, AuditSink, MountRequest, SharedSink, UiRuntime,
};

/// A recording audit sink that keeps every event for later inspection.
#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<AuditEvent>>,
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

/// Bare-runtime path — no wasm component required, so this always runs
/// in CI. Build a runtime, call `shutdown()`, assert the sweeper task
/// reports finished. Without the shutdown signal, the sweeper's
/// infinite loop would still be scheduled and `sweeper_is_finished()`
/// would return `false`.
#[tokio::test(flavor = "current_thread")]
async fn shutdown_stops_the_sweeper_task() {
    let (_sink, dyn_sink) = shared_recording_sink();
    let runtime = UiRuntime::builder()
        .with_audit_sink(dyn_sink)
        .build()
        .expect("build runtime");

    // Precondition: sweeper is running.
    assert!(
        !runtime.sweeper_is_finished(),
        "sweeper should be running before shutdown",
    );

    // Should complete well within the shutdown's own 100ms grace + the
    // outer 1s ceiling; if it hangs there's a deadlock in the shutdown
    // path (session drain vs. sweeper signal ordering).
    tokio::time::timeout(Duration::from_secs(1), runtime.shutdown())
        .await
        .expect("shutdown didn't complete within 1s")
        .expect("shutdown returned error");

    assert!(
        runtime.sweeper_is_finished(),
        "sweeper task should be finished after shutdown() returns",
    );
}

/// End-to-end shape from the task description: mount a session, detach
/// it, call shutdown, verify the sweeper is done. Requires the counter
/// component so we skip on a fresh checkout the same way wire.rs does.
#[tokio::test(flavor = "current_thread")]
async fn shutdown_after_mount_and_detach_stops_the_sweeper() {
    let component_path = counter_component_path();
    if !component_path.exists() {
        println!(
            "skipping shutdown wire test: {} not built (run `just build-counter`)",
            component_path.display(),
        );
        return;
    }
    let (_sink, dyn_sink) = shared_recording_sink();
    let runtime = UiRuntime::builder()
        .with_audit_sink(dyn_sink)
        .build()
        .expect("build runtime");

    let session = runtime
        .mount(MountRequest {
            component: component_path.to_string_lossy().into_owned(),
            projection: "counter".to_string(),
            parameters: Vec::new(),
            continuation: None,
            instance_name: None,
        })
        .await
        .expect("mount");
    session.detach().await;

    assert!(
        !runtime.sweeper_is_finished(),
        "sweeper should still be running after detach, before shutdown",
    );

    tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
        .await
        .expect("shutdown didn't complete within 2s")
        .expect("shutdown returned error");

    assert!(
        runtime.sweeper_is_finished(),
        "sweeper task should be finished after shutdown() returns",
    );
}
