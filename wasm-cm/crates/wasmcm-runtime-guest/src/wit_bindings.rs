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
//! for a marker type `Component`, threading each call into the same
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
//! # ADR-008 status — all four methods wired
//!
//! - `HostProviderImpl::new` — delegates to
//!   `RuntimeState::register_host_provider` and stashes the returned
//!   `u32` slot id inside the resource's rep (Task 36).
//! - `RuntimeInstanceImpl::instantiate` — parses `component-bytes` via
//!   `wasmcm_parser::parse`, builds a
//!   `wasmcm_runtime::ImportedInstance::HostCallback` per
//!   `ImportSatisfaction` (each dispatcher closure reaches
//!   `host_callback_dispatch_wit`, which routes through the WIT
//!   `embedder-callbacks.host-call` import — the host's linker satisfies
//!   it), then calls
//!   `wasmcm_runtime::Runtime::instantiate_with_imports` and mints a
//!   `RuntimeInstance` wrapping a fresh
//!   [`crate::runtime_state::InstanceHandleGuest`].
//! - `RuntimeInstanceImpl::call_export` — decodes the argument frame
//!   via [`crate::codec::decode_frame`], runs
//!   `wasmcm_runtime::RuntimeInstance::call_export` against the
//!   registered instance, and re-encodes results via
//!   [`crate::codec::encode_frame`]. Same body
//!   [`crate::exports::wasmcm_call_export_v2`] uses on the raw wire.
//! - `RuntimeInstanceImpl::introspect` — delegates to
//!   `wasmcm_tools_core::component_json::emit_json` the same way
//!   [`crate::exports::wasmcm_instance_introspect`] does.
//! - `RuntimeInstanceImpl::verify_world` — delegates to
//!   `wasmcm_tools_core::validate_against::compare_world` the same way
//!   [`crate::exports::wasmcm_instance_verify_world`] does.
//!
//! Nothing on the raw-extern surface changes. Every existing embedder
//! (JVM Endive lane, Rust CLI's `hosts/rust-cm/src/embedder.rs`) keeps
//! calling `wasmcm_alloc` / `wasmcm_parse_v2` /
//! `wasmcm_instantiate_with_imports_v2` / `wasmcm_call_export_v2` /
//! etc. as before. Their sandwich receipts stay green.
//!
//! # Host callback wire
//!
//! On the raw-extern wire, host callbacks come back through
//! `crate::exports::host_callback_dispatch`, which reaches the
//! `env.wasmcm_host_call` extern the JVM Endive lane binds at load
//! time. On the WIT-native wire the embedder does not bind that
//! extern — it binds `wasmos:host/embedder-callbacks.host-call` on the
//! wasmtime linker (see `hosts/rust-cm/src/embedder.rs`). The
//! `host_callback_dispatch_wit` helper below is the WIT-side
//! equivalent — it invokes the wit-bindgen-imported free function
//! `wasmos::host::embedder_callbacks::host_call`, whose implementation
//! is whatever the embedder wired.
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
// ADR-010 Phase 2A: bind against the `runtime-guest` world (see
// `wit/wasmos-host/transport.wit`). Compared to the earlier `embedder`
// world, this one additionally imports `wasmos:host/transport` — the
// CM-native transport interface — so `wit_bindgen` emits importable
// free functions in `wasmos::host::transport::*`. Those are consumed
// by [`crate::host_imports`] to service the raw-shape wrapper surface
// downstream call sites still use.
#[cfg(target_arch = "wasm32")]
wit_bindgen::generate!({
    world: "runtime-guest",
    path: "../../wit/wasmos-host",
    std_feature,
});

