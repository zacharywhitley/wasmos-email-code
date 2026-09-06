//! guest-demo-compose-via-wrapper — downstream cdylib fixture
//! consuming the `wasmos-compose-guest` rlib.
//!
//! Proves the two-expansion coexistence contract the wrapper
//! crate documents: this fixture runs its own
//! `wit_bindgen::generate!` for the OUTER world (its `run`
//! export), and the wrapper rlib runs its own for the
//! `sys:compose/*` imports. Both expansions emit
//! `#[link(wasm_import_module = ...)]` externs for the same
//! `sys:compose/plan@1.0.0` + `sys:compose/emit@1.0.0`
//! interfaces; the wasm linker deduplicates them at link time.
//!
//! The Rust *types* produced by the two expansions are distinct
//! (the fixture's `bindings::sys::compose::plan::PlanV1` vs. the
//! wrapper's `wasmos_compose_guest::PlanV1`). The fixture never
//! constructs the former — every plan value goes through the
//! wrapper's `empty_plan` builder + wrapper API. The fixture's
//! own generated types exist only so `wit_bindgen` can emit
//! the OUTER world's export machinery for `run`.
//!
//! # Native build
//!
//! `mod component` is gated `#[cfg(target_family = "wasm")]`
//! so `cargo build -p guest-demo-compose-via-wrapper` on the
//! host produces an empty cdylib — the workspace's native
//! walk compiles this crate without invoking wit-bindgen.
//! Same shape the sibling `guest-demo-compose-consumer` uses.
//!
//! # Return-value contract
//!
//! `run()` returns:
//!
//! - Positive: composed-artifact digest length (32 for SHA-256).
//!   Success — the wrapper's `compose(&plan)` round-tripped a
//!   real digest back through the host's satisfier.
//! - `-1`: `compute_digest` on the plan returned an error.
//! - `-2`: `check_cache` returned Some on an initially-empty
//!   cache — leaked emit-key state, same sentinel the sibling
//!   `guest-demo-compose-consumer` uses.
//! - `-3`: `compose` on the plan returned an error. Common
//!   root causes: the host's blob store has no entry for the
//!   root component's declared digest, or the plan fails
//!   host-side validation.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

#[cfg(target_family = "wasm")]
#[allow(missing_docs)] // wit-bindgen-generated variants / fields;
    // the WIT files are the canonical documentation.
#[allow(unsafe_code)] // The `export!` macro's expansion carries
    // `unsafe fn` + `#[export_name = ...]` decls the wasm ABI
    // requires — same allowance every other in-workspace
    // wit-bindgen-generated guest applies via its own isolated
    // workspace root; scoped here to the macro's module so the
    // rest of the crate stays under the workspace's
    // `unsafe_code = "deny"`.
mod component {
    // Fixture's OUTER world: declares the exported `run`
    // function + carries the two sys:compose imports the
    // component-model boundary needs to name. Its expansion
    // and the wrapper's expansion emit matching extern decls
    // for the two imports and dedup at wasm link time.
    wit_bindgen::generate!({
        world: "demo-compose-via-wrapper",
        path: "wit",
        generate_all,
    });

    struct Component;

    impl Guest for Component {
        fn run() -> i32 {
            // Build a minimally valid plan via the wrapper's
            // builder — proves the ergonomic API is reachable
            // and produces something the wrapper's other
            // functions accept.
            let plan = wasmos_compose_guest::empty_plan("root");

            // Step 1: plan-side round-trip through the wrapper.
            // Pure code path, no host filesystem involved.
            let digest = match wasmos_compose_guest::compute_digest(&plan) {
                Ok(d) => d,
                Err(_) => return -1,
            };

            // Step 2: emit-key cache probe through the wrapper.
            // A fresh host cache MUST return None; a hit
            // implies leaked state across runs — same guard
            // `guest-demo-compose-consumer` applies.
            if wasmos_compose_guest::check_cache(&digest).is_some() {
                return -2;
            }

            // Step 3: full compose through the wrapper. The
            // host's satisfier resolves component blobs from
            // its own store keyed by the declared digest;
            // `empty_plan` uses a zero-byte placeholder digest,
            // so this call surfaces the host's error path
            // when the store cannot resolve it. That path
            // exercising the wrapper's `Error` return is
            // itself the wire-through we're proving here.
            match wasmos_compose_guest::compose(&plan) {
                Ok(result) => i32::try_from(result.digest.len()).unwrap_or(-3),
                Err(_) => -3,
            }
        }
    }

    export!(Component with_types_in self);
}
