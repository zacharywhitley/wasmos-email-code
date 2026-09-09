//! ADR-0029 Phase 5.3 preview3-Value fixture guest.
//!
//! Build (bare cargo, no cargo-component):
//!
//! ```sh
//! cargo build --release --target wasm32-unknown-unknown \
//!     -p wasmos-runtime-fixture-p3
//! wasm-tools component new \
//!     target/wasm32-unknown-unknown/release/wasmos_runtime_fixture_p3.wasm \
//!     -o runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm
//! ```
//!
//! (The justfile recipe `build-fixture-p3` wraps both steps.)
//!
//! Native builds are gated out — the wit-bindgen macro emits
//! wasm-only externs, so `cargo build --workspace` on macOS/Linux
//! must skip the module entirely.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, dead_code, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "fixture-p3",
        path: "wit",
        generate_all,
    });

    struct Component;

    impl Guest for Component {
        /// Return the first three primes paired with their 1-based
        /// ordinal. wit-bindgen 0.60 emits
        /// `list<tuple<string, u32>>` as `Vec<(String, u32)>` on the
        /// Rust guest side — the canonical-ABI lift then produces
        /// `Val::List(vec![Val::Tuple([Val::String("two"), Val::U32(1)]), …])`
        /// on the host, which the wasmos v48/edge value marshal
        /// turns into
        /// `Value::List(vec![Value::Tuple(vec![Value::String("two"),
        ///                                     Value::U32(1)]), …])`.
        fn prime_ordinals() -> Vec<(String, u32)> {
            vec![
                ("two".to_string(), 1),
                ("three".to_string(), 2),
                ("five".to_string(), 3),
            ]
        }
    }

    export!(Component);
}