#[cfg(target_arch = "wasm32")]
use exports::wasmos::host::embedder_api::{
    Error, ErrorCode, Guest, GuestHostProvider, GuestRuntimeInstance, HostProviderMemory,
    ImportSatisfaction, RuntimeInstance, StringEncoding as WitStringEncoding,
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

    /// WIT-native re-entry channel for the host-func trampoline the
    /// `wasmos:host/transport.host-create-host-func` primitive minted.
    ///
    /// # Why this exists
    ///
    /// On the raw-extern lane a host-side trampoline reaches the guest's
    /// core-Wasm export `wasmcm_dispatch_host_func` directly — the JVM
    /// raw-extern lane (`WasmcmRuntimeGuestLoader.buildHostFuncTrampoline`)
    /// binds it via Chicory and does a pointer-shaped call. On the
    /// WIT-native lane the componentized runtime-guest wraps that core
    /// export inside an inner core module the outer host cannot reach —
    /// verified for `wasmtime::component::Instance` on 47.0.2 (see
    /// `hosts/rust-cm/src/embedder.rs` §"wasmtime API gap for host-func
    /// dispatch back") and for `wasmtime4j-provider`'s
    /// `ComponentInstance` API (see `JvmTransportPrimitives.java`'s
    /// class-level javadoc). This WIT-level export gives the WIT-native
    /// trampolines a well-typed re-entry channel through the same
    /// `host_func_registry` singleton the raw-extern
    /// `wasmcm_dispatch_host_func` consults.
    ///
    /// # Shape parity with the raw-extern wire
    ///
    /// * `callback-id` matches the `u64` id the guest returned from
    ///   `host_func_registry::register` and handed to the host inside
    ///   `host-create-host-func`.
    /// * `args-frame` is a value-frame buffer laid out exactly as the
    ///   raw-extern `wasmcm_dispatch_host_func` expects — `u32 count |
    ///   { u32 tag, u32 pad, u64 lo, u64 hi } * count`. Same 24-byte
    ///   stride so an adapter that already speaks the raw wire's frame
    ///   codec can reuse it verbatim.
    /// * The `Ok` return is the results value frame in the same layout.
    /// * The `Err` return carries the guest-side engine error mapped
    ///   through [`err_of_engine_wit`] onto the WIT
    ///   [`Error`] / [`ErrorCode`] pair — trap-flavoured engine errors
    ///   surface with [`ErrorCode::Trap`], everything else with
    ///   [`ErrorCode::Other`]. A stale `callback-id` surfaces as
    ///   [`ErrorCode::Other`] with the raw wire's identical diagnostic
    ///   ("unknown callback id").
    ///
    /// # No allocator round-trip
    ///
    /// Unlike the raw-extern export the WIT surface owns marshalling
    /// through the Canonical ABI, so the guest never touches the
    /// dispatch-scratch allocator here — `wit-bindgen`'s realloc handles
    /// the crossing on both sides. Frames are `Vec<u8>` in / out.
    fn dispatch_host_callback(
        callback_id: u64,
        args_frame: alloc::vec::Vec<u8>,
    ) -> Result<alloc::vec::Vec<u8>, Error> {
        use crate::host_func_registry;

        // SAFETY: single-threaded registry lookup; the clone releases the
        // borrow before we invoke the callback. Mirrors
        // `crate::exports::wasmcm_dispatch_host_func` verbatim so the two
        // wires share the same closure body.
        let Some(cb) = (unsafe { host_func_registry::get(callback_id) }) else {
            return Err(Error {
                code: ErrorCode::Other,
                message: alloc::format!(
                    "dispatch-host-callback: unknown callback id {callback_id}",
                ),
            });
        };
        let args = decode_value_frame_wit(&args_frame).map_err(|msg| Error {
            code: ErrorCode::Other,
            message: alloc::format!("dispatch-host-callback: {msg}"),
        })?;
        let results = (cb)(&args).map_err(|e| err_of_engine_wit(&e))?;
        Ok(encode_value_frame_wit(&results))
    }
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
            // Holdout-3.5 memory-mode is opt-in — the initial
            // registration carries no memory context. Callers that
            // need memory-mode aggregate signatures call the
            // `attach_memory` companion method below.
            memory: None,
        };
        // SAFETY: `with_state` is single-threaded and non-reentrant.
        // Constructor is a leaf call from the host — no re-entry through
        // the guest during this closure.
        let slot = unsafe { with_state(|state| state.register_host_provider(entry)) };
        Self { slot }
    }

    /// Opt-in memory-mode context registration (Holdout-3.5).
    ///
    /// Mirrors the raw-extern
    /// [`crate::exports::wasmcm_host_provider_attach_memory`]: stashes
    /// a [`wasmcm_runtime::HostCallbackMemory`] on the provider row
    /// so both `wasmcm_instantiate_with_imports_v2` callsites can
    /// hand the runtime a fully-formed memory context on the
    /// [`wasmcm_runtime::ImportedInstance::HostCallback`] variant.
    ///
    /// Additive: providers that never call this keep the pre-memory-
    /// mode behaviour (`memory: None`, opts-derived-only). Replace-
    /// semantics on repeated calls — mirrors the doc-comment on the
    /// WIT surface (`embedder.wit` §host-provider.attach-memory).
    ///
    /// The `mem.memory` / `mem.realloc` fields are opaque `u64`
    /// handles the host owns; the guest re-hydrates them via
    /// [`wasmcm_host_api::MemoryHandle::from_raw`] /
    /// [`wasmcm_host_api::FuncHandle::from_raw`] verbatim — no
    /// interpretation.
    fn attach_memory(&self, mem: HostProviderMemory) {
        use crate::runtime_state::with_state;
        use wasmcm_canonical::StringEncoding;
        use wasmcm_runtime::HostCallbackMemory;

        let ctx = HostCallbackMemory {
            memory: wasmcm_host_api::MemoryHandle::from_raw(mem.memory),
            realloc: wasmcm_host_api::FuncHandle::from_raw(mem.realloc),
            string_encoding: match mem.string_encoding {
                WitStringEncoding::Utf8 => StringEncoding::Utf8,
                WitStringEncoding::Utf16 => StringEncoding::Utf16,
                WitStringEncoding::Latin1OrUtf16 => StringEncoding::Latin1Utf16,
            },
        };
        // SAFETY: leaf borrow, non-reentrant; no callback re-enters
        // the guest during a pure setter.
        let _ = unsafe { with_state(|state| state.attach_host_provider_memory(self.slot, ctx)) };
    }
}

