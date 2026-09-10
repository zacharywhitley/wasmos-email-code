//! Loader guest — the full wasmos:runtime path exercised.
//!
//! Embeds `guest-demo-nested.wasm` at compile time, creates a
//! runtime through `wasmos:runtime`, compiles + instantiates the
//! nested component, invokes `add(20, 22)`, returns the result.
//!
//! ## Build order
//!
//! Depends on `guest-demo-nested` being built first — `include_bytes!`
//! resolves at compile time. The prep scripts in wasmbrowsers and
//! wasmworkers build the nested guest before this one; if you build
//! this crate by hand, first run:
//!
//!   (cd ../guest-demo-nested && cargo component build --release)
//!
//! ## What can go wrong
//!
//! Any non-42 return value means the invocation path has a bug:
//! - -1: no result at all
//! - -2: result present but not an i32
//! - -3: `Runtime::new` failed (unlikely — it's infallible in the WIT)
//! - -4: `Component::from_bytes` failed
//! - -5: `Instance::from_component` failed
//! - -6: `Instance::invoke` failed
//! - Any other number: the nested guest's add returned it — check the
//!   value-marshaling code in host-js.ts.

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`, and
// the `include_bytes!` path to the nested guest's compiled artifact
// only lands on disk after the wasm-side build. Gating the whole
// surface produces an empty native cdylib. Mirrors the pattern in
// crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::wasmos::runtime::component_model::{
        Component as RuntimeComponent, Instance, Runtime,
    };
    use bindings::wasmos::runtime::types::{Capability, ResourceLimits, Value};

    /// The nested guest's compiled component. Path is relative to this
    /// file (see the build-order comment above).
    const NESTED_WASM: &[u8] =
        include_bytes!("../../../target/wasm32-unknown-unknown/release/guest_demo_nested.wasm");

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            let rt = Runtime::new(ResourceLimits {
                max_memory_bytes: Some(16 * 1024 * 1024),
                cycle_budget: None,
            });

            let comp = match RuntimeComponent::from_bytes(&rt, NESTED_WASM) {
                Ok(c) => c,
                Err(_) => return -4,
            };

            // Nested imports wasi:random — grant the WASI cap so
            // host-js provides the pre-built WASI import bundle at
            // instantiate time.
            let caps = [Capability {
                name: "wasi".to_string(),
                scope: None,
            }];
            let inst = match Instance::from_component(&rt, &comp, &caps) {
                Ok(i) => i,
                Err(_) => return -5,
            };

            let results = match inst.invoke("add", &[Value::VI32(20), Value::VI32(22)]) {
                Ok(r) => r,
                Err(_) => return -6,
            };

            match results.into_iter().next() {
                Some(Value::VI32(x)) => x,
                Some(_) => -2,
                None => -1,
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
