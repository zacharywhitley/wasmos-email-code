// Milestone 14-verify Variant 5 — stranded-task-across-cycles.
//
// This closes the last remaining gap versus the M13 setup: on wasip2's
// current-thread runtime, background tasks spawned during a `block_on`
// cycle are STRANDED when block_on returns (no worker thread exists to
// poll them). The next `block_on` call re-enters the same runtime,
// which now has:
//   - A pre-existing task set with future-registered timer wheel entries
//     from the stranded background tasks.
//   - The outer future's own new sleep deadline.
//   - Potentially a newly-spawned marker.
//
// The M13 observation was: put #0's drive() marker fires 10s LATE (during
// put #0's 10s block_on cycle) but put #1's fires on time. If Variant 5
// reproduces "cycle #1 marker fires late while a stranded task from
// cycle #0's spawn is still pending", we have a bare-tokio reproducer
// for the M13 root cause and H6 requires a more specific formulation.
// If Variant 5 also shows both cycles firing on time, the M13 bug must
// live in one of: (a) the orphan Sleep from Session.open under
// futures_executor::block_on, (b) the ZRuntime::spawn / handover path,
// or (c) the interaction with real WASI async (JSPI/websocket).
//
// Setup: cycle #0 spawns a task that awaits a 60s sleep (won't fire during
// this test) — it strands when block_on returns. Cycle #1 spawns a 500ms
// marker and awaits a 1500ms outer sleep. The stranded 60s wheel entry
// should NOT block cycle #1's 500ms marker if bare tokio's min-deadline
// computation is correct.

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

fn main() {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();

    eprintln!("[variant5] cycle #0 START t={:?}", start.elapsed());
    rt.block_on(async move {
        // Strand a task that registers a 60s sleep. When this block_on
        // returns, the task is still Pending in the runtime; the 60s
        // wheel entry is still live.
        tokio::spawn(async move {
            eprintln!("[variant5] stranded task registers sleep(60s)");
            sleep(Duration::from_secs(60)).await;
            eprintln!("[variant5] stranded task FIRED (should never happen)");
        });
        // Also give the stranded task a chance to be polled at least
        // once (so its sleep IS registered in the wheel).
        sleep(Duration::from_millis(100)).await;
        eprintln!("[variant5] cycle #0 outer DONE t={:?}", start.elapsed());
    });
    eprintln!("[variant5] cycle #0 BLOCK_ON returned t={:?}", start.elapsed());

    eprintln!("[variant5] cycle #1 START t={:?}", start.elapsed());
    rt.block_on(async move {
        tokio::spawn(async move {
            eprintln!(
                "[variant5] cycle #1 marker POLLED-FIRST t={:?}",
                start.elapsed()
            );
            sleep(Duration::from_millis(500)).await;
            eprintln!(
                "[variant5] cycle #1 marker FIRED t={:?}",
                start.elapsed()
            );
        });
        sleep(Duration::from_millis(1500)).await;
        eprintln!("[variant5] cycle #1 outer DONE t={:?}", start.elapsed());
    });
    eprintln!("[variant5] all cycles complete t={:?}", start.elapsed());
}