// -----------------------------------------------------------------------------
// runtime-instance resource.
// -----------------------------------------------------------------------------

/// Rep type behind the `wasmos:host/embedder-api@0.1.0#runtime-instance`
/// WIT resource.
///
/// Carries the same [`crate::runtime_state::InstanceHandleGuest`] slot
/// id the raw-extern [`crate::exports::wasmcm_instantiate_v2`] mints —
/// one instance table, two wires (raw externs + this WIT resource).
#[cfg(target_arch = "wasm32")]
pub struct RuntimeInstanceImpl {
    slot: crate::runtime_state::InstanceHandleGuest,
}

#[cfg(target_arch = "wasm32")]
impl GuestRuntimeInstance for RuntimeInstanceImpl {
    /// Parse the caller's component bytes, build a
    /// [`wasmcm_runtime::ImportedInstance::HostCallback`] entry per
    /// [`ImportSatisfaction`] row (keyed on the provider's rep slot),
    /// then delegate to
    /// [`wasmcm_runtime::Runtime::instantiate_with_imports`] on the
    /// singleton [`crate::runtime_state::RuntimeState`]. Mirrors
    /// [`crate::exports::wasmcm_instantiate_with_imports_v2`]'s body.
    fn instantiate(
        component_bytes: alloc::vec::Vec<u8>,
        imports: alloc::vec::Vec<ImportSatisfaction<'_>>,
    ) -> Result<RuntimeInstance, Error> {
        use crate::runtime_state::{with_state, HostProviderHandle};
        use alloc::collections::BTreeMap;
        use alloc::sync::Arc;
        use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance};

        // Route through the v2-stripped reconstruction pass so a
        // caller that shipped a decomposed component gets the same
        // transparent behaviour as the raw-C-ABI `wasmcm_parse_v2`
        // path. Non-stripped inputs incur one Vec::from copy — the
        // parser owns the bytes for its whole IR anyway.
        let reconstructed = match wasmcm_parser::stripped::reconstruct_if_stripped(
            &component_bytes,
            crate::precompiled_registry::lookup_bytes_by_hash,
        ) {
            Ok(v) => v,
            Err(msg) => {
                return Err(Error {
                    code: ErrorCode::InvalidComponent,
                    message: alloc::format!("component reconstruct failed: {msg}"),
                });
            }
        };
        let parsed = match wasmcm_parser::parse(&reconstructed) {
            Ok(c) => c,
            Err(e) => {
                return Err(Error {
                    code: ErrorCode::InvalidComponent,
                    message: alloc::format!("component parse failed: {e}"),
                });
            }
        };
        let arc_parsed = Arc::new(parsed);

        // Resolve each provider's num_funcs + optional attached
        // memory context before entering the long-lived `with_state`
        // closure that owns `&mut RuntimeState` during the
        // runtime.instantiate call.
        let mut resolved: alloc::vec::Vec<(
            alloc::string::String,
            u32,
            u32,
            Option<wasmcm_runtime::HostCallbackMemory>,
        )> = alloc::vec::Vec::with_capacity(imports.len());
        for sat in &imports {
            let provider_impl = sat.provider.get::<HostProviderImpl>();
            let provider_handle = provider_impl.slot.0;
            // SAFETY: leaf borrow; no re-entry.
            let resolved_entry = unsafe {
                with_state(|state| {
                    state
                        .host_provider(HostProviderHandle(provider_handle))
                        .map(|e| (e.num_funcs, e.memory))
                })
            };
            let Some((num_funcs, provider_memory)) = resolved_entry else {
                return Err(Error {
                    code: ErrorCode::UnsatisfiedImport,
                    message: alloc::format!(
                        "import '{}' references unknown host-provider slot {provider_handle}",
                        sat.interface_name,
                    ),
                });
            };
            resolved.push((
                sat.interface_name.clone(),
                provider_handle,
                num_funcs,
                provider_memory,
            ));
        }

