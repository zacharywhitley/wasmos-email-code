// Milestone 14-verify Variant 3 — nested block_on (patch 0023 §B scenario).
//
// Same shape as variant1, but adds an inner `Runtime::block_on(&rt, ...)`
// call from INSIDE the outer async body, to test whether nesting changes
// the observed unpark behaviour. Only meaningful if variant1's result is
// ambiguous; otherwise redundant.
//
// The inner block_on has to run on the same current-thread runtime that
// the outer block_on is currently driving. On native tokio this would
// panic ("Cannot start a runtime from within a runtime"). On wasip2
// without patch 0023 §B (reentry-safe block_in_place), this is UB. Here
// we approximate the reentry pattern by calling `Handle::block_on`
// through `Handle::current().block_on(...)` — which ALSO panics on
// native — so we guard the whole call with a cfg gate.
//
// The wasip2 build is what actually matters; the native build stubs the
// inner block_on out to a `sleep(500).await` so the crate compiles.

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

fn main() {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();
    eprintln!("[variant3] start t=0ms");
    rt.block_on(async move {
        tokio::spawn(async move {
            eprintln!("[variant3] marker POLLED-FIRST t={:?}", start.elapsed());
            sleep(Duration::from_millis(500)).await;
            eprintln!("[variant3] marker FIRED t={:?}", start.elapsed());
        });
        eprintln!(
            "[variant3] outer sleep(3000ms) START t={:?}",
            start.elapsed()
        );
        // Try a nested park via a fresh single-thread runtime — this
        // reproduces the "we're already inside Runtime::block_on and
        // someone calls another block_on" pattern from patch 0023 §B.
        // On wasip2 no-threads this is safe (single-thread by
        // definition, tokio panics only on multi-thread nesting); on
        // native it panics, so we cfg-gate.
        #[cfg(target_family = "wasm")]
        {
            let inner_rt = Builder::new_current_thread().enable_all().build().unwrap();
            inner_rt.block_on(async {
                eprintln!(
                    "[variant3] inner block_on entered t={:?}",
                    start.elapsed()
                );
                sleep(Duration::from_millis(3000)).await;
                eprintln!(
                    "[variant3] inner block_on sleep done t={:?}",
                    start.elapsed()
                );
            });
        }
        #[cfg(not(target_family = "wasm"))]
        {
            sleep(Duration::from_millis(3000)).await;
        }
        eprintln!("[variant3] outer sleep DONE t={:?}", start.elapsed());
    });
    eprintln!("[variant3] block_on returned t={:?}", start.elapsed());
}
