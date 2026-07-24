//! ADR-008 scaffold: `wasmos:host/embedder@0.1.0` WIT world exported
//! by the runtime-guest alongside the raw C-ABI externs in
//! [`crate::exports`].
//!
//! # What this module is
//!
//! `wit_bindgen::generate!` consumes the shared workspace-level
//! [`wit/wasmos-host/embedder.wit`](../../../../wit/wasmos-host/embedder.wit)
//! (the single source of truth for the `wasmos:host/embedder@0.1.0`
//! world, per ADR-006) and emits guest-role `Guest` / `GuestHostProvider`
//! / `GuestRuntimeInstance` traits. This module implements those traits
//! for a marker type [`Component`], threading each call into the same
//! `RuntimeState` machinery the raw externs in [`crate::exports`] already
//! drive.
//!
//! # Shared WIT (2026-07-24)
//!
//! An earlier scaffold shipped a local `wit/embedder.wit` inside this
//! crate because commit `bd81b01` had hoisted the resources onto
//! `world embedder` and `wit-bindgen 0.36` refused to emit guest exports
//! for hoisted-world resources. Task 39 (Rust CLI, wasmtime::component)
//! and Task 40 (Node lane, wit-js-bindgen) both independently confirmed
//! the same behaviour — hoisted-world resources read as world-level
//! *imports the host implements*, not exports the embedder consumes. The
//! hoist was reverted 2026-07-24; resources live inside
//! `interface embedder-api` again, and this crate consumes the shared
//! WIT directly so any future evolution stays single-sourced.
//!
//! # ADR-008 scaffold status (M8 → M9 transition)
//!
//! Per ADR-008 §Deferred, this landing is a **minimal scaffold**:
//!
//! - [`HostProviderImpl::new`] — **fully wired**. Delegates to
//!   [`RuntimeState::register_host_provider`] and stashes the returned
//!   `u32` slot id inside the resource's rep.
//! - [`RuntimeInstanceImpl::instantiate`] /
//!   [`RuntimeInstanceImpl::call_export`] /
//!   [`RuntimeInstanceImpl::verify_world`] — **stubs**, returning a
//!   coded [`Error`] with `error-code::other` and a
//!   `TODO(ADR-008 follow-on)` message. Full wiring is the follow-on
//!   round; the shape of the delegation is spelled out in the doc
//!   comment on each method.
//! - [`RuntimeInstanceImpl::introspect`] — **shape-only stub** (empty
//!   string). A follow-on round wires it through
//!   `wasmcm_tools_core::component_json::emit_json` the same way
//!   [`crate::exports::wasmcm_instance_introspect`] does.
//!
//! Nothing on the raw-extern surface changes. Every existing embedder
//! (JVM Endive lane, Rust CLI's `hosts/rust-cm/src/embedder.rs`) keeps
//! calling `wasmcm_alloc` / `wasmcm_parse_v2` /
//! `wasmcm_instantiate_with_imports_v2` / `wasmcm_call_export_v2` /
//! etc. as before. Their sandwich receipts stay green.
//!
//! # `wasm-tools component new`
//!
//! The core-module `.wasm` blob this crate produces
//! (`target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`)
//! carries the WIT exports as core-wasm exports with mangled names
//! (`wasmos:host/embedder-api@0.1.0#[constructor]host-provider`,
//! `wasmos:host/embedder-api@0.1.0#[static]runtime-instance.instantiate`,
//! etc.), the wit-bindgen `component-type` custom section, and the
//! usual `cabi_realloc`/`cabi_post_*` scaffolding. Running
//! `wasm-tools component new` on that blob produces the componentized
//! `.wasm` a real Component Model consumer (`wit-js-bindgen`,
//! `wasmtime::component`, `webassembly4j`'s `wasmtime4j-provider`, ...)
//! can drive through generated bindings.
//!
//! The raw C-ABI externs (`wasmcm_*`) remain as **core-wasm exports**
//! on the same blob. `wasm-tools component new` embeds them under the
//! `wasi_snapshot_preview1`-style shim's "core module" wrap; they stay
//! reachable via `wasmtime::Instance::get_typed_func` on the underlying
//! core instance for callers who bypass the component surface.