        let mut import_map: BTreeMap<alloc::string::String, ImportedInstance<'_>> = BTreeMap::new();
        for (name, provider_handle, num_funcs, provider_memory) in resolved {
            let dispatch: HostCallbackDispatch = Arc::new(move |func_idx, args| {
                host_callback_dispatch_wit(provider_handle, func_idx, args)
            });
            import_map.insert(
                name,
                ImportedInstance::HostCallback {
                    provider_id: HostProviderId(provider_handle),
                    num_funcs,
                    dispatch,
                    // Holdout-3.5 memory-mode: `provider_memory` is
                    // `Some(HostCallbackMemory)` iff the WIT
                    // `host-provider.attach-memory` method was called
                    // on the provider before instantiation (see
                    // `HostProviderImpl::attach_memory` above). `None`
                    // preserves pre-memory-mode behaviour and lets
                    // the runtime fall back to `opts_derived_memory`
                    // (see `wasmcm_runtime::synthesize_canon_lower_func`).
                    memory: provider_memory,
                },
            );
        }

        // Wall 27 (JSPI re-entry safety): drop the `with_state` borrow
        // before `instantiate_with_imports`. Instantiation runs
        // constructor code that can dispatch host callbacks; those
        // can JSPI-suspend the outer stack, and JS-fired re-entrant
        // entry-point calls that reach `with_state` would trap on
        // RefCell double-borrow. Mirrors
        // `crate::exports::wasmcm_instantiate_with_imports_v2`.
        unsafe {
            crate::diag::record(
                crate::diag::op::WIT_INSTANTIATE_ENTER,
                0, // component_handle unavailable here; imports vec length is the discriminator
                import_map.len() as u64,
            );
        }
        let runtime_ptr: *mut wasmcm_runtime::Runtime<crate::host_engine::HostEngineWasm> =
            with_state(|state| &mut state.runtime as *mut _);
        unsafe {
            crate::diag::record(
                crate::diag::op::RAW_PTR_CAPTURE,
                runtime_ptr as usize as u64,
                12, // tag: runtime_ptr (from instantiate)
            );
        }
        // SAFETY: raw pointer to the singleton's `runtime` field.
        // Valid on wasm32-unknown-unknown as long as `GLOBAL.inner` is
        // not cleared during the call — no code path does that.
        let instantiate_result =
            unsafe { (*runtime_ptr).instantiate_with_imports(arc_parsed.clone(), import_map) };
        match instantiate_result {
            Ok(inst) => {
                let handle = with_state(|state| state.register_instance(arc_parsed, inst));
                unsafe {
                    crate::diag::record(crate::diag::op::WIT_INSTANTIATE_EXIT, handle.0 as u64, 1);
                }
                Ok(RuntimeInstance::new(RuntimeInstanceImpl { slot: handle }))
            }
            Err(e) => {
                unsafe {
                    crate::diag::record(crate::diag::op::WIT_INSTANTIATE_EXIT, 0, 0);
                }
                Err(map_runtime_err(&e))
            }
        }
    }

    /// Decode `args` as a canonical value frame, drive
    /// [`wasmcm_runtime::RuntimeInstance::call_export`] against the
    /// registered instance, re-encode results. Mirrors
    /// [`crate::exports::wasmcm_call_export_v2`]'s body.
    fn call_export(
        &self,
        name: alloc::string::String,
        args: alloc::vec::Vec<u8>,
    ) -> Result<alloc::vec::Vec<u8>, Error> {
        use crate::codec;
        use crate::runtime_state::with_state;

        let decoded_args = match codec::decode_frame(&args) {
            Ok(a) => a,
            Err(e) => {
                return Err(Error {
                    code: ErrorCode::Other,
                    message: alloc::format!("call-export: arg frame decode failed: {e:?}"),
                });
            }
        };

        let slot = self.slot.0 as usize;

        // Wall 27 (JSPI re-entry safety): drop the `with_state` borrow
        // before `call_export` so JSPI-suspending host callbacks do
        // not race a re-entering entry-point's `with_state` on the
        // RefCell. Mirrors `crate::exports::wasmcm_call_export_v2`.
        let lookup = with_state(|state| {
            let Some((_, instance)) = state.instances.get_mut(slot).and_then(Option::as_mut) else {
                return None;
            };
            let instance_ptr: *mut wasmcm_runtime::RuntimeInstance = instance;
            let engine_ptr: *mut _ = state.runtime.engine_mut();
            Some((instance_ptr, engine_ptr))
        });
        let Some((instance_ptr, engine_ptr)) = lookup else {
            return Err(Error {
                code: ErrorCode::Other,
                message: alloc::string::String::from("call-export: instance handle out of range"),
            });
        };
        // SAFETY: raw pointers remain valid on wasm32-unknown-unknown
        // (single-threaded) as long as `state.instances` is not
        // reallocated and `GLOBAL.inner` is not cleared. Re-entering
        // callers observed on the adopt pipeline touch neither.
        //
        // Wall 28e diag: pin the raw pointers we're about to hold
        // across a potentially-suspending call so a post-mortem dump
        // shows whether they matched what we captured earlier or
        // moved due to a concurrent Vec growth.
        unsafe {
            crate::diag::record(
                crate::diag::op::WIT_CALL_EXPORT_ENTER,
                slot as u64,
                decoded_args.len() as u64,
            );
            crate::diag::record(
                crate::diag::op::RAW_PTR_CAPTURE,
                instance_ptr as usize as u64,
                10, // tag: instance_ptr
            );
            crate::diag::record(
                crate::diag::op::RAW_PTR_CAPTURE,
                engine_ptr as usize as u64,
                11, // tag: engine_ptr
            );
        }
        let call_result =
            unsafe { (*instance_ptr).call_export(&mut *engine_ptr, &name, &decoded_args) };
        let ok = call_result.is_ok();
        unsafe {
            crate::diag::record(
                crate::diag::op::WIT_CALL_EXPORT_EXIT,
                slot as u64,
                if ok { 1 } else { 0 },
            );
        }
        let out = match call_result {
            Ok(results) => Ok(codec::encode_frame(&results)),
            Err(e) => Err(map_runtime_err(&e)),
        };
        // Wall 28p mitigation: `drop(decoded_args)` at scope end can
        // trip dlmalloc's `validate_size` — same trap-shape observed
        // in `wasmcm_call_export_v2`'s return path. Route the drop
        // through the safe helper. See `crate::drop_safe`.
        crate::drop_safe::drop_component_value_vec(decoded_args);
        out
    }

    /// Emit the instantiated component's WIT surface as a JSON manifest
    /// string. Delegates to
    /// [`wasmcm_tools_core::component_json::emit_json`] — same body
    /// [`crate::exports::wasmcm_instance_introspect`] uses.
    fn introspect(&self) -> alloc::string::String {
        use crate::runtime_state::{with_state, InstanceHandleGuest};
        use wasmcm_tools_core::component_json::emit_json;
        use wasmcm_tools_core::DEFAULT_WORLD_NAME;
        // SAFETY: leaf borrow; pure walker, no engine calls.
        unsafe {
            with_state(
                |state| match state.instance_component(InstanceHandleGuest(self.slot.0)) {
                    Some(component) => emit_json(DEFAULT_WORLD_NAME, component),
                    None => alloc::string::String::new(),
                },
            )
        }
    }

    /// Verify the instantiated component structurally satisfies
    /// `expected_wit`. Delegates to
    /// [`wasmcm_tools_core::validate_against::compare_world`] — same
    /// body [`crate::exports::wasmcm_instance_verify_world`] uses.
    fn verify_world(&self, expected_wit: alloc::string::String) -> Result<(), Error> {
        use crate::runtime_state::{with_state, InstanceHandleGuest};
        use wasmcm_tools_core::validate_against::compare_world;
        use wit_parser::Resolve;

        let mut resolve = Resolve::default();
        let pkg_id = match resolve.push_str("<expected>", &expected_wit) {
            Ok(id) => id,
            Err(e) => {
                return Err(Error {
                    code: ErrorCode::WitMismatch,
                    message: alloc::format!("expected WIT failed to parse: {e:#}"),
                });
            }
        };
        let world_id = match resolve.select_world(&[pkg_id], None) {
            Ok(id) => id,
            Err(e) => {
                return Err(Error {
                    code: ErrorCode::WitMismatch,
                    message: alloc::format!("expected WIT world selection failed: {e:#}"),
                });
            }
        };

        // SAFETY: leaf borrow; pure walker, no engine calls.
        unsafe {
            with_state(|state| {
                let Some(component) = state.instance_component(InstanceHandleGuest(self.slot.0))
                else {
                    return Err(Error {
                        code: ErrorCode::Other,
                        message: alloc::string::String::from(
                            "verify-world: instance handle out of range",
                        ),
                    });
                };
                let issues = compare_world(&resolve, world_id, component);
                if issues.is_empty() {
                    Ok(())
                } else {
                    Err(Error {
                        code: ErrorCode::WitMismatch,
                        message: alloc::format!(
                            "component does not satisfy declared world:\n  {}",
                            issues.join("\n  "),
                        ),
                    })
                }
            })
        }
    }
}

