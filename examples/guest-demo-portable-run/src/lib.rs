//! Runtime-layer demo. Uses wasmos:runtime/run to invoke a workload
//! that host:bootstrap hands us by name.
//!
//! The point of loading the workload via bootstrap (rather than
//! `include_bytes!`) is that the RUNTIME LAYER and the WORKLOAD are
//! separate content-addressed artifacts. The runtime layer's audit
//! doesn't have to cover the workload's code; the workload's audit
//! doesn't have to cover the runtime layer's. Composition wires
//! them; admission (upstream) governs whether they should run
//! together.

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

    use bindings::host::bootstrap::bootstrap;
    use bindings::wasmos::runtime::run as run_iface;
    use bindings::wasmos::runtime::types::Value;

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            // Fetch the workload from bootstrap. The embedder is expected
            // to have supplied `--artifact workload=./path/to/workload.wasm`.
            let bytes = match bootstrap::get_artifact("workload") {
                Ok(b) => b,
                Err(_) => return -1,
            };

            // Hand the workload to the portable runtime. No caps — the
            // demo workload is pure computation.
            match run_iface::exec(&bytes, &[]) {
                Ok(Value::VI32(n)) => n,
                Ok(_) => -3,
                Err(_) => -2,
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
