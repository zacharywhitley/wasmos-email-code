//! Portable adapter — provides `wasmos:runtime/component-model` on top
//! of any `wasmos:runtime/core` implementation, via wasm-cm's
//! runtime-guest embedded as a data blob.
//!
//! # Status: Phase 3 MVP scaffold
//!
//! End-to-end flow works structurally but is BLOCKED by an
//! architectural gap in `wasmos:runtime/core@0.2.0`: to drive
//! runtime-guest, the adapter must WRITE component bytes into
//! runtime-guest's linear memory (call `wasmcm_alloc`, then write
//! bytes at the returned pointer, then call `wasmcm_parse_v2` with
//! that pointer). But `core.core-instance.invoke` only marshals
//! numeric `value` variants — v-i32/v-i64/v-f32/v-f64. There is no
//! memory-access primitive on `core` (no `read-bytes(offset, len)`,
//! no `write-bytes(offset, bytes)`), so bytes can be neither read
//! from nor written to the composed core-instance's memory across
//! the WIT boundary.
//!
//! Resolution requires ONE of:
//!
//! 1. Extending `core.wit` with a memory-access primitive on
//!    `core-instance` (e.g. `read-memory: func(offset: u32, len: u32)
//!    -> list<u8>`, `write-memory: func(offset: u32, bytes: list<u8>)`).
//!    Cleanest — matches how JS shims already work.
//!
//! 2. Extending runtime-guest with a byte-list-taking convenience
//!    export like `wasmcm_parse_bytes(bytes: list<u8>) -> handle`.
//!    Sidesteps the core WIT gap but requires runtime-guest changes.
//!
//! 3. Passing bytes through some other channel (compose runtime-guest
//!    as an inline module rather than through core-instance). Would
//!    fundamentally re-architect this adapter.
//!
//! For MVP this crate scaffolds the shape and returns
//! `error-category::unsupported` at the boundary. The Guest impls
//! wire together, cargo-component builds clean, and the intent is
//! clear — completing Phase 3 requires ONE of the resolutions above.

#[allow(warnings)]
mod bindings;
mod runtime_guest;

use bindings::exports::wasmos::runtime::component_model::{
    Guest as ComponentModelGuest, GuestComponent, GuestInstance,
    self as export_component_model,
};
use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
use bindings::exports::wasmos::runtime::component_model::{
    Capability, Error, Value,
};
use bindings::tegmentum::common::errors::ErrorCategory;
use bindings::wasmos::runtime::core::Runtime;

/// Placeholder representing a parsed component. Real MVP would hold
/// (Rc<CoreInstance>, u32 component_handle) where the CoreInstance
/// is the shared runtime-guest instance and the handle came back from
/// wasmcm_parse_v2.
pub struct ComponentRes {
    #[allow(dead_code)]
    bytes: Vec<u8>,
}

impl GuestComponent for ComponentRes {
    fn from_bytes(
        _runtime: &Runtime,
        _bytes: Vec<u8>,
    ) -> Result<export_component_model::Component, Error> {
        Err(Error {
            category: ErrorCategory::Unsupported,
            message: gap_message("component.from-bytes"),
        })
    }

    fn export_names(&self) -> Vec<String> {
        Vec::new()
    }
}

pub struct InstanceRes {
    #[allow(dead_code)]
    marker: (),
}

impl GuestInstance for InstanceRes {
    fn from_component(
        _runtime: &Runtime,
        _component: export_component_model::ComponentBorrow<'_>,
        _caps: Vec<Capability>,
    ) -> Result<export_component_model::Instance, Error> {
        Err(Error {
            category: ErrorCategory::Unsupported,
            message: gap_message("instance.from-component"),
        })
    }

    fn invoke(&self, _export_name: String, _args: Vec<Value>) -> Result<Vec<Value>, Error> {
        Err(Error {
            category: ErrorCategory::Unsupported,
            message: gap_message("instance.invoke"),
        })
    }
}

fn gap_message(op: &'static str) -> String {
    format!(
        "adapter-wasm-cm/{op}: blocked on core.wit memory-access gap. \
         Runtime-guest ({} bytes embedded) needs bytes written into its \
         linear memory, but core.core-instance.invoke marshals only \
         numeric values. Resolution: extend core.wit with read-memory / \
         write-memory primitives on core-instance. See src/lib.rs \
         module docstring for options.",
        runtime_guest::RUNTIME_GUEST_WASM.len()
    )
}

struct Adapter;

impl ComponentModelGuest for Adapter {
    type Component = ComponentRes;
    type Instance = InstanceRes;
}

const FEATURES: &[&str] = &[
    // NOT advertising "component-model" — the adapter's impls return
    // unsupported. Advertising true would misrepresent behavior.
    // Once the memory-access gap is closed and impls work end-to-end,
    // add "component-model" and "component-model:resources" here.
];

impl InfoGuest for Adapter {
    fn get_info() -> RuntimeInfo {
        RuntimeInfo {
            name: "wasm-cm".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            features: FEATURES.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn supports(feature: String) -> bool {
        FEATURES.contains(&feature.as_str())
    }
}

bindings::export!(Adapter with_types_in bindings);