// -----------------------------------------------------------------------------
// Helpers.
// -----------------------------------------------------------------------------

/// Route a host callback through the WIT-imported
/// `wasmos:host/embedder-callbacks.host-call`.
///
/// The dispatcher [`RuntimeInstanceImpl::instantiate`] hands into
/// [`wasmcm_runtime::ImportedInstance::HostCallback`] captures the
/// provider slot id verbatim; when the runtime invokes it during
/// [`RuntimeInstanceImpl::call_export`], the args
/// [`wasmcm_canonical::ComponentValue`] list is encoded via
/// [`crate::codec::encode_frame`], threaded through the WIT-imported
/// host_call, and the returned byte frame is decoded via
/// [`crate::codec::decode_frame`]. Host-side error strings map to
/// [`wasmcm_runtime::RuntimeError::Engine`] over
/// [`wasmcm_host_api::Error::Io`] (matching the raw-extern wire's
/// `host_callback_dispatch` in [`crate::exports`]).
#[cfg(target_arch = "wasm32")]
fn host_callback_dispatch_wit(
    provider_handle: u32,
    func_idx: u32,
    args: &[wasmcm_canonical::ComponentValue],
) -> Result<alloc::vec::Vec<wasmcm_canonical::ComponentValue>, wasmcm_runtime::RuntimeError> {
    dispatch_via_wit(provider_handle, func_idx, args, WitDispatchWire::V1)
}

