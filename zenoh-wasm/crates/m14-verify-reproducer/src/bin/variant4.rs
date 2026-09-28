// Milestone 14-verify Variant 4 — sequential Runtime::block_on cycles.
//
// The claim tested: on wasip2 no-threads, does a second `Runtime::block_on`
// on the SAME runtime handle behave identically to the first? M13's traces
// show markers spawned during put #0's drive fire 10s late, but markers
// spawned during put #1's drive fire on time. If the current-thread
// scheduler's park deadline is correctly recomputed each time
// `Runtime::block_on` is re-entered on the SAME runtime, we should see
// both drive() cycles hit their marker deadlines on time.
//
// If this variant shows the second cycle's marker firing on time but the
// first cycle firing 10s late (impossible without an orphan planted
// externally), we have a specific reproducer for the ordering bug. If both
// fire on time (expected), then the M13 behaviour needs an EXTERNAL orphan
// wheel entry to reproduce — which points back at Session.open's use of
// futures_executor::block_on as the actual root cause.

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

fn main() {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();
    for cycle in 0..3 {
        eprintln!(
            "[variant4] cycle #{} START t={:?}",
            cycle,
            start.elapsed()
        );
        rt.block_on(async move {
            tokio::spawn(async move {
                eprintln!(
                    "[variant4] cycle #{} marker POLLED-FIRST t={:?}",
                    cycle,
                    start.elapsed()
                );
                sleep(Duration::from_millis(500)).await;
                eprintln!(
                    "[variant4] cycle #{} marker FIRED t={:?}",
                    cycle,
                    start.elapsed()
                );
            });
            sleep(Duration::from_millis(1500)).await;
            eprintln!(
                "[variant4] cycle #{} outer DONE t={:?}",
                cycle,
                start.elapsed()
            );
        });
    }
    eprintln!("[variant4] all cycles complete t={:?}", start.elapsed());
}
