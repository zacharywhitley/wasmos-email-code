//! Unit tests for the executor.
//!
//! These run under the host target (not wasm32). `wit_bindgen_rt`'s
//! `task_yield` and the `task_wait` fallback inside `block_on` are gated on
//! `#[cfg(target_arch = "wasm32")]` — they `unreachable!()` on the host.
//! So only pure ready-future tests run here; anything that yields or waits
//! must be exercised via a wasm32-wasip1 integration test with a real CM
//! host. That's a Phase 3/4 gap once a wasi-p3-* consumer wires this crate
//! into an end-to-end smoke test.

use wasi_p3_async::block_on;

#[test]
fn block_on_ready_future() {
    let out = block_on(async { 42 });
    assert_eq!(out, 42);
}

#[test]
fn block_on_computed_ready_future() {
    let out = block_on(async {
        let a = 3;
        let b = 4;
        a * b
    });
    assert_eq!(out, 12);
}

#[test]
fn block_on_chained_ready_futures() {
    let out = block_on(async {
        let first = async { 10 }.await;
        let second = async { 20 }.await;
        first + second
    });
    assert_eq!(out, 30);
}
