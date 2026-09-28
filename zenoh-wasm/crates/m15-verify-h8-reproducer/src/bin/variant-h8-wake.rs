// Milestone 15-verify-wake — empirical test of the "wake injection"
// fix candidate (docs/milestone-15-verify-h8.md §"Fix candidates"
// option 3) before committing to the M15 implementation shape.
//
// H8 was CONFIRMED by variant-h8: a single WebAssembly.Suspending host
// import held for 5 s from inside Runtime::block_on prevents tokio's
// timer wheel from firing a 500 ms marker registered before the
// suspension. The wheel is correctly-advancing-but-unpolled; scheduler
// resumption at recv-return time is what unsticks the marker.
//
// The wake-injection fix says: JS host periodically resolves the
// suspending Promise as a "wake sentinel" so the guest re-enters the
// tokio scheduler mid-wait, giving the wheel CPU time to poll pending
// timers. Guest discards the sentinel and re-awaits.
//
// Key empirical question: does the sentinel actually give the tokio
// scheduler time to poll the wheel BEFORE the guest re-enters the next
// JSPI suspend? Or does the immediate re-suspend (after discarding the
// sentinel) prevent the wheel from being polled at all?
//
// Expected outcomes (marker deadline is 500ms; WAKE_INTERVAL_MS is
// 800ms on the host side; real message arrives at 5000ms):
//
//   FIX WORKS: marker fires at ~800ms (during the first wake window),
//              followed by 5 sentinel returns before the real payload.
//   FIX FAILS: marker still fires at ~5000ms (right at real recv).

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

#[cfg(target_arch = "wasm32")]
mod host_import {
    // reproducer-wake world imports fake:host/waking-io only.
    wit_bindgen::generate!({
        world: "reproducer-wake",
        path: "wit/",
    });

    pub fn recv_with_wake(delay_ms: u32) -> u32 {
        fake::host::waking_io::recv_with_wake(delay_ms)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod host_import {
    /// Native control stub. Same rationale as variant-h8's native
    /// stub — blocks the current thread; single-threaded tokio can't
    /// poll while it does. This variant has no equivalent wake
    /// behaviour on native, so it just returns the real payload
    /// immediately.
    pub fn recv_with_wake(delay_ms: u32) -> u32 {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms as u64));
        42
    }
}

fn main() {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();
    eprintln!("[h8-wake] start t=0ms");
    rt.block_on(async move {
        // Same marker task as variant-h8. Deadline 500ms; without the
        // wake-injection fix, this fires at ~5000ms (host's real
        // deadline). With the fix it should fire at ~800ms (first wake
        // window after the deadline).
        tokio::spawn(async move {
            eprintln!("[h8-wake] marker POLLED-FIRST t={:?}", start.elapsed());
            sleep(Duration::from_millis(500)).await;
            eprintln!("[h8-wake] marker FIRED t={:?}", start.elapsed());
        });

        // Yield so marker registers its 500ms wheel entry before we
        // enter the first suspending recv-with-wake call.
        sleep(Duration::from_millis(50)).await;
        eprintln!(
            "[h8-wake] entering recv-with-wake loop at t={:?}",
            start.elapsed()
        );

        // The polling loop. Each iteration is a fresh JSPI suspension.
        // Between iterations, the tokio scheduler regains the wasm
        // task stack for a brief window — that window is where the
        // marker's wheel entry gets polled (if the fix works).
        // Envvar-toggled `yield_now` between iterations. Without a
        // yield, the loop body has NO Rust-level `.await` point — the
        // JSPI suspend/resume happens invisibly under the synchronous
        // WIT call and tokio's scheduler is never re-entered, so the
        // wheel is never polled. With `yield_now().await`, the task
        // returns Pending once between iterations, giving the scheduler
        // a bookkeeping window in which pending timers can fire.
        //
        // Toggle via `WAKE_YIELD=1` in the driver env (wasip2 exposes
        // process env through preview2-shim); default off — tests the
        // naïve interpretation of Option 3.
        let yield_between: bool = std::env::var("WAKE_YIELD")
            .map(|s| s != "0" && !s.is_empty())
            .unwrap_or(false);
        eprintln!("[h8-wake] yield_between = {}", yield_between);

        let mut sentinel_count = 0u32;
        let real_result = loop {
            let v = host_import::recv_with_wake(5000);
            if v == 0 {
                sentinel_count += 1;
                eprintln!(
                    "[h8-wake] got wake sentinel #{} at t={:?}, re-awaiting",
                    sentinel_count,
                    start.elapsed()
                );
                if yield_between {
                    tokio::task::yield_now().await;
                }
                continue;
            }
            break v;
        };
        eprintln!(
            "[h8-wake] recv returned {} at t={:?} after {} sentinels",
            real_result,
            start.elapsed(),
            sentinel_count
        );

        // Drain (same as variant-h8) so any late marker fire is logged
        // before block_on drops the scheduler.
        sleep(Duration::from_millis(50)).await;
        eprintln!("[h8-wake] post-recv drain done at t={:?}", start.elapsed());
    });
    eprintln!("[h8-wake] block_on returned t={:?}", start.elapsed());
}
