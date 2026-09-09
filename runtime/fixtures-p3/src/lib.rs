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
    // wit-bindgen 0.60 generates a `.wit_map_len()` call on any
    // `map<K, V>`-returning fn. The `WitMap` trait that provides
    // that method must be in scope where the macro expands, or
    // codegen fails E0599.
    #[allow(unused_imports)]
    use wit_bindgen::rt::WitMap;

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

        /// PROBE: `future<u32>` — wit-bindgen 0.60 emits this as
        /// `FutureReader<u32>` on the guest side. `wit_future::new`
        /// returns a `(FutureWriter, FutureReader)`. The writer must
        /// be resolved via `spawn_local` (mirrors the wasi-p3-http-cm
        /// pattern) so the CM async subtask machinery can drive it —
        /// dropping the writer bare traps as `unreachable`.
        /// Canonical-ABI lift produces `Val::Future(_)`, which the
        /// wasmos v48 marshal turns into
        /// `Value::Future { store_id, handle_id }` per Phase 5.3.
        fn answered_future() -> wit_bindgen::FutureReader<u32> {
            let (fw, fr) = wit_future::new::<u32>(|| 42u32);
            wit_bindgen::spawn_local(async move {
                _ = fw.write(42).await;
            });
            fr
        }

        /// PROBE: `stream<u8>` — wit-bindgen 0.60 emits this as
        /// `StreamReader<u8>` on the guest side. Canonical-ABI lift
        /// produces `Val::Stream(_)`, which the wasmos v48 marshal
        /// turns into `Value::Stream { store_id, handle_id }` per
        /// Phase 5.3. Same `spawn_local` requirement as
        /// `answered_future` — dropping the writer bare traps.
        fn short_stream() -> wit_bindgen::StreamReader<u8> {
            let (mut sw, sr) = wit_stream::new::<u8>();
            wit_bindgen::spawn_local(async move {
                _ = sw.write_all(vec![1u8, 2, 3, 4]).await;
            });
            sr
        }

        // See world.wit for why `failure_context` is commented out.
        // fn failure_context() -> wit_bindgen::rt::async_support::ErrorContext {
        //     wit_bindgen::rt::async_support::ErrorContext::new("preview3 probe failure")
        // }
    }

    export!(Component);
}
