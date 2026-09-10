//! Portable control plane — imports `wasmos:runtime` only.
//!
//! Zero wasmtime references in this component's type graph or code.
//! Portable across any adapter that exports wasmos:runtime.
//!
//! What `run()` does: creates a runtime, doesn't actually load an
//! inner component (that would require a component-binary at hand;
//! MVP just proves the API surface is reachable), and returns 42.
//! A follow-up would embed a tiny nested component in a static
//! byte array and exercise the full compile → instantiate → invoke
//! chain.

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

    use bindings::wasmos::runtime::component_model::Runtime;
    use bindings::wasmos::runtime::types::ResourceLimits;

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            // Create a portable runtime. Any wasmos:runtime adapter
            // satisfies this — the guest doesn't know if it's wasmtime,
            // WAMR, or something else on the other side.
            let _rt = Runtime::new(ResourceLimits {
                max_memory_bytes: Some(16 * 1024 * 1024),
                cycle_budget: None,
            });
            // Successful runtime creation is enough to prove the API
            // surface reaches the adapter. Real work would call
            // Component::from_bytes on an embedded nested-component
            // binary, then Instance::from_component + invoke.
            42
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