// wit-bindgen's generated code is not written to workspace-level
// pedantic-clippy standards; suppress the noise inside the module
// boundary so the manual `impl`s below stay legible.
//
// `std_feature` on the `wit_bindgen::generate!` opts trips
// `unexpected_cfgs` because it inspects a `#[cfg(feature = "std")]`
// gate that lives in the generated code — the destination crate
// (this one) has no `std` feature declared. Silence the warning at
// the module scope; the whole point of passing `std_feature` here
// is to keep the crate `#![no_std]`.
#![allow(clippy::all, clippy::pedantic, missing_docs, unexpected_cfgs)]

// The `wit_bindgen::generate!` output uses `std::error::Error` for the
// generated `Error` type's std-Error impl. The runtime-guest is
// `#![no_std]` (see `crate::lib.rs`), so pass `std_feature` — with the
// `std` cargo feature *unset* this switches the generated code to
// omit the std-Error impl entirely (see wit-bindgen-rust 0.36
// tests/codegen_no_std.rs).
#[cfg(target_arch = "wasm32")]
wit_bindgen::generate!({
    world: "embedder",
    path: "../../wit/wasmos-host",
    std_feature,
});

#[cfg(target_arch = "wasm32")]
use exports::wasmos::host::embedder_api::{
    Error, ErrorCode, Guest, GuestHostProvider, GuestRuntimeInstance, ImportSatisfaction,
    RuntimeInstance,
};

// -----------------------------------------------------------------------------
// Guest binding — Component marker type + resource impls.
// -----------------------------------------------------------------------------

/// The marker type that carries the `Guest` implementation for the
/// `wasmos:host/embedder@0.1.0` world.
///
/// A zero-sized type — the runtime state lives in the process-scoped
/// [`crate::runtime_state::RuntimeState`] singleton the raw-extern
/// exports already own; the WIT resource impls delegate through it.
///
/// # Concurrency
///
/// `wasm32-unknown-unknown` is single-threaded; the resource-method
/// entry points are FIFO w.r.t. host calls; `with_state` upholds the
/// same non-reentrant contract the raw externs do.
#[cfg(target_arch = "wasm32")]
pub struct Component;

#[cfg(target_arch = "wasm32")]
impl Guest for Component {
    type HostProvider = HostProviderImpl;
    type RuntimeInstance = RuntimeInstanceImpl;
}

// -----------------------------------------------------------------------------
// host-provider resource.
// -----------------------------------------------------------------------------

/// Rep type behind the `wasmos:host/embedder-api@0.1.0#host-provider`
/// WIT resource.
///
/// Carries the same [`crate::runtime_state::HostProviderHandle`] slot
/// id the raw-extern [`crate::exports::wasmcm_register_host_provider`]
/// mints — one table, two ways to reach it. Dropping the WIT resource
/// releases the wit-bindgen resource handle but does *not* recycle the
/// underlying `RuntimeState` slot: the raw-extern path has always
/// leaked slots on unused providers, and matching that leak surface
/// here keeps the two wires observably identical for embedders that
/// interleave them.
#[cfg(target_arch = "wasm32")]
pub struct HostProviderImpl {
    #[allow(dead_code)]
    slot: crate::runtime_state::HostProviderHandle,
}

#[cfg(target_arch = "wasm32")]
impl GuestHostProvider for HostProviderImpl {
    fn new(interface_name: alloc::string::String, num_funcs: u32) -> Self {
        use crate::runtime_state::{with_state, HostProviderEntry};

        let entry = HostProviderEntry {
            name: interface_name,
            num_funcs,
        };
        // SAFETY: `with_state` is single-threaded and non-reentrant.
        // Constructor is a leaf call from the host — no re-entry through
        // the guest during this closure.
        let slot = unsafe { with_state(|state| state.register_host_provider(entry)) };
        Self { slot }
    }
}

// -----------------------------------------------------------------------------
// runtime-instance resource.
// -----------------------------------------------------------------------------