/// ADR-017 path (b) — WIT-typed dual for the fast path. Mirror of
/// [`host_callback_dispatch_wit`] but routes through `host_call_v2`
/// so an adopter shadowing the fast-path wire receives the call at
/// the `wasmos:host/embedder-callbacks::host-call-v2` slot while
/// the legacy `host-call` remains untouched. Same wire shape and
/// same suspend/resume semantics.
///
/// wasm32-only: wit-bindgen's generated `wasmos::host::embedder_callbacks::*`
/// only exists on wasm32. Non-wasm32 callers should not reach this;
/// `crate::exports::host_callback_dispatch` cfg-gates the feature
/// arm on `target_arch = "wasm32"` so native `cargo test` keeps
/// routing through the raw-extern fallback (which itself no-ops
/// via the `host_stubs` non-wasm32 shim family in
/// [`crate::host_imports`]).
#[cfg(target_arch = "wasm32")]
pub(crate) fn host_callback_dispatch_wit_v2(
    provider_handle: u32,
    func_idx: u32,
    args: &[wasmcm_canonical::ComponentValue],
) -> Result<alloc::vec::Vec<wasmcm_canonical::ComponentValue>, wasmcm_runtime::RuntimeError> {
    dispatch_via_wit(provider_handle, func_idx, args, WitDispatchWire::V2)
}

#[cfg(target_arch = "wasm32")]
#[derive(Copy, Clone)]
enum WitDispatchWire {
    V1,
    V2,
}

#[cfg(target_arch = "wasm32")]
fn dispatch_via_wit(
    provider_handle: u32,
    func_idx: u32,
    args: &[wasmcm_canonical::ComponentValue],
    wire: WitDispatchWire,
) -> Result<alloc::vec::Vec<wasmcm_canonical::ComponentValue>, wasmcm_runtime::RuntimeError> {
    use crate::codec;

    let args_frame = codec::encode_frame(args);
    // Wall 28e diag: the JSPI suspend happens INSIDE embedder_callbacks::host_call.
    // Pin fiber id + call shape before + after so a dump reveals whether the
    // same fiber's state is intact on resume.
    unsafe {
        crate::diag::record(
            crate::diag::op::HOST_CALLBACK_ENTER,
            (u64::from(provider_handle) << 32) | u64::from(func_idx),
            args_frame.len() as u64,
        );
    }
    let result = match wire {
        WitDispatchWire::V1 => {
            wasmos::host::embedder_callbacks::host_call(provider_handle, func_idx, &args_frame)
        }
        WitDispatchWire::V2 => {
            wasmos::host::embedder_callbacks::host_call_v2(provider_handle, func_idx, &args_frame)
        }
    };
    match &result {
        Ok(rf) => unsafe {
            crate::diag::record(
                crate::diag::op::HOST_CALLBACK_EXIT,
                u64::from(provider_handle),
                rf.len() as u64,
            );
        },
        Err(msg) => unsafe {
            crate::diag::record(
                crate::diag::op::HOST_CALLBACK_EXIT,
                u64::from(provider_handle),
                !(msg.len() as u64), // bitwise-not to mark err
            );
        },
    }
    match result {
        Ok(result_frame) => codec::decode_frame(&result_frame).map_err(|e| {
            wasmcm_runtime::RuntimeError::Engine(wasmcm_host_api::Error::Io(alloc::format!(
                "host-call result frame decode failed: {e:?}"
            )))
        }),
        Err(msg) => Err(wasmcm_runtime::RuntimeError::Engine(
            wasmcm_host_api::Error::Io(msg),
        )),
    }
}

// -----------------------------------------------------------------------------
// Value-frame codec (Task 61B).
//
// Same 24-byte-stride layout the raw-extern
// `wasmcm_dispatch_host_func` speaks — `u32 count | { u32 tag,
// u32 pad, u64 lo, u64 hi } * count`. Kept next to the WIT surface so
// the two wires stay observably interchangeable for embedders that
// route their host-func trampoline through this WIT entry point
// instead of the raw core export.
// -----------------------------------------------------------------------------

