//! Guest-side subtask scheduler for the wasi-p3-* crates.
//!
//! Thin re-export layer over `wit_bindgen_rt::async_support`, plus a sleep
//! primitive that Phase 2 will wire to the `wasmos:runtime/timers` capability.
//!
//! # Design lineage
//!
//! Per `docs/subtask-scheduler.md`: retrofit wasm-cm's runtime-guest with an
//! executor is out-of-scope; the CM async canonical builtins (`task.wait`,
//! `task.yield`, `waitable-set.*`, `stream.*`, `future.*`) already provide
//! the wire, and `wit-bindgen-rt` since 0.37 ships a working
//! `async_support::block_on` that consumes those builtins. This crate is the
//! thin place wasi-p3-* consumers pull that in without each crate redoing
//! the `wit-bindgen-rt` feature-gating dance.
//!
//! # wit-bindgen version note
//!
//! Design doc referenced wit-bindgen 0.36 as the async source; that version
//! predates `async_support`. Real async landed in 0.37+. We pin 0.39 (matches
//! the wit-bindgen-rt already resolvable in the workspace's dep graph).

#![no_std]
#![deny(missing_docs)]

extern crate alloc;

pub mod timers;

pub use wit_bindgen_rt::async_support::{
    block_on, spawn, task_yield, ErrorContext,
};

/// The `futures` crate wit-bindgen-rt re-exports. Exposed so consumers can
/// use the standard combinators without adding a direct dependency.
pub use wit_bindgen_rt::async_support::futures;

/// Yield to the runtime, then continue. Async-friendly alias for
/// [`task_yield`] that returns a future.
pub async fn yield_now() {
    task_yield();
}

/// Sleep for the given duration in nanoseconds.
///
/// Delegates to [`timers::wait_for_nanos`]. See that function's docs for the
/// Phase-1-stub vs Phase-2 real-cap wiring status.
pub async fn sleep(nanos: u64) {
    timers::wait_for_nanos(nanos).await;
}
