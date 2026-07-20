//! Portable control plane — imports `tegmentum:runtime` only.
//!
//! Zero wasmtime references in this component's type graph or code.
//! Portable across any adapter that exports tegmentum:runtime.
//!
//! What `run()` does: creates a runtime, doesn't actually load an
//! inner component (that would require a component-binary at hand;
//! MVP just proves the API surface is reachable), and returns 42.
//! A follow-up would embed a tiny nested component in a static
//! byte array and exercise the full compile → instantiate → invoke
//! chain.

#[allow(warnings)]
mod bindings;

use bindings::tegmentum::runtime::control::Runtime;
use bindings::tegmentum::runtime::types::ResourceLimits;

struct Component;

impl bindings::Guest for Component {
    fn run() -> i32 {
        // Create a portable runtime. Any tegmentum:runtime adapter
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
