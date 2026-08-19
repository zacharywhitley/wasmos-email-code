//! ADR-017 rec #5 followup — bench_provider guest.
//!
//! Compiles to `wasm32-unknown-unknown` `cdylib`; passed through
//! `wasm-tools component new` becomes `dist/bench_provider.component
//! .wasm`. The `just build-bench-provider` recipe wraps both steps.
//!
//! Consumed by `hosts/rust-cm/benches/host_callback_shim.rs`
//! (`bench_shim_isolated` group) to measure per-crossing shim cost
//! independent of `call_export` setup overhead.
//!
//! # Bench semantics
//!
//! `run(iters)` calls `counter.tick()` `iters` times, XOR-folding
//! the returns into an accumulator to defeat dead-code elimination.
//! Criterion divides the reported per-iter cost by `iters` to get a
//! per-crossing figure.
//!
//! Loop is deliberately empty of anything other than the import
//! call and the fold — no allocations, no I/O, no logging — so the
//! measured cost is dominated by the runtime-guest → wasmtime →
//! CmHostedLinker → CallbackRegistry → closure roundtrip.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "guest",
        path: "wit",
        generate_all,
    });

    pub(super) struct Component;

    impl Guest for Component {
        fn run(iters: u32) -> u64 {
            let mut acc: u64 = 0;
            for _ in 0..iters {
                acc = acc.wrapping_add(bench::provider::counter::tick());
            }
            acc
        }
    }

    export!(Component);
}