/// Decode a value-frame buffer into a [`wasmcm_host_api::Value`] list.
///
/// Mirrors [`crate::exports::wasmcm_dispatch_host_func`]'s inner
/// `decode_value_frame` — same wire layout, same error surface
/// (`&'static str` diagnostics the caller wraps into a WIT
/// [`Error`]). Empty frame decodes to an empty vec.
#[cfg(target_arch = "wasm32")]
fn decode_value_frame_wit(
    frame: &[u8],
) -> Result<alloc::vec::Vec<wasmcm_host_api::Value>, &'static str> {
    if frame.is_empty() {
        return Ok(alloc::vec::Vec::new());
    }
    if frame.len() < 4 {
        return Err("value frame too short for count header");
    }
    let count = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    let expected = 4usize
        .checked_add(
            (count as usize)
                .checked_mul(24)
                .ok_or("value frame overflow")?,
        )
        .ok_or("value frame overflow")?;
    if frame.len() < expected {
        return Err("value frame shorter than declared count implies");
    }
    let mut out = alloc::vec::Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = 4 + i * 24;
        let tag = u32::from_le_bytes([
            frame[base],
            frame[base + 1],
            frame[base + 2],
            frame[base + 3],
        ]);
        let lo = u64::from_le_bytes([
            frame[base + 8],
            frame[base + 9],
            frame[base + 10],
            frame[base + 11],
            frame[base + 12],
            frame[base + 13],
            frame[base + 14],
            frame[base + 15],
        ]);
        let hi = u64::from_le_bytes([
            frame[base + 16],
            frame[base + 17],
            frame[base + 18],
            frame[base + 19],
            frame[base + 20],
            frame[base + 21],
            frame[base + 22],
            frame[base + 23],
        ]);
        out.push(decode_wasm_value_wit(tag, lo, hi).ok_or("unknown value tag")?);
    }
    Ok(out)
}

/// Serialise a [`wasmcm_host_api::Value`] list back into the
/// value-frame layout. Symmetric with [`decode_value_frame_wit`].
#[cfg(target_arch = "wasm32")]
fn encode_value_frame_wit(values: &[wasmcm_host_api::Value]) -> alloc::vec::Vec<u8> {
    let count = values.len();
    let mut buf = alloc::vec::Vec::with_capacity(4 + count * 24);
    #[allow(clippy::cast_possible_truncation)]
    buf.extend_from_slice(&(count as u32).to_le_bytes());
    for v in values {
        let (tag, lo, hi) = encode_wasm_value_wit(*v);
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // pad
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&hi.to_le_bytes());
    }
    buf
}

/// Value-type tags — mirror `crate::host_imports::HOST_VT_*` /
/// `hosts/rust-cm/src/embedder.rs::VT_*`. Kept as local constants so
/// this module is self-contained (the `host_imports` block is `#[cfg(target_arch = "wasm32")]`
/// gated but pulling it in here would drag the whole raw-wire surface
/// along for what is a one-line-per-tag mapping).
#[cfg(target_arch = "wasm32")]
const VT_I32: u32 = 0;
#[cfg(target_arch = "wasm32")]
const VT_I64: u32 = 1;
#[cfg(target_arch = "wasm32")]
const VT_F32: u32 = 2;
#[cfg(target_arch = "wasm32")]
const VT_F64: u32 = 3;
#[cfg(target_arch = "wasm32")]
const VT_V128: u32 = 4;
#[cfg(target_arch = "wasm32")]
const VT_FUNCREF: u32 = 5;
#[cfg(target_arch = "wasm32")]
const VT_EXTERNREF: u32 = 6;

#[cfg(target_arch = "wasm32")]
fn encode_wasm_value_wit(v: wasmcm_host_api::Value) -> (u32, u64, u64) {
    match v {
        #[allow(clippy::cast_sign_loss)]
        wasmcm_host_api::Value::I32(x) => (VT_I32, u64::from(x as u32), 0),
        #[allow(clippy::cast_sign_loss)]
        wasmcm_host_api::Value::I64(x) => (VT_I64, x as u64, 0),
        wasmcm_host_api::Value::F32(x) => (VT_F32, u64::from(x.to_bits()), 0),
        wasmcm_host_api::Value::F64(x) => (VT_F64, x.to_bits(), 0),
        #[allow(clippy::cast_possible_truncation)]
        wasmcm_host_api::Value::V128(x) => (VT_V128, x as u64, (x >> 64) as u64),
        wasmcm_host_api::Value::FuncRef(Some(fh)) => (VT_FUNCREF, fh.to_raw(), 0),
        wasmcm_host_api::Value::FuncRef(None) => (VT_FUNCREF, 0, 0),
        wasmcm_host_api::Value::ExternRef(Some(id)) => (VT_EXTERNREF, id, 0),
        wasmcm_host_api::Value::ExternRef(None) => (VT_EXTERNREF, 0, 0),
    }
}

