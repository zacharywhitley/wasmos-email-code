//! Consumer of host:wasmtime@0.11.0 — imports the new
//! `runtime-info.embedder-name` function added in 0.11.0.
//!
//! Success means dual-versioning is wired end-to-end: the LTS
//! surface (0.10.0) is still served for adapter-wasmtime (which
//! targets it), AND the latest surface (0.11.0) is served for
//! this guest.

#[allow(warnings)]
mod bindings;

use bindings::host::wasmtime::runtime_info;

struct Component;

impl bindings::Guest for Component {
    fn run() -> i32 {
        let name = runtime_info::embedder_name();
        name.len() as i32
    }
}

bindings::export!(Component with_types_in bindings);
