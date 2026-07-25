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
//! # ADR-008 status — all four methods wired
//!
//! - [`HostProviderImpl::new`] — delegates to
//!   [`RuntimeState::register_host_provider`] and stashes the returned
//!   `u32` slot id inside the resource's rep (Task 36).
//! - [`RuntimeInstanceImpl::instantiate`] — parses `component-bytes` via
//!   [`wasmcm_parser::parse`], builds an
//!   [`wasmcm_runtime::ImportedInstance::HostCallback`] per
//!   [`ImportSatisfaction`] (each dispatcher closure reaches
//!   [`host_callback_dispatch_wit`], which routes through the WIT
//!   `embedder-callbacks.host-call` import — the host's linker satisfies
//!   it), then calls
//!   [`wasmcm_runtime::Runtime::instantiate_with_imports`] and mints a
//!   [`RuntimeInstance`] wrapping a fresh
//!   [`crate::runtime_state::InstanceHandleGuest`].
//! - [`RuntimeInstanceImpl::call_export`] — decodes the argument frame
//!   via [`crate::codec::decode_frame`], runs
//!   [`wasmcm_runtime::RuntimeInstance::call_export`] against the
//!   registered instance, and re-encodes results via
//!   [`crate::codec::encode_frame`]. Same body
//!   [`crate::exports::wasmcm_call_export_v2`] uses on the raw wire.
//! - [`RuntimeInstanceImpl::introspect`] — delegates to
//!   [`wasmcm_tools_core::component_json::emit_json`] the same way
//!   [`crate::exports::wasmcm_instance_introspect`] does.
//! - [`RuntimeInstanceImpl::verify_world`] — delegates to
//!   [`wasmcm_tools_core::validate_against::compare_world`] the same way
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
//! [`crate::exports::host_callback_dispatch`], which reaches the
//! `env.wasmcm_host_call` extern the JVM Endive lane binds at load
//! time. On the WIT-native wire the embedder does not bind that
//! extern — it binds `wasmos:host/embedder-callbacks.host-call` on the
//! wasmtime linker (see `hosts/rust-cm/src/embedder.rs`). The
//! [`host_callback_dispatch_wit`] helper below is the WIT-side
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

        let parsed = match wasmcm_parser::parse(&component_bytes) {
            Ok(c) => c,
            Err(e) => {
                return Err(Error {
                    code: ErrorCode::InvalidComponent,
                    message: alloc::format!("component parse failed: {e}"),
                });
            }
        };
        let arc_parsed = Arc::new(parsed);

        // Resolve each provider's num_funcs before entering the
        // long-lived `with_state` closure that owns `&mut RuntimeState`
        // during the runtime.instantiate call.
        let mut resolved: alloc::vec::Vec<(alloc::string::String, u32, u32)> =
            alloc::vec::Vec::with_capacity(imports.len());
        for sat in &imports {
            let provider_impl = sat.provider.get::<HostProviderImpl>();
            let provider_handle = provider_impl.slot.0;
            // SAFETY: leaf borrow; no re-entry.
            let num_funcs = unsafe {
                with_state(|state| {
                    state
                        .host_provider(HostProviderHandle(provider_handle))
                        .map(|e| e.num_funcs)
                })
            };
            let Some(num_funcs) = num_funcs else {
                return Err(Error {
                    code: ErrorCode::UnsatisfiedImport,
                    message: alloc::format!(
                        "import '{}' references unknown host-provider slot {provider_handle}",
                        sat.interface_name,
                    ),
                });
            };
            resolved.push((sat.interface_name.clone(), provider_handle, num_funcs));
        }

        let mut import_map: BTreeMap<alloc::string::String, ImportedInstance<'_>> =
            BTreeMap::new();
        for (name, provider_handle, num_funcs) in resolved {
            let dispatch: HostCallbackDispatch = Arc::new(move |func_idx, args| {
                host_callback_dispatch_wit(provider_handle, func_idx, args)
            });
            import_map.insert(
                name,
                ImportedInstance::HostCallback {
                    provider_id: HostProviderId(provider_handle),
                    num_funcs,
                    dispatch,
                },
            );
        }

        // SAFETY: single-threaded, leaf. Post-ADR-010 Phase 2A the
        // runtime call reaches `wasmos:host/transport@0.1.0` imports
        // via `wit_bindgen::generate!` (see `crate::host_imports`);
        // whatever failure the embedder surfaces from those calls
        // propagates back through `Error` here.
        unsafe {
            with_state(|state| {
                match state
                    .runtime
                    .instantiate_with_imports(arc_parsed.clone(), import_map)
                {
                    Ok(inst) => {
                        let handle = state.register_instance(arc_parsed, inst);
                        Ok(RuntimeInstance::new(RuntimeInstanceImpl { slot: handle }))
                    }
                    Err(e) => Err(map_runtime_err(&e)),
                }
            })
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

        // SAFETY: single-threaded, leaf. See `instantiate` for the
        // env-import ceiling note.
        unsafe {
            with_state(|state| {
                let Some((_, instance)) =
                    state.instances.get_mut(slot).and_then(Option::as_mut)
                else {
                    return Err(Error {
                        code: ErrorCode::Other,
                        message: alloc::string::String::from(
                            "call-export: instance handle out of range",
                        ),
                    });
                };
                let engine_ptr: *mut _ = state.runtime.engine_mut();
                match instance.call_export(&mut *engine_ptr, &name, &decoded_args) {
                    Ok(results) => Ok(codec::encode_frame(&results)),
                    Err(e) => Err(map_runtime_err(&e)),
                }
            })
        }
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
    use crate::codec;

    let args_frame = codec::encode_frame(args);
    match wasmos::host::embedder_callbacks::host_call(provider_handle, func_idx, &args_frame) {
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
            alloc::format!(
                "import '{import_name}' satisfier missing export '{export_name}'"
            ),
        ),
        RuntimeError::MissingExport(n) => {
            (ErrorCode::MissingExport, alloc::format!("missing export: {n}"))
        }
        RuntimeError::Engine(inner) => match inner {
            wasmcm_host_api::Error::Malformed(s) | wasmcm_host_api::Error::Invalid(s) => (
                ErrorCode::InvalidComponent,
                alloc::format!("engine: {s}"),
            ),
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