#[cfg(target_arch = "wasm32")]
fn decode_wasm_value_wit(tag: u32, lo: u64, hi: u64) -> Option<wasmcm_host_api::Value> {
    Some(match tag {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        VT_I32 => wasmcm_host_api::Value::I32(lo as u32 as i32),
        #[allow(clippy::cast_possible_wrap)]
        VT_I64 => wasmcm_host_api::Value::I64(lo as i64),
        #[allow(clippy::cast_possible_truncation)]
        VT_F32 => wasmcm_host_api::Value::F32(f32::from_bits(lo as u32)),
        VT_F64 => wasmcm_host_api::Value::F64(f64::from_bits(lo)),
        VT_V128 => wasmcm_host_api::Value::V128((u128::from(hi) << 64) | u128::from(lo)),
        VT_FUNCREF => {
            if lo == 0 {
                wasmcm_host_api::Value::FuncRef(None)
            } else {
                wasmcm_host_api::Value::FuncRef(Some(wasmcm_host_api::FuncHandle::from_raw(lo)))
            }
        }
        VT_EXTERNREF => {
            if lo == 0 {
                wasmcm_host_api::Value::ExternRef(None)
            } else {
                wasmcm_host_api::Value::ExternRef(Some(lo))
            }
        }
        _ => return None,
    })
}

/// Map a [`wasmcm_host_api::Error`] onto the WIT
/// [`Error`] / [`ErrorCode`] pair for the [`Guest::dispatch_host_callback`]
/// return channel. Engine traps surface as [`ErrorCode::Trap`];
/// [`wasmcm_host_api::Error::Io`] and everything else surface as
/// [`ErrorCode::Other`] with the message text preserved verbatim so an
/// embedder that pattern-matches the raw wire's trap tags can still find
/// its receipt string.
#[cfg(target_arch = "wasm32")]
fn err_of_engine_wit(e: &wasmcm_host_api::Error) -> Error {
    let (code, message) = match e {
        wasmcm_host_api::Error::Trap(code) => {
            (ErrorCode::Trap, alloc::format!("engine trap: {code:?}"))
        }
        wasmcm_host_api::Error::InvalidHandle => (
            ErrorCode::Other,
            alloc::string::String::from("engine: invalid handle"),
        ),
        wasmcm_host_api::Error::Malformed(s)
        | wasmcm_host_api::Error::Invalid(s)
        | wasmcm_host_api::Error::Unlinkable(s)
        | wasmcm_host_api::Error::Uninstantiable(s)
        | wasmcm_host_api::Error::Compile(s)
        | wasmcm_host_api::Error::UnsupportedFeature(s)
        | wasmcm_host_api::Error::Io(s) => (ErrorCode::Other, alloc::format!("engine: {s}")),
    };
    Error { code, message }
}

/// Map a [`wasmcm_runtime::RuntimeError`] onto the WIT
/// [`Error`] / [`ErrorCode`] pair. Category-aware where the runtime
/// distinguishes cleanly (`Unsupported` / `MissingExport` / etc.);
/// engine traps fold to [`ErrorCode::Trap`], everything else to
/// [`ErrorCode::Other`].
#[cfg(target_arch = "wasm32")]
fn map_runtime_err(e: &wasmcm_runtime::RuntimeError) -> Error {
    use wasmcm_runtime::RuntimeError;
    let (code, message) = match e {
        RuntimeError::UnsatisfiedImport { name } => (
            ErrorCode::UnsatisfiedImport,
            alloc::format!("unsatisfied import: {name}"),
        ),
        RuntimeError::ImportedExportMissing {
            import_name,
            export_name,
        } => (
            ErrorCode::UnsatisfiedImport,
            alloc::format!("import '{import_name}' satisfier missing export '{export_name}'"),
        ),
        RuntimeError::MissingExport(n) => (
            ErrorCode::MissingExport,
            alloc::format!("missing export: {n}"),
        ),
        RuntimeError::Engine(inner) => match inner {
            wasmcm_host_api::Error::Malformed(s) | wasmcm_host_api::Error::Invalid(s) => {
                (ErrorCode::InvalidComponent, alloc::format!("engine: {s}"))
            }
            wasmcm_host_api::Error::Trap(_) => {
                (ErrorCode::Trap, alloc::format!("engine trap: {inner:?}"))
            }
            wasmcm_host_api::Error::Io(s) => {
                // I/O from a host-callback dispatch surfaces as
                // host-callback-failed; other I/O keeps `other`.
                (
                    ErrorCode::HostCallbackFailed,
                    alloc::format!("host-callback: {s}"),
                )
            }
            other => (ErrorCode::Other, alloc::format!("engine: {other:?}")),
        },
        other => (ErrorCode::Other, alloc::format!("{other}")),
    };
    Error { code, message }
}

#[cfg(target_arch = "wasm32")]
export!(Component);
