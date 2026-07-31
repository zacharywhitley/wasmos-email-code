// Milestone 15-verify-h8 — targeted reproducer for the JSPI-suspending
// import × tokio scheduler hypothesis (docs/milestone-14-net-zruntime-pump.md
// §"Rationale reframe: H8 confirmed as the blocker" + M13/M14-verify docs).
//
// The question this reproducer answers:
//
//   Under jco `--async-mode jspi --async-imports 'fake:host/blocking-io#recv'`,
//   when the guest calls a suspending host import from inside
//   `Runtime::block_on`, does a task previously spawned onto the same
//   runtime — whose `sleep(500ms)` was registered against tokio's timer
//   wheel BEFORE the suspending call — fire on time (at ~500ms) or wait
//   until the suspending call resolves (at ~5000ms)?
//
// Expected outcomes:
//   marker@~500ms + recv@~5000ms  → H8 REFUTED (timer wheel advances
//                                    even during JSPI suspension)
//   marker@~recv+ε  (~5000ms)      → H8 CONFIRMED (JSPI suspension
//                                    blocks tokio's poll; wheel doesn't
//                                    advance while wasm is suspended)
//
// The native cfg-gated stub uses `std::thread::sleep`, which blocks the
// only tokio worker thread and reproduces the "no CPU for the scheduler"
// side of the mechanism as a self-check.

use std::time::{Duration, Instant};
use tokio::runtime::Builder;
use tokio::time::sleep;

#[cfg(target_arch = "wasm32")]
mod host_import {
    // Bring the fake:host/blocking-io import into scope. This emits the
    // required `component-type` custom section that rustc's wasm32-wasip2
    // linker (via wit-component) merges into the emitted component's
    // world.
    wit_bindgen::generate!({
        world: "reproducer",
        path: "wit/",
    });

    pub fn recv(delay_ms: u32) -> u32 {
        fake::host::blocking_io::recv(delay_ms)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod host_import {
    /// Native control stub. Blocks the current thread for `delay_ms`
    /// then returns 42. Because we build tokio with `rt` (current-
    /// thread) not `rt-multi-thread`, blocking the current thread here
    /// also blocks the scheduler — matching the wasm side's inability
    /// to run tokio while the wasm stack is JSPI-suspended.
    pub fn recv(delay_ms: u32) -> u32 {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms as u64));
        42
    }
}

fn main() {
    // current-thread runtime — matches ZRuntime::Application on wasip2.
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let start = Instant::now();
    eprintln!("[h8] start t=0ms");
    rt.block_on(async move {
        // Spawn the marker BEFORE any host import. It should be polled
        // synchronously the next time we yield, at which point it
        // registers a 500ms wheel entry.
        tokio::spawn(async move {
            eprintln!("[h8] marker POLLED-FIRST t={:?}", start.elapsed());
            sleep(Duration::from_millis(500)).await;
            eprintln!("[h8] marker FIRED t={:?}", start.elapsed());
        });

        // Yield through a short sleep so the marker gets polled and its
        // 500ms deadline is committed to the wheel BEFORE the suspending
        // import call. Mirrors read_loop's shape: it was spawned, ran
        // once, hit a Pending on `socket.recv`, and yielded back to the
        // scheduler well before any subsequent WIT-export body ran.
        sleep(Duration::from_millis(50)).await;
        eprintln!(
            "[h8] calling blocking recv(5000) at t={:?}",
            start.elapsed()
        );

        // The JSPI-suspending call. Under `--async-mode jspi
        // --async-imports 'fake:host/blocking-io@0.1.0#recv'`, jco wraps
        // this import in `WebAssembly.Suspending`. When the JS impl
        // returns a 5-second Promise, the guest's wasm stack is
        // JSPI-suspended until the Promise resolves.
        let result = host_import::recv(5000);
        eprintln!(
            "[h8] recv returned {} at t={:?}",
            result,
            start.elapsed()
        );

        // Drain: give the scheduler another poll cycle so any newly-
        // ready tasks (specifically the marker's sleep(500ms), whose
        // deadline elapsed silently during the suspending recv) get
        // polled BEFORE block_on's outer future returns Ready and
        // block_on drops the scheduler. Without this, the marker's
        // "FIRED" log line is never emitted even in a healthy run.
        sleep(Duration::from_millis(50)).await;
        eprintln!("[h8] post-recv drain done at t={:?}", start.elapsed());
    });
    eprintln!("[h8] block_on returned t={:?}", start.elapsed());
}
