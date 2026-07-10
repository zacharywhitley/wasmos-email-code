//! Runtime-layer demo. Uses tegmentum:runtime/run to invoke a workload
//! that host:bootstrap hands us by name.
//!
//! The point of loading the workload via bootstrap (rather than
//! `include_bytes!`) is that the RUNTIME LAYER and the WORKLOAD are
//! separate content-addressed artifacts. The runtime layer's audit
//! doesn't have to cover the workload's code; the workload's audit
//! doesn't have to cover the runtime layer's. Composition wires
//! them; admission (upstream) governs whether they should run
//! together.

#[allow(warnings)]
mod bindings;

use bindings::host::bootstrap::bootstrap;
use bindings::tegmentum::runtime::run as run_iface;
use bindings::tegmentum::runtime::types::Value;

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
