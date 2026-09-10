//! Loader variant for the browser-hello nested guest.
//!
//! Structurally identical to `guest-demo-loader`: embeds a nested
//! wasm at compile time, creates a runtime, instantiates the nested,
//! invokes it, returns the result. The only material difference is
//! the grant list — `browser:console` in place of `wasi`.
//!
//! ## Build order
//!
//! Depends on `guest-demo-nested-browser-hello` being built first —
//! `include_bytes!` resolves at compile time. The prep script builds
//! the nested first; if you build this crate by hand, first run:
//!
//!   (cd ../guest-demo-nested-browser-hello && cargo component build --release)
//!
//! ## What can go wrong
//!
//! Same sentinel scheme as `guest-demo-loader`:
//!   -1 no result at all
//!   -2 result present but not an i32
//!   -3 runtime creation failed (infallible in WIT — unlikely)
//!   -4 Component::from_bytes failed
//!   -5 Instance::from_component failed (browser cap not accepted?)
//!   -6 Instance::invoke failed
//! Any other value: the nested's add returned it — inspect the JS
//! side (imports weren't wired, marshalling regression, ...).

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

    /// The browser-hello nested guest's compiled component. Path is
    /// relative to this file.
    const NESTED_WASM: &[u8] = include_bytes!(
        "../../../target/wasm32-unknown-unknown/release/guest_demo_nested_browser_hello.wasm"
    );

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

            // The nested imports browser:console/console.log. Grant the
            // matching cap so host-js hands over wasi-polyfill's console
            // import bundle at instantiate time. Any other name (or an
            // absent grant) triggers a jco destructure failure and this
            // path returns -5.
            let caps = [Capability {
                name: "browser:console".to_string(),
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
