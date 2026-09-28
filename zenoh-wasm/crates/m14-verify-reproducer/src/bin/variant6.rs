// Milestone 14-verify Variant 6 — cross-runtime timer misregistration.
//
// Test: spawn a marker task onto Runtime A's Handle, then drive Runtime B's
// block_on. If the marker's `tokio::time::sleep(500ms)` registers its wheel
// entry against A's time driver but the caller expects B's park to notice
// it, the marker will never fire during B's block_on — because B's
// park_timeout only consults B's wheel.
//
// This is the leading candidate NEW hypothesis for M13's marker-fires-late
// symptom: patch 0022 handover queues background tasks onto ZRuntime::
// Application, but those tasks may have been CONSTRUCTED on ZRuntime::Net's
// Handle. If tokio::time::sleep captures its Handle at construction time
// (not spawn time), the sleep's wheel entry lands in Net's driver, not
// Application's — and Application's block_on parks blind to it.
//
// Method: build two current-thread runtimes A and B. From A's runtime
// context, spawn a task on B that constructs `tokio::time::sleep(500ms)`.
// The task's Future body will use `Handle::current()` at first-poll time to
// register the sleep — which depends on which runtime's block_on drives it.
// Then drive B.block_on(sleep(3s)) — the marker's `sleep(500ms).await`
// should be registered against B (because that's the polling runtime at
// first-poll time), and fire at ~500ms into B's cycle.

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

fn main() {
    let rt_a = Builder::new_current_thread().enable_all().build().unwrap();
    let rt_b = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();

    // Get handle to B.
    let handle_b = rt_b.handle().clone();

    // From A's runtime context, spawn a task ONTO B's runtime.
    rt_a.block_on(async {
        // Enter B's context to spawn on B.
        let _guard = handle_b.enter();
        handle_b.spawn(async move {
            eprintln!(
                "[variant6] cross-spawned marker POLLED-FIRST t={:?}",
                start.elapsed()
            );
            sleep(Duration::from_millis(500)).await;
            eprintln!(
                "[variant6] cross-spawned marker FIRED t={:?}",
                start.elapsed()
            );
        });
        eprintln!(
            "[variant6] task spawned onto B from A t={:?}",
            start.elapsed()
        );
    });

    eprintln!("[variant6] entering B.block_on t={:?}", start.elapsed());
    rt_b.block_on(async {
        eprintln!("[variant6] B outer sleep(3000ms) START t={:?}", start.elapsed());
        sleep(Duration::from_millis(3000)).await;
        eprintln!("[variant6] B outer sleep DONE t={:?}", start.elapsed());
    });
    eprintln!("[variant6] all done t={:?}", start.elapsed());
}
