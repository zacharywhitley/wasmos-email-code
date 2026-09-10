//! Nested guest — a component that imports `wasi:random/random` and
//! exports `add`. Loaded by `guest-demo-loader` through the portable
//! `wasmos:runtime` surface at run time.
//!
//! The wasi:random import is what makes this the "cap-gated WASI"
//! test case for nested instantiation. The loader must pass a `wasi`
//! grant at `Instance::from_component` time or instantiation fails
//! because jco can't find the required import.
//!
//! Discarding the random value keeps the test deterministic — the
//! point is proving the import chain wired correctly, not making the
//! result non-deterministic.

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::wasi::random::random::get_random_u64;

    struct Component;

    impl bindings::Guest for Component {
        fn add(a: i32, b: i32) -> i32 {
            // Prove the wasi:random import is reachable. If host-js
            // didn't hand us WASI imports for this instantiation, jco
            // couldn't have gotten this far — the wasm-side lookup
            // would have hit `undefined instance import 'getRandomU64'`.
            let _entropy = get_random_u64();
            a + b
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
