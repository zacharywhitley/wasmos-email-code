//! Host-side coverage for the `Pollable::Deadline` busy-wait path.
//!
//! `mod component` (in `lib.rs`) is `#[cfg(target_family = "wasm")]`-gated,
//! so the concrete `Pollable::block` impl only exists on the wasm cdylib
//! build — a host `cargo test` cannot instantiate it. The wait loop is
//! hoisted into the crate-root `spin_until_deadline` helper (unconditional
//! cfg) exactly so this test can drive it against a mocked clock without
//! a wasm runtime.
//!
//! # Regression captured
//!
//! Playwright's `test/browser/bridge.spec.ts::async pollable round-trip …`
//! called `wasi:clocks/monotonic-clock#subscribe-duration(50ms)` +
//! `wasi:io/poll#[method]pollable.block` and observed elapsed `~0.3ms`
//! instead of the expected `~50ms`. The root cause was two-part:
//!
//!   (1) `wasmbrowsers/src/bridge.ts::makeResourceIntrinsicStubs`
//!       allocated opaque JS-side handles for `[export]wasi:io/poll::
//!       [resource-new]pollable`, but the direct-core-instantiation
//!       path skips the CM `canon lift` that would translate handle→rep
//!       — the wasm's exported `[method]pollable.block(i32)` treats the
//!       arg as a raw rep pointer. Fake handles dereferenced to garbage
//!       discriminant, so the `!= Deadline` fast-path fired and block()
//!       returned without doing any work.
//!
//!   (2) Even after (1) was fixed, the follow-on `wit_bindgen::block_on
//!       (browser::time::monotonic::sleep_until.await)` bounces through
//!       the CM canonical-async intrinsics (`[async-lower]sleep-until`
//!       + `$root::[waitable-*]`), which the wasmbrowsers /
//!       wasmworkers hosts stub as trap-only until JSPI + a JS
//!       cooperative scheduler land.
//!
//! Fix (2) landed browser-wasi-side by moving block() for
//! `PollableKind::Deadline` to a synchronous busy-wait
//! (`spin_until_deadline`), sidestepping the async surface entirely.
//! This test locks that behaviour in: `spin_until_deadline` MUST wait
//! for the mocked clock to reach the deadline, otherwise the bug from
//! the Playwright observation re-appears (`block()` returns without
//! ever crossing the deadline).
//!
//! Before-fix state: the earlier `Pollable::block` body called
//! `wit_bindgen::block_on(sleep_until.await)` unconditionally on
//! Deadline — there was no `spin_until_deadline` helper to import here,
//! so this test would not have compiled. After-fix state: the helper
//! exists and this test drives it end-to-end.

use browser_wasi::spin_until_deadline;
use std::cell::Cell;

/// Deadline in the future → spin until the mocked clock catches up.
/// Verifies the loop actually iterates until the clock reads
/// `>= deadline` (would have failed pre-fix because no such helper
/// existed; the async path returned immediately when the JS host
/// resolved the sleep-until promise without waiting).
#[test]
fn deadline_in_future_spins_until_clock_reaches_it() {
    let clock = Cell::new(0u64);
    let deadline = 50_000_000u64; // 50 ms in ns

    // Advance the mocked clock 1 ms per read. After 51 ticks the clock
    // reaches the deadline and the loop must exit.
    let mut tick_count = 0u64;
    spin_until_deadline(deadline, || {
        tick_count += 1;
        let next = clock.get().saturating_add(1_000_000);
        clock.set(next);
        next
    });

    assert!(
        clock.get() >= deadline,
        "spin_until_deadline returned with clock at {} — expected >= {}",
        clock.get(),
        deadline,
    );
    // The fast-path returns without ticking; the loop must have ticked
    // at least ~50 times to reach the deadline. Cheap sanity check that
    // the helper didn't accidentally short-circuit.
    assert!(
        tick_count >= 50,
        "spin_until_deadline ticked only {tick_count} times — loop short-circuited?",
    );
}

/// Deadline already in the past → no-op fast path.
/// Matches `browser:time/monotonic.sleep-until`'s "past deadline
/// resolves immediately" contract and `wasi:io/poll.pollable.block`'s
/// "wait until pollable is ready" (already-ready is instant).
#[test]
fn past_deadline_returns_immediately() {
    let mut reads = 0u64;
    // Clock reads t=100 for every call — deadline is 50, so past.
    spin_until_deadline(50, || {
        reads += 1;
        100
    });
    // Exactly one read: the fast-path check at the top of the helper.
    assert_eq!(
        reads, 1,
        "spin_until_deadline should exit after one clock read when deadline is past",
    );
}

/// Zero deadline → immediate return regardless of clock reading.
/// Guards against a stray `deadline > 0` invariant sneaking in.
#[test]
fn zero_deadline_returns_immediately() {
    let mut reads = 0u64;
    spin_until_deadline(0, || {
        reads += 1;
        0
    });
    assert_eq!(
        reads, 1,
        "zero-deadline should exit after one read (0 >= 0)",
    );
}

/// Boundary: clock reads exactly the deadline value → exit.
/// The comparison is `>=`, not strictly `>`, so hitting the value
/// exactly must terminate the loop.
#[test]
fn exact_deadline_terminates() {
    let readings = Cell::new(0u64);
    let clock_seq = [0u64, 25_000_000, 50_000_000]; // ticks to reach the deadline
    spin_until_deadline(50_000_000, || {
        let i = readings.get() as usize;
        readings.set(readings.get() + 1);
        clock_seq[i.min(clock_seq.len() - 1)]
    });
    assert_eq!(
        readings.get(),
        3,
        "expected three reads: fast-path miss, one loop, one loop that hits deadline",
    );
}
