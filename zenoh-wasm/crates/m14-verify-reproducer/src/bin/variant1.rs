// Milestone 14-verify Variant 1 — bare tokio, plain Runtime::block_on.
//
// The question this reproducer answers:
//
//   Under `Runtime::block_on(fut1)` on wasip2 no-threads, where fut1
//   `tokio::spawn(fut2)` and fut2 has `sleep(500ms)`, does the sleep fire at
//   ~500ms (proving wasip2 CAN cross-thread unpark) or does it wait for the
//   outer body's sleep(3000ms) to complete (proving wasip2 CANNOT
//   cross-thread unpark — M13 doc's H6 hypothesis)?
//
// Expected outcomes:
//   marker@~500ms + outer@~3000ms   → H6 REFUTED (cross-thread unpark works)
//   marker@~3000ms (same as outer)  → H6 CONFIRMED (no cross-thread unpark)
//   marker never fires              → even worse; investigate

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

fn main() {
    // current-thread runtime — matches ZRuntime::Application on wasip2
    // no-threads. `Runtime::new()` also builds a current-thread runtime
    // on targets without `rt-multi-thread`; being explicit removes any
    // doubt.
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();
    eprintln!("[variant1] start t=0ms");
    rt.block_on(async move {
        // Spawn the marker task BEFORE the outer sleep starts. The
        // spawn queues onto the current-thread runtime's task set; it
        // will not be polled until the outer future yields (i.e. hits
        // its own sleep and returns Pending).
        tokio::spawn(async move {
            eprintln!("[variant1] marker POLLED-FIRST t={:?}", start.elapsed());
            sleep(Duration::from_millis(500)).await;
            eprintln!("[variant1] marker FIRED t={:?}", start.elapsed());
        });
        eprintln!(
            "[variant1] outer sleep(3000ms) START t={:?}",
            start.elapsed()
        );
        sleep(Duration::from_millis(3000)).await;
        eprintln!("[variant1] outer sleep DONE t={:?}", start.elapsed());
    });
    eprintln!("[variant1] block_on returned t={:?}", start.elapsed());
}