/// Rep type behind the `wasmos:host/embedder-api@0.1.0#runtime-instance`
/// WIT resource.
///
/// Carries the same [`crate::runtime_state::InstanceHandleGuest`] slot
/// id the raw-extern [`crate::exports::wasmcm_instantiate_v2`] mints.
///
/// The three real methods (`instantiate` / `call_export` /
/// `introspect` / `verify_world`) are shape stubs at this milestone —
/// they return a coded `Error` naming the follow-on that wires them
/// end-to-end. `HostProviderImpl::new` is the one worked example
/// (per ADR-008 §Deferred: minimal scaffold + one wired resource
/// method + clear TODOs for the rest).
#[cfg(target_arch = "wasm32")]
pub struct RuntimeInstanceImpl {
    #[allow(dead_code)]
    slot: crate::runtime_state::InstanceHandleGuest,
}

#[cfg(target_arch = "wasm32")]
impl GuestRuntimeInstance for RuntimeInstanceImpl {
    /// TODO(ADR-008 follow-on): delegate to the same body
    /// [`crate::exports::wasmcm_instantiate_with_imports_v2`] uses.
    /// The delegation shape is:
    ///
    /// 1. Parse `component_bytes` via `wasmcm_parser::parse`.
    /// 2. Build an `ImportedInstance::HostCallback` closure per
    ///    `ImportSatisfaction`, keyed on the provider's `slot`.
    /// 3. `RuntimeState::runtime.instantiate_with_imports(...)`.
    /// 4. Register the instance via `state.register_instance(...)` to
    ///    mint an `InstanceHandleGuest`.
    /// 5. Return `RuntimeInstance::new(RuntimeInstanceImpl { slot })`.
    ///
    /// Error mapping mirrors
    /// [`crate::exports::err_of_runtime`] but re-tags into ADR-006
    /// `ErrorCode` variants (see `code_from_tag` on the Rust CLI's
    /// embedder for the equivalent JVM lane).
    fn instantiate(
        _component_bytes: alloc::vec::Vec<u8>,
        _imports: alloc::vec::Vec<ImportSatisfaction<'_>>,
    ) -> Result<RuntimeInstance, Error> {
        Err(Error {
            code: ErrorCode::Other,
            message: alloc::string::String::from(
                "TODO(ADR-008 follow-on): runtime-instance.instantiate wired; \
                 scaffold-only in this landing. Use \
                 wasmcm_instantiate_with_imports_v2 via raw externs.",
            ),
        })
    }

    /// TODO(ADR-008 follow-on): mirrors
    /// [`crate::exports::wasmcm_call_export_v2`] over the same
    /// `RuntimeState::instances` slot the raw-extern path drives.
    /// The `args`/return `Vec<u8>` is a `codec::encode_frame` /
    /// `codec::decode_frame` roundtrip identical to the raw wire.
    fn call_export(
        &self,
        _name: alloc::string::String,
        _args: alloc::vec::Vec<u8>,
    ) -> Result<alloc::vec::Vec<u8>, Error> {
        Err(Error {
            code: ErrorCode::Other,
            message: alloc::string::String::from(
                "TODO(ADR-008 follow-on): runtime-instance.call-export wired; \
                 scaffold-only in this landing. Use wasmcm_call_export_v2 via \
                 raw externs.",
            ),
        })
    }

    /// TODO(ADR-008 follow-on): thread through
    /// `wasmcm_tools_core::component_json::emit_json` the same way
    /// [`crate::exports::wasmcm_instance_introspect`] does. The
    /// scaffold returns an empty string so a caller round-trips a
    /// well-typed empty payload while the wiring lands.
    fn introspect(&self) -> alloc::string::String {
        alloc::string::String::new()
    }

    /// TODO(ADR-008 follow-on): thread through
    /// `wasmcm_tools_core::validate_against::compare_world` the same
    /// way [`crate::exports::wasmcm_instance_verify_world`] does.
    fn verify_world(&self, _expected_wit: alloc::string::String) -> Result<(), Error> {
        Err(Error {
            code: ErrorCode::Other,
            message: alloc::string::String::from(
                "TODO(ADR-008 follow-on): runtime-instance.verify-world wired; \
                 scaffold-only in this landing. Use wasmcm_instance_verify_world \
                 via raw externs.",
            ),
        })
    }
}

#[cfg(target_arch = "wasm32")]
export!(Component);
