//! `clock-reader` — app-component fixture for the full-sandwich e2e test.
//!
//! Imports `wasi:clocks/monotonic-clock@0.2.6` and exports a scalar
//! `elapsed(base: u64) -> u64` that reads the monotonic clock and
//! returns `now - base`. Passing `0` returns the raw monotonic-now.
//!
//! Compiles to a core cdylib. Run `wasm-tools component new` on the
//! result (see the `build-app-components` recipe in the top-level
//! justfile) to get the real Component Model artifact
//! `dist/clock_reader.component.wasm` the sandwich test loads.
//!
//! Compared to `wasi-p2-clocks-cm`, this crate is the *consumer* side of
//! the boundary — the CM component under test in the full sandwich.
//! `wasi-p2-clocks-cm` is the *provider* whose exports satisfy this
//! crate's `wasi:clocks/monotonic-clock` import when the two components
//! are wired together by a runtime that can compose them.

// See wasi-p2-random-cm/src/lib.rs for the rationale on this crate-level
// allow set — it silences noise from wit-bindgen's generated tree
// without weakening lints on the tiny manual impl below.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// See wasi-p2-random-cm/src/lib.rs for the wasm-only cfg gate rationale.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "app",
        path: "wit",
        generate_all,
    });

    use wasi::clocks::monotonic_clock as clock;

    pub(super) struct Component;

    impl Guest for Component {
        fn elapsed(base: u64) -> u64 {
            let now = clock::now();
            now.saturating_sub(base)
        }
    }

    export!(Component);
}
