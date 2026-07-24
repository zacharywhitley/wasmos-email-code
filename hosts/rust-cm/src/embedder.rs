//! `wasmos:host/embedder@0.1.0` — ADR-006 embedder implementation.
//!
//! This is the Rust-lane equivalent of the JVM lane's
//! `run.tegmentum.wasip2.endive.WasmcmEmbedderRuntime`. It loads
//! `wasmcm_runtime_guest.wasm` on a `wasmtime` core engine, wires the
//! 47 `env.host_*` primitives from `wasmcm-host-rust`, and layers a
//! host-callback router on top of `env.wasmcm_host_call` so that
//! component-level imports satisfied through
//! [`ImportSatisfaction`]s dispatch back to the caller's
//! [`EmbedderCallbacks`] impl.
//!
//! # Binding choice
//!
//! ADR-006 specifies that each embedder consumes
//! `wit/wasmos-host/embedder.wit` through a per-language bindgen and
//! implements one hand-written `wasmos_start` shim on top. For Rust
//! we hand-rolled the type layer:
//!
//! * `wit-bindgen 0.36` targets **guest-role** codegen — irrelevant
//!   here; the embedder is the host of the runtime-guest blob, not a
//!   guest of the embedder WIT.
//! * `wasmtime::component::bindgen!` targets **host-role** codegen
//!   for a *component-model component*. `wasmcm_runtime_guest.wasm`
//!   is a core-wasm module with a stable C ABI (`wasmcm_alloc`,
//!   `wasmcm_parse_v2`, `wasmcm_instantiate_with_imports_v2`,
//!   `wasmcm_call_export_v2`, `wasmcm_register_host_provider`, …).
//!   Component-role bindgen would look for canonical-ABI lifts on
//!   `runtime-instance.instantiate` / `.call-export` — those exist
//!   as the *conceptual* WIT surface, not on the binary itself.
//!
//! The WIT record/enum/resource types are trivial (four records, one
//! enum, one trait). Hand-translating them here keeps the binding
//! layer honest about what is bindgen-generated vs. what is manual
//! — and matches the ADR-006 §"binding options per embedder" fallback
//! the JVM lane also takes when a codegen doesn't cover the shape.

use std::sync::{Arc, Mutex};

use wasmcm_host::{install_primitives, HostState};
use wasmtime::{AsContextMut, Caller, Engine, Instance, Linker, Memory, Module, Store};

// ---------------------------------------------------------------------------
// Guest-side error-tag constants — mirror
// `wasmcm_runtime_guest::host_imports::HOST_ERR_*`. Copied here to
// avoid a dependency on the guest crate.
// ---------------------------------------------------------------------------

const HOST_OK: u32 = 0;
const HOST_ERR_MALFORMED: u32 = 1;
const HOST_ERR_INVALID: u32 = 2;
const HOST_ERR_UNLINKABLE: u32 = 3;
const HOST_ERR_UNINSTANTIABLE: u32 = 4;
const HOST_ERR_COMPILE: u32 = 5;
const HOST_ERR_TRAP: u32 = 6;
#[allow(dead_code)]
const HOST_ERR_UNSUPPORTED: u32 = 7;
const HOST_ERR_INVALID_HANDLE: u32 = 8;
const HOST_ERR_IO: u32 = 9;

// Extern-binding kinds — mirror
// `wasmcm_runtime_guest::host_imports::HOST_EBK_*`. Used only by the
// `host_instantiate_with_imports` shim below.
const HOST_EBK_CORE_FUNC: u32 = 1;
const HOST_EBK_MEMORY: u32 = 2;
const HOST_EBK_TABLE: u32 = 3;
const HOST_EBK_GLOBAL: u32 = 4;

// Value-type tags — mirror
// `wasmcm_runtime_guest::host_imports::HOST_VT_*`. Used by the
// value-frame codec (host_create_host_func trampoline + host_call).
const HOST_VT_I32: u32 = 0;
const HOST_VT_I64: u32 = 1;
const HOST_VT_F32: u32 = 2;
const HOST_VT_F64: u32 = 3;
const HOST_VT_V128: u32 = 4;
const HOST_VT_FUNCREF: u32 = 5;
const HOST_VT_EXTERNREF: u32 = 6;

// Synthetic-func handle bit. `wasmcm-host-rust`'s `HandleTable`
// allocates small u64 slot ids starting at 1; we reserve the top bit
// for handles minted by `dispatch_host_create_host_func` so
// `host_instantiate_with_imports` can distinguish them from
// instance-derived funcs.
const SYNTH_HANDLE_BASE: u64 = 0x8000_0000_0000_0000;

/// Registry of `wasmtime::Func` handles synthesised by
/// `env.host_create_host_func`. Shared between the create-hook and the
/// `host_instantiate_with_imports` override so the latter can bind
/// them as `wasmtime::Extern::Func`. Each `wasmtime::Func` lives in
/// the same `Store` the trampoline was created on, which is also the
/// `Store` that later drives `Instance::new` — this is safe because
/// we install both closures on the same `Linker<HostState>` before
/// instantiating the runtime-guest and everything runs on one store.
type SynthMap = Arc<Mutex<std::collections::HashMap<u64, wasmtime::Func>>>;

fn new_synth_map() -> SynthMap {
    Arc::new(Mutex::new(std::collections::HashMap::new()))
}

// ---------------------------------------------------------------------------
// WIT type layer.
// ---------------------------------------------------------------------------

/// Mirrors `enum error-code` on `world embedder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    /// Bytes did not parse/validate as a Component Model binary.
    InvalidComponent,
    /// A component import name was not satisfied by any `imports`
    /// entry passed to `instantiate`.
    UnsatisfiedImport,
    /// `call-export` invoked with a name absent from the instance's
    /// export list.
    MissingExport,
    /// A host-side dispatcher (via
    /// [`EmbedderCallbacks::host_call`]) returned an error.
    HostCallbackFailed,
    /// Guest execution trapped.
    Trap,
    /// `verify-world` found a structural mismatch.
    WitMismatch,
    /// Catch-all — prefer a specific variant when the category is
    /// known.
    Other,
}

/// Mirrors `record error`.
#[derive(Clone, Debug)]
pub struct Error {
    /// Coded reason.
    pub code: ErrorCode,
    /// Free-form diagnostic message.
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

fn err(code: ErrorCode, message: impl Into<String>) -> Error {
    Error { code, message: message.into() }
}

fn map_wasmtime<T: std::fmt::Display>(code: ErrorCode) -> impl FnOnce(T) -> Error {
    move |e| err(code, e.to_string())
}

/// Map a 16-byte guest err-slot tag onto an ADR-006 [`ErrorCode`].
/// Mirrors `WasmcmEmbedderRuntime.mapGuestErrorCode` on the JVM lane.
fn code_from_tag(tag: u32) -> ErrorCode {
    match tag {
        HOST_ERR_MALFORMED | HOST_ERR_INVALID | HOST_ERR_COMPILE => ErrorCode::InvalidComponent,
        HOST_ERR_UNLINKABLE => ErrorCode::UnsatisfiedImport,
        HOST_ERR_UNINSTANTIABLE | HOST_ERR_TRAP => ErrorCode::Trap,
        HOST_ERR_IO => ErrorCode::HostCallbackFailed,
        _ => ErrorCode::Other,
    }
}

/// Mirrors `resource host-provider`. Opaque `u32` handle allocated by
/// the guest through `wasmcm_register_host_provider`; kept alive for
/// the lifetime of the owning [`EmbedderRuntime`].
#[derive(Clone, Debug)]
pub struct HostProvider {
    /// The opaque handle the guest returned. Copied verbatim into
    /// the imports frame passed to `instantiate`.
    pub handle: u32,
}

/// Mirrors `record import-satisfaction`.
///
/// Borrows the provider so callers can express `sat.provider(...)`
/// without transferring ownership of a `HostProvider` slot they may
/// want to register against multiple interfaces.
pub struct ImportSatisfaction<'a> {
    /// Fully-qualified interface name (e.g.
    /// `"wasip2:host/primitives@0.1.0"`).
    pub interface_name: String,
    /// Reference to the provider satisfying the interface.
    pub provider: &'a HostProvider,
}

impl<'a> ImportSatisfaction<'a> {
    /// Convenience constructor to mirror the JVM-lane record.
    #[must_use]
    pub fn new(interface_name: impl Into<String>, provider: &'a HostProvider) -> Self {
        Self {
            interface_name: interface_name.into(),
            provider,
        }
    }
}

/// Mirrors `interface embedder-callbacks`. The host implements this
/// trait and hands an `Arc<Self>` to [`EmbedderRuntime::start`]; the
/// runtime routes every guest-side host-call, monotonic-clock read,
/// and random-byte request back through this trait.
///
/// The wasi-p2 sandwich only exercises `host_call`; the other two
/// methods are exposed for parity with the JVM lane and for future
/// runtime-guest builds that read monotonic time or random bytes
/// directly.
pub trait EmbedderCallbacks: Send + Sync {
    /// Route a guest-triggered host call. `provider_handle` is the
    /// handle a prior `register_host_provider` returned; `func_idx`
    /// selects a slot inside the interface (WIT declaration order);
    /// `args` is a `wasmcm-codec`-encoded frame (`u32 total_bytes | u32
    /// count | value*`). The implementer returns a frame in the same
    /// shape or an `Err(String)` — an error surfaces to the caller of
    /// [`RuntimeInstance::call_export`] as
    /// [`ErrorCode::HostCallbackFailed`].
    ///
    /// # Errors
    /// Returns a message that will be copied into the guest err-slot
    /// under `HOST_ERR_IO` and surfaced to the caller of
    /// [`RuntimeInstance::call_export`].
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        args: &[u8],
    ) -> Result<Vec<u8>, String>;

    /// Monotonic nanoseconds since an unspecified epoch. Default
    /// implementation uses [`std::time::Instant`] anchored on
    /// construction.
    fn now_monotonic_ns(&self) -> u64;

    /// Fill `len` bytes with cryptographic randomness. Return an empty
    /// vec to signal unavailable — guest will fall back to a
    /// deterministic seed.
    fn read_random(&self, len: u32) -> Vec<u8>;
}

// ---------------------------------------------------------------------------
// Runtime.
// ---------------------------------------------------------------------------

struct RuntimeInner {
    store: Store<HostState>,
    guest: Instance,
    // Held to enforce ownership; the guest holds an Instance handle
    // out of it and outlives every RuntimeInstance we hand back to
    // callers.
    _callbacks: Arc<dyn EmbedderCallbacks>,
}

/// The `wasmos_start` shim's return value — the object the embedder
/// hands out to application code. Owns the runtime-guest instance +
/// callback registry; every operation on a [`RuntimeInstance`] or
/// [`HostProvider`] flows through this via `Arc<Mutex<RuntimeInner>>`.
#[derive(Clone)]
pub struct EmbedderRuntime {
    inner: Arc<Mutex<RuntimeInner>>,
}

impl EmbedderRuntime {
    /// `wasmos_start` — build the runtime, install every host
    /// primitive, override `env.wasmcm_host_call` with the router
    /// that dispatches through `callbacks`, then instantiate the
    /// runtime-guest blob.
    ///
    /// # Errors
    /// Returns [`ErrorCode::InvalidComponent`] on a bad guest blob
    /// (parse/validate), [`ErrorCode::Other`] on any other wasmtime
    /// failure surfaced during setup or instantiation.
    #[allow(clippy::too_many_lines)]
    pub fn start(
        guest_bytes: &[u8],
        callbacks: Arc<dyn EmbedderCallbacks>,
    ) -> Result<Self, Error> {
        let engine = Engine::default();
        let mut store = Store::new(&engine, HostState::new(engine.clone()));
        let mut linker: Linker<HostState> = Linker::new(&engine);
        install_primitives(&mut linker).map_err(map_wasmtime(ErrorCode::Other))?;
        linker.allow_shadowing(true);

        // Override the stubbed `env.wasmcm_host_call` from
        // wasmcm-host-rust with a router that decodes the args frame
        // out of guest memory, dispatches to `callbacks.host_call`,
        // and writes the result frame back through the guest's own
        // `wasmcm_alloc`.
        let cbs = callbacks.clone();
        linker
            .func_wrap(
                "env",
                "wasmcm_host_call",
                move |caller: Caller<'_, HostState>,
                      provider_handle: u32,
                      func_idx: u32,
                      args_ptr: u32,
                      args_len: u32,
                      out_rp_slot: u32,
                      out_rl_slot: u32,
                      err_ptr: u32|
                      -> u32 {
                    dispatch_host_call(
                        caller,
                        cbs.as_ref(),
                        provider_handle,
                        func_idx,
                        args_ptr,
                        args_len,
                        out_rp_slot,
                        out_rl_slot,
                        err_ptr,
                    )
                },
            )
            .map_err(map_wasmtime(ErrorCode::Other))?;

        // Synthetic-func registry — populated by our
        // `host_create_host_func` override, consulted by our
        // `host_instantiate_with_imports` override when the imports
        // frame carries a synthetic-func handle.
        let synth = new_synth_map();

        // Shadow env.host_instantiate — same semantics as
        // wasmcm-host-rust's stub, but auto-satisfies missing func
        // imports with traps via `Linker::define_unknown_imports_as_traps`.
        // The runtime treats a core-instance with empty
        // `CoreInstance::Instantiate.args` as "instantiate with no
        // wiring", which fails on wasmtime's strict `Instance::new`
        // when the module actually declares imports. Endive tolerates
        // this by lazy-binding unknown imports to trap stubs; we mirror
        // that behavior so the runtime's shim-composition path lights up.
        let engine_for_inst = engine.clone();
        linker
            .func_wrap(
                "env",
                "host_instantiate",
                move |mut caller: Caller<'_, HostState>,
                      module_handle: u64,
                      _imports_frame_ptr: u32,
                      _imports_frame_len: u32,
                      out_err_ptr: u32|
                      -> u64 {
                    let Some(mem) = caller
                        .get_export("memory")
                        .and_then(wasmtime::Extern::into_memory)
                    else {
                        return 0;
                    };
                    let Some(rec) = caller.data().modules.get(module_handle) else {
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, "");
                        return 0;
                    };
                    // Use a fresh Linker with default-value fallbacks
                    // for unresolved imports. Endive's `Instance.builder`
                    // silently satisfies missing imports on the JVM
                    // lane; wasmtime is strict, so we replicate the
                    // permissive shape via `define_unknown_imports_as_default_values`
                    // (funcs return zero/null, memories/tables/globals
                    // get default-typed values). See the M11 note in
                    // hosts/rust-cm/tests/sandwich.rs for the resulting
                    // wire behavior in the composed sandwich.
                    let mut sublinker: wasmtime::Linker<HostState> =
                        wasmtime::Linker::new(&engine_for_inst);
                    if let Err(e) = sublinker.define_unknown_imports_as_default_values(
                        caller.as_context_mut(),
                        &rec.module,
                    ) {
                        let msg = e.to_string();
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
                        return 0;
                    }
                    match sublinker.instantiate(caller.as_context_mut(), &rec.module) {
                        Ok(inst) => caller.data_mut().instances.insert(inst),
                        Err(e) => {
                            let msg = e.to_string();
                            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
                            0
                        }
                    }
                },
            )
            .map_err(map_wasmtime(ErrorCode::Other))?;

        // Shadow `env.host_create_host_func` — wasmcm-host-rust's stub
        // returns HOST_ERR_UNSUPPORTED. The runtime's
        // `synthesize_canon_lower_func` calls this primitive whenever
        // a canon-lower ordinal needs a concrete core-Func handle to
        // hand into a sub-instance's imports; the sandwich hits it
        // once per `wasip2:host/primitives` slot.
        {
            let synth_for_creator = synth.clone();
            linker
                .func_wrap(
                    "env",
                    "host_create_host_func",
                    move |mut caller: Caller<'_, HostState>,
                          callback_id: u64,
                          ty_ptr: u32,
                          ty_len: u32,
                          err_ptr: u32|
                          -> u64 {
                        dispatch_host_create_host_func(
                            &mut caller,
                            &synth_for_creator,
                            callback_id,
                            ty_ptr,
                            ty_len,
                            err_ptr,
                        )
                    },
                )
                .map_err(map_wasmtime(ErrorCode::Other))?;
        }

        // Shadow `env.host_instantiate_with_imports` — wasmcm-host-rust
        // ships a stub that returns HOST_ERR_UNSUPPORTED for any
        // non-empty imports frame. The sandwich composition drives
        // this primitive with a real imports list every time the
        // runtime-guest binds a canon-lower shim; without a working
        // implementation the full sandwich collapses at the first
        // extern binding attempt.
        {
            let synth_for_inst = synth.clone();
            linker
                .func_wrap(
                    "env",
                    "host_instantiate_with_imports",
                    move |caller: Caller<'_, HostState>,
                          module_handle: u64,
                          imports_frame_ptr: u32,
                          imports_frame_len: u32,
                          out_err_ptr: u32|
                          -> u64 {
                        dispatch_host_instantiate_with_imports(
                            caller,
                            &synth_for_inst,
                            module_handle,
                            imports_frame_ptr,
                            imports_frame_len,
                            out_err_ptr,
                        )
                    },
                )
                .map_err(map_wasmtime(ErrorCode::Other))?;
        }

        let module = Module::from_binary(&engine, guest_bytes).map_err(|e| Error {
            code: ErrorCode::InvalidComponent,
            message: format!("runtime-guest blob did not parse: {e}"),
        })?;
        let inst = linker
            .instantiate(&mut store, &module)
            .map_err(map_wasmtime(ErrorCode::Other))?;
        store.data_mut().runtime_guest = Some(inst);
        Ok(Self {
            inner: Arc::new(Mutex::new(RuntimeInner {
                store,
                guest: inst,
                _callbacks: callbacks,
            })),
        })
    }

    /// Register a host-implemented interface with the guest. Mirrors
    /// `host-provider.constructor(interface-name, num-funcs)` from the
    /// WIT — allocates a name buffer in guest memory, drives
    /// `wasmcm_register_host_provider`, and returns the opaque handle.
    ///
    /// # Errors
    /// Surfaces the guest's error slot as an [`Error`] with the
    /// matching [`ErrorCode`].
    pub fn register_host_provider(
        &self,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<HostProvider, Error> {
        let mut inner = self.inner.lock().map_err(|e| err(ErrorCode::Other, e.to_string()))?;
        let name_bytes = interface_name.as_bytes();
        let name_ptr = guest_alloc(&mut inner, name_bytes.len(), 1)?;
        let write_result = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let memory = guest_memory(*guest, &mut *store)?;
            memory
                .write(&mut *store, name_ptr as usize, name_bytes)
                .map_err(map_wasmtime(ErrorCode::Other))
        };
        if let Err(e) = write_result {
            let _ = guest_free(&mut inner, name_ptr, u32::try_from(name_bytes.len()).unwrap_or(0));
            return Err(e);
        }
        let err_ptr = guest_alloc(&mut inner, 16, 4)?;
        guest_zero(&mut inner, err_ptr, 16)?;

        let handle = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let register = guest
                .get_typed_func::<(u32, u32, u32, u32), u32>(
                    &mut *store,
                    "wasmcm_register_host_provider",
                )
                .map_err(map_wasmtime(ErrorCode::Other))?;
            register
                .call(
                    &mut *store,
                    (
                        name_ptr,
                        u32::try_from(name_bytes.len()).unwrap_or(u32::MAX),
                        num_funcs,
                        err_ptr,
                    ),
                )
                .map_err(map_wasmtime(ErrorCode::Other))?
        };
        let err_res = check_guest_err(&mut inner, err_ptr, "wasmcm_register_host_provider");
        let _ = guest_free(&mut inner, err_ptr, 16);
        let _ = guest_free(&mut inner, name_ptr, u32::try_from(name_bytes.len()).unwrap_or(0));
        err_res?;
        Ok(HostProvider { handle })
    }

    /// Load, validate, and instantiate a component through the
    /// runtime-guest. Mirrors `runtime-instance.instantiate`.
    ///
    /// # Errors
    /// Surfaces the guest err-slot as an [`Error`].
    pub fn instantiate(
        &self,
        component_bytes: &[u8],
        imports: &[ImportSatisfaction<'_>],
    ) -> Result<RuntimeInstance, Error> {
        let component_handle = self.parse_component(component_bytes)?;
        let instance_handle = self.instantiate_with_imports(component_handle, imports)?;
        Ok(RuntimeInstance {
            runtime: self.clone(),
            handle: instance_handle,
        })
    }

    fn parse_component(&self, bytes: &[u8]) -> Result<u32, Error> {
        let mut inner = self.inner.lock().map_err(|e| err(ErrorCode::Other, e.to_string()))?;
        let bytes_ptr = guest_alloc(&mut inner, bytes.len(), 1)?;
        let write_res = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let memory = guest_memory(*guest, &mut *store)?;
            memory
                .write(&mut *store, bytes_ptr as usize, bytes)
                .map_err(map_wasmtime(ErrorCode::Other))
        };
        if let Err(e) = write_res {
            let _ = guest_free(&mut inner, bytes_ptr, u32::try_from(bytes.len()).unwrap_or(0));
            return Err(e);
        }
        let err_ptr = guest_alloc(&mut inner, 16, 4)?;
        guest_zero(&mut inner, err_ptr, 16)?;
        let handle = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let parse = guest
                .get_typed_func::<(u32, u32, u32), u32>(&mut *store, "wasmcm_parse_v2")
                .map_err(map_wasmtime(ErrorCode::Other))?;
            parse
                .call(
                    &mut *store,
                    (bytes_ptr, u32::try_from(bytes.len()).unwrap_or(u32::MAX), err_ptr),
                )
                .map_err(map_wasmtime(ErrorCode::Other))?
        };
        let err_res = check_guest_err(&mut inner, err_ptr, "wasmcm_parse_v2");
        let _ = guest_free(&mut inner, err_ptr, 16);
        let _ = guest_free(&mut inner, bytes_ptr, u32::try_from(bytes.len()).unwrap_or(0));
        err_res?;
        Ok(handle)
    }

    #[allow(clippy::too_many_lines)]
    fn instantiate_with_imports(
        &self,
        component_handle: u32,
        imports: &[ImportSatisfaction<'_>],
    ) -> Result<u32, Error> {
        let mut inner = self.inner.lock().map_err(|e| err(ErrorCode::Other, e.to_string()))?;
        if imports.is_empty() {
            let err_ptr = guest_alloc(&mut inner, 16, 4)?;
            guest_zero(&mut inner, err_ptr, 16)?;
            let handle = {
                let RuntimeInner { store, guest, .. } = &mut *inner;
                let inst = guest
                    .get_typed_func::<(u32, u32), u32>(&mut *store, "wasmcm_instantiate_v2")
                    .map_err(map_wasmtime(ErrorCode::Other))?;
                inst.call(&mut *store, (component_handle, err_ptr))
                    .map_err(map_wasmtime(ErrorCode::Other))?
            };
            let err_res = check_guest_err(&mut inner, err_ptr, "wasmcm_instantiate_v2");
            let _ = guest_free(&mut inner, err_ptr, 16);
            err_res?;
            return Ok(handle);
        }

        // Wire encoding of imports frame:
        //   u32 count | { u32 name_ptr, u32 name_len, u32 provider_handle } * count.
        // Allocate the name buffers first, then the frame; free LIFO on
        // exit.
        let count = u32::try_from(imports.len()).unwrap_or(u32::MAX);
        let frame_len = 4 + 12 * imports.len();
        let mut name_allocs: Vec<(u32, u32)> = Vec::with_capacity(imports.len());
        for sat in imports {
            let bytes = sat.interface_name.as_bytes();
            let ptr = match guest_alloc(&mut inner, bytes.len(), 1) {
                Ok(p) => p,
                Err(e) => {
                    for (p, len) in name_allocs.into_iter().rev() {
                        let _ = guest_free(&mut inner, p, len);
                    }
                    return Err(e);
                }
            };
            {
                let RuntimeInner { store, guest, .. } = &mut *inner;
                let memory = match guest_memory(*guest, &mut *store) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = guest_free_raw(guest, store, ptr, u32::try_from(bytes.len()).unwrap_or(0));
                        for (p, len) in name_allocs.into_iter().rev() {
                            let _ = guest_free_raw(guest, store, p, len);
                        }
                        return Err(e);
                    }
                };
                if let Err(e) = memory.write(&mut *store, ptr as usize, bytes) {
                    let _ = guest_free_raw(guest, store, ptr, u32::try_from(bytes.len()).unwrap_or(0));
                    for (p, len) in name_allocs.into_iter().rev() {
                        let _ = guest_free_raw(guest, store, p, len);
                    }
                    return Err(err(ErrorCode::Other, e.to_string()));
                }
            }
            name_allocs.push((ptr, u32::try_from(bytes.len()).unwrap_or(u32::MAX)));
        }
        // Allocate + write the frame.
        let frame_ptr = match guest_alloc(&mut inner, frame_len, 4) {
            Ok(p) => p,
            Err(e) => {
                for (p, len) in name_allocs.into_iter().rev() {
                    let _ = guest_free(&mut inner, p, len);
                }
                return Err(e);
            }
        };
        {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let memory = guest_memory(*guest, &mut *store)?;
            let mut buf = Vec::with_capacity(frame_len);
            buf.extend_from_slice(&count.to_le_bytes());
            for (i, sat) in imports.iter().enumerate() {
                let (name_ptr, name_len) = name_allocs[i];
                buf.extend_from_slice(&name_ptr.to_le_bytes());
                buf.extend_from_slice(&name_len.to_le_bytes());
                buf.extend_from_slice(&sat.provider.handle.to_le_bytes());
            }
            memory
                .write(&mut *store, frame_ptr as usize, &buf)
                .map_err(map_wasmtime(ErrorCode::Other))?;
        }
        let err_ptr = guest_alloc(&mut inner, 16, 4)?;
        guest_zero(&mut inner, err_ptr, 16)?;
        let handle = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let inst = guest
                .get_typed_func::<(u32, u32, u32, u32), u32>(
                    &mut *store,
                    "wasmcm_instantiate_with_imports_v2",
                )
                .map_err(map_wasmtime(ErrorCode::Other))?;
            inst.call(
                &mut *store,
                (
                    component_handle,
                    frame_ptr,
                    u32::try_from(frame_len).unwrap_or(u32::MAX),
                    err_ptr,
                ),
            )
            .map_err(map_wasmtime(ErrorCode::Other))?
        };
        let err_res = check_guest_err(&mut inner, err_ptr, "wasmcm_instantiate_with_imports_v2");
        let _ = guest_free(&mut inner, err_ptr, 16);
        let _ = guest_free(&mut inner, frame_ptr, u32::try_from(frame_len).unwrap_or(0));
        for (p, len) in name_allocs.into_iter().rev() {
            let _ = guest_free(&mut inner, p, len);
        }
        err_res?;
        Ok(handle)
    }

    fn call_export(&self, instance_handle: u32, name: &str, args: &[u8]) -> Result<Vec<u8>, Error> {
        let mut inner = self.inner.lock().map_err(|e| err(ErrorCode::Other, e.to_string()))?;
        let name_bytes = name.as_bytes();
        let name_ptr = guest_alloc(&mut inner, name_bytes.len(), 1)?;
        {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let memory = guest_memory(*guest, &mut *store)?;
            memory
                .write(&mut *store, name_ptr as usize, name_bytes)
                .map_err(map_wasmtime(ErrorCode::Other))?;
        }
        let args_ptr = if args.is_empty() {
            0
        } else {
            let p = guest_alloc(&mut inner, args.len(), 4)?;
            {
                let RuntimeInner { store, guest, .. } = &mut *inner;
                let memory = guest_memory(*guest, &mut *store)?;
                memory
                    .write(&mut *store, p as usize, args)
                    .map_err(map_wasmtime(ErrorCode::Other))?;
            }
            p
        };
        let err_ptr = guest_alloc(&mut inner, 16, 4)?;
        guest_zero(&mut inner, err_ptr, 16)?;
        let result_ptr = {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let call = guest
                .get_typed_func::<(u32, u32, u32, u32, u32, u32), u32>(
                    &mut *store,
                    "wasmcm_call_export_v2",
                )
                .map_err(map_wasmtime(ErrorCode::Other))?;
            call.call(
                &mut *store,
                (
                    instance_handle,
                    name_ptr,
                    u32::try_from(name_bytes.len()).unwrap_or(u32::MAX),
                    args_ptr,
                    u32::try_from(args.len()).unwrap_or(0),
                    err_ptr,
                ),
            )
            .map_err(map_wasmtime(ErrorCode::Other))?
        };
        let err_res = check_guest_err(&mut inner, err_ptr, "wasmcm_call_export_v2");
        // Frame layout: first u32 is total_bytes_including_header.
        let result = if err_res.is_ok() && result_ptr != 0 {
            let RuntimeInner { store, guest, .. } = &mut *inner;
            let memory = guest_memory(*guest, &mut *store)?;
            let mut header = [0u8; 4];
            memory
                .read(&mut *store, result_ptr as usize, &mut header)
                .map_err(map_wasmtime(ErrorCode::Other))?;
            let total = u32::from_le_bytes(header);
            let mut buf = vec![0u8; total as usize];
            memory
                .read(&mut *store, result_ptr as usize, &mut buf)
                .map_err(map_wasmtime(ErrorCode::Other))?;
            let free = guest
                .get_typed_func::<(u32, u32), ()>(&mut *store, "wasmcm_free")
                .map_err(map_wasmtime(ErrorCode::Other))?;
            let _ = free.call(&mut *store, (result_ptr, total));
            buf
        } else {
            Vec::new()
        };
        let _ = guest_free(&mut inner, err_ptr, 16);
        if args_ptr != 0 {
            let _ = guest_free(
                &mut inner,
                args_ptr,
                u32::try_from(args.len()).unwrap_or(0),
            );
        }
        let _ = guest_free(&mut inner, name_ptr, u32::try_from(name_bytes.len()).unwrap_or(0));
        err_res?;
        Ok(result)
    }
}

/// Mirrors `resource runtime-instance`. Handle onto a live guest-side
/// instance; every op flows through the owning [`EmbedderRuntime`].
///
/// Dropping a `RuntimeInstance` is a no-op today — the runtime-guest
/// holds all instance state in an arena reclaimed at guest shutdown
/// (matches the JVM lane's `runtimeInstanceClose`).
pub struct RuntimeInstance {
    runtime: EmbedderRuntime,
    handle: u32,
}

impl RuntimeInstance {
    /// Invoke a component export by fully-qualified name. Mirrors
    /// `runtime-instance.call-export(name, args)`.
    ///
    /// # Errors
    /// Surfaces the guest err-slot as an [`Error`].
    pub fn call_export(&self, name: &str, args: &[u8]) -> Result<Vec<u8>, Error> {
        self.runtime.call_export(self.handle, name, args)
    }

    /// Mirrors `runtime-instance.introspect`. Not yet implemented on
    /// the runtime-guest — matches the JVM lane's
    /// `runtimeInstanceIntrospect` `UnsupportedOperationException`
    /// stance.
    ///
    /// # Errors
    /// Always [`ErrorCode::Other`] until the runtime-guest exposes an
    /// instance-scoped JSON WIT dump.
    pub fn introspect(&self) -> Result<String, Error> {
        Err(err(
            ErrorCode::Other,
            "wasmos:host/embedder RuntimeInstance.introspect: runtime-guest \
             has no instance-scoped JSON WIT dump export yet (matches the \
             JVM lane's UnsupportedOperationException stance).",
        ))
    }

    /// Mirrors `runtime-instance.verify-world(expected-wit)`. Same
    /// stance as [`Self::introspect`].
    ///
    /// # Errors
    /// Always [`ErrorCode::Other`] until per-instance verify exports
    /// land on the runtime-guest.
    #[allow(clippy::needless_pass_by_value)]
    pub fn verify_world(&self, _expected_wit: String) -> Result<(), Error> {
        Err(err(
            ErrorCode::Other,
            "wasmos:host/embedder RuntimeInstance.verify_world: runtime-guest \
             has no per-instance verify export yet.",
        ))
    }

    /// Raw handle. Exposed for diagnostics; matches the JVM lane's
    /// `RuntimeInstance.handle()`.
    #[must_use]
    pub fn handle(&self) -> u32 {
        self.handle
    }
}

// ---------------------------------------------------------------------------
// Guest scratchpad helpers — these mirror the private helpers in
// `WasmcmRuntimeGuestLoader`.
// ---------------------------------------------------------------------------

fn guest_memory(guest: Instance, store: &mut Store<HostState>) -> Result<Memory, Error> {
    guest
        .get_memory(&mut *store, "memory")
        .ok_or_else(|| err(ErrorCode::Other, "runtime-guest exports no 'memory'"))
}

fn guest_alloc(inner: &mut RuntimeInner, size: usize, align: u32) -> Result<u32, Error> {
    if size == 0 {
        return Ok(0);
    }
    let RuntimeInner { store, guest, .. } = &mut *inner;
    let alloc = guest
        .get_typed_func::<(u32, u32), u32>(&mut *store, "wasmcm_alloc")
        .map_err(map_wasmtime(ErrorCode::Other))?;
    let size_u32 = u32::try_from(size).map_err(|_| err(ErrorCode::Other, "alloc size > u32"))?;
    let ptr = alloc
        .call(&mut *store, (size_u32, align))
        .map_err(map_wasmtime(ErrorCode::Other))?;
    if ptr == 0 {
        return Err(err(ErrorCode::Other, "wasmcm_alloc returned 0"));
    }
    Ok(ptr)
}

fn guest_free(inner: &mut RuntimeInner, ptr: u32, size: u32) -> Result<(), Error> {
    if ptr == 0 || size == 0 {
        return Ok(());
    }
    let RuntimeInner { store, guest, .. } = &mut *inner;
    guest_free_raw(guest, store, ptr, size)
}

fn guest_free_raw(
    guest: &Instance,
    store: &mut Store<HostState>,
    ptr: u32,
    size: u32,
) -> Result<(), Error> {
    if ptr == 0 || size == 0 {
        return Ok(());
    }
    let free = guest
        .get_typed_func::<(u32, u32), ()>(&mut *store, "wasmcm_free")
        .map_err(map_wasmtime(ErrorCode::Other))?;
    free.call(&mut *store, (ptr, size))
        .map_err(map_wasmtime(ErrorCode::Other))
}

fn guest_zero(inner: &mut RuntimeInner, ptr: u32, len: usize) -> Result<(), Error> {
    let RuntimeInner { store, guest, .. } = &mut *inner;
    let memory = guest_memory(*guest, &mut *store)?;
    let zeros = vec![0u8; len];
    memory
        .write(&mut *store, ptr as usize, &zeros)
        .map_err(map_wasmtime(ErrorCode::Other))
}

/// Read the guest err-slot layout
/// (`u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag`)
/// and surface it as an [`Error`] when tag != `HOST_OK`.
fn check_guest_err(inner: &mut RuntimeInner, err_ptr: u32, site: &str) -> Result<(), Error> {
    let RuntimeInner { store, guest, .. } = &mut *inner;
    let memory = guest_memory(*guest, &mut *store)?;
    let mut buf = [0u8; 16];
    memory
        .read(&mut *store, err_ptr as usize, &mut buf)
        .map_err(map_wasmtime(ErrorCode::Other))?;
    let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if tag == HOST_OK {
        return Ok(());
    }
    let payload_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let payload_ptr = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let msg = if payload_len > 0 && payload_ptr != 0 {
        let mut mb = vec![0u8; payload_len as usize];
        memory
            .read(&mut *store, payload_ptr as usize, &mut mb)
            .map_err(map_wasmtime(ErrorCode::Other))?;
        String::from_utf8_lossy(&mb).into_owned()
    } else {
        String::new()
    };
    let trap_subtag = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
    let msg = if msg.is_empty() {
        format!("{site} failed: tag={tag} trap_subtag={trap_subtag}")
    } else {
        format!("{site} failed: tag={tag} trap_subtag={trap_subtag} msg={msg}")
    };
    Err(err(code_from_tag(tag), msg))
}

// ---------------------------------------------------------------------------
// `env.wasmcm_host_call` router. Called from inside guest execution
// whenever a component-level import satisfied by an
// `ImportedInstance::HostCallback` fires. Reads the wasmcm-codec-shaped
// args frame out of guest memory, dispatches through
// `EmbedderCallbacks::host_call`, allocates a result frame on the
// guest side via `wasmcm_alloc`, writes it, and returns
// `(out_rp_slot, out_rl_slot)` pointing at the fresh buffer.
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::similar_names)]
fn dispatch_host_call(
    mut caller: Caller<'_, HostState>,
    callbacks: &dyn EmbedderCallbacks,
    provider_handle: u32,
    func_idx: u32,
    args_ptr: u32,
    args_len: u32,
    out_rp_slot: u32,
    out_rl_slot: u32,
    err_ptr: u32,
) -> u32 {
    let Some(mem) = caller.get_export("memory").and_then(wasmtime::Extern::into_memory) else {
        return 0;
    };
    // Read args frame.
    let args = if args_len == 0 {
        Vec::new()
    } else {
        let start = args_ptr as usize;
        let Some(end) = start.checked_add(args_len as usize) else {
            write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_INVALID, "");
            zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
            return 0;
        };
        let bytes = {
            let data = mem.data(&caller);
            if end > data.len() {
                None
            } else {
                Some(data[start..end].to_vec())
            }
        };
        let Some(b) = bytes else {
            write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_INVALID, "");
            zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
            return 0;
        };
        b
    };

    let result = match callbacks.host_call(provider_handle, func_idx, &args) {
        Ok(r) => r,
        Err(msg) => {
            write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, &msg);
            zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
            return 0;
        }
    };

    if result.is_empty() {
        zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
        return 0;
    }

    // Allocate scratch on the guest side via its own wasmcm_alloc.
    let Some(rt_inst) = caller.data().runtime_guest else {
        write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, "runtime-guest instance unavailable");
        zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
        return 0;
    };
    let Ok(alloc) = rt_inst.get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc") else {
        write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, "runtime-guest missing wasmcm_alloc");
        zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
        return 0;
    };
    let len_u32 = u32::try_from(result.len()).unwrap_or(u32::MAX);
    let ptr = match alloc.call(caller.as_context_mut(), (len_u32, 4)) {
        Ok(p) if p > 0 => p,
        Ok(_) => {
            write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, "wasmcm_alloc returned 0");
            zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
            return 0;
        }
        Err(e) => {
            write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, &format!("wasmcm_alloc trap: {e}"));
            zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
            return 0;
        }
    };
    if let Err(e) = mem.write(caller.as_context_mut(), ptr as usize, &result) {
        write_err_slot(mem, &mut caller, err_ptr, HOST_ERR_IO, &format!("write result frame: {e}"));
        zero_out_slots(mem, &mut caller, out_rp_slot, out_rl_slot);
        return 0;
    }
    write_u32_at(mem, &mut caller, out_rp_slot, ptr);
    write_u32_at(mem, &mut caller, out_rl_slot, len_u32);
    0
}

fn zero_out_slots(mem: Memory, caller: &mut Caller<'_, HostState>, a: u32, b: u32) {
    write_u32_at(mem, caller, a, 0);
    write_u32_at(mem, caller, b, 0);
}

fn write_u32_at(mem: Memory, caller: &mut Caller<'_, HostState>, ptr: u32, v: u32) {
    if ptr == 0 {
        return;
    }
    let _ = mem.write(caller.as_context_mut(), ptr as usize, &v.to_le_bytes());
}

/// Write the 16-byte err-slot layout with an optional message. When
/// `msg` is non-empty and the guest has a `wasmcm_alloc` export, copy
/// the bytes into a fresh scratch buffer and record its (ptr, len);
/// otherwise leave the payload slots zero.
fn write_err_slot(mem: Memory, caller: &mut Caller<'_, HostState>, err_ptr: u32, tag: u32, msg: &str) {
    if err_ptr == 0 {
        return;
    }
    let (payload_ptr, payload_len) = if msg.is_empty() {
        (0u32, 0u32)
    } else {
        alloc_message_bytes(mem, caller, msg).unwrap_or((0, 0))
    };
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    buf[4..8].copy_from_slice(&payload_len.to_le_bytes());
    buf[8..12].copy_from_slice(&payload_ptr.to_le_bytes());
    // trap_subtag left zero.
    let _ = mem.write(caller.as_context_mut(), err_ptr as usize, &buf);
}

fn alloc_message_bytes(
    mem: Memory,
    caller: &mut Caller<'_, HostState>,
    msg: &str,
) -> Option<(u32, u32)> {
    let rt = caller.data().runtime_guest?;
    let alloc = rt.get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc").ok()?;
    let bytes = msg.as_bytes();
    let len_u32 = u32::try_from(bytes.len()).ok()?;
    let ptr = alloc.call(caller.as_context_mut(), (len_u32, 1)).ok()?;
    if ptr == 0 {
        return None;
    }
    mem.write(caller.as_context_mut(), ptr as usize, bytes).ok()?;
    Some((ptr, len_u32))
}

// ---------------------------------------------------------------------------
// `env.host_instantiate_with_imports` — the imports-aware sibling of
// `host_instantiate`. `wasmcm-host-rust`'s stub emits HOST_ERR_UNSUPPORTED
// for any non-empty imports frame, so we shadow it here.
//
// Wire (matches `wasmcm_runtime_guest::host_engine::instantiate_with_imports`
// which produces the frame):
//   header: `u32 count`
//   row (32 bytes each, 8-byte aligned tail u64):
//     u32 mod_ptr, u32 mod_len,
//     u32 name_ptr, u32 name_len,
//     u32 kind,     u32 pad,
//     u64 handle_raw
//
// `kind` is one of the `HOST_EBK_*` values above; `handle_raw` indexes
// into the appropriate `HostState` handle table (funcs / memories /
// tables / globals).
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines, clippy::items_after_statements)]
fn dispatch_host_instantiate_with_imports(
    mut caller: Caller<'_, HostState>,
    synth: &SynthMap,
    module_handle: u64,
    imports_frame_ptr: u32,
    imports_frame_len: u32,
    out_err_ptr: u32,
) -> u64 {
    let Some(mem) = caller.get_export("memory").and_then(wasmtime::Extern::into_memory) else {
        return 0;
    };
    let Some(module_rec) = caller.data().modules.get(module_handle) else {
        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, "");
        return 0;
    };

    // Fast path — empty imports. wasmcm-host-rust's stub already
    // handles this (returning HOST_ERR_UNSUPPORTED only when
    // `imports_frame_len != 0`); we mirror that here so an override
    // is safe even when called with an empty frame.
    if imports_frame_len == 0 {
        return match wasmtime::Instance::new(caller.as_context_mut(), &module_rec.module, &[]) {
            Ok(inst) => caller.data_mut().instances.insert(inst),
            Err(e) => {
                let msg = e.to_string();
                write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
                0
            }
        };
    }

    // Snapshot frame bytes so we can drop the mem borrow before we
    // start walking handle tables.
    let frame = {
        let start = imports_frame_ptr as usize;
        let Some(end) = start.checked_add(imports_frame_len as usize) else {
            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, "imports frame overflow");
            return 0;
        };
        let bytes = {
            let data = mem.data(&caller);
            if end > data.len() {
                None
            } else {
                Some(data[start..end].to_vec())
            }
        };
        let Some(b) = bytes else {
            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, "imports frame out of bounds");
            return 0;
        };
        b
    };
    if frame.len() < 4 {
        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, "imports frame < 4 bytes");
        return 0;
    }
    // Wire encoding: `u32 count | { u32 mod_ptr, u32 mod_len, u32 name_ptr,
    // u32 name_len, u32 kind, u32 pad, u64 handle_raw } * count` (32 bytes/row).
    struct Row {
        module: String,
        name: String,
        kind: u32,
        handle: u64,
    }
    const ROW: usize = 32;
    let count = u32::from_le_bytes(frame[0..4].try_into().unwrap()) as usize;
    let expected = 4 + count * ROW;
    if frame.len() < expected {
        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, "imports frame shorter than declared count implies");
        return 0;
    }

    let rows: Vec<Row> = {
        let data = mem.data(&caller);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let base = 4 + i * ROW;
            let mod_ptr = u32::from_le_bytes(frame[base..base + 4].try_into().unwrap()) as usize;
            let mod_len = u32::from_le_bytes(frame[base + 4..base + 8].try_into().unwrap()) as usize;
            let name_ptr = u32::from_le_bytes(frame[base + 8..base + 12].try_into().unwrap()) as usize;
            let name_len = u32::from_le_bytes(frame[base + 12..base + 16].try_into().unwrap()) as usize;
            let kind = u32::from_le_bytes(frame[base + 16..base + 20].try_into().unwrap());
            let handle = u64::from_le_bytes(frame[base + 24..base + 32].try_into().unwrap());
            out.push(Row {
                module: read_string_slice(data, mod_ptr, mod_len),
                name: read_string_slice(data, name_ptr, name_len),
                kind,
                handle,
            });
        }
        out
    };

    // Build the externs vector in module-import declaration order.
    let module_imports: Vec<(String, String)> = module_rec
        .module
        .imports()
        .map(|i| (i.module().to_string(), i.name().to_string()))
        .collect();

    let mut externs: Vec<wasmtime::Extern> = Vec::with_capacity(module_imports.len());
    for (mod_str, name_str) in &module_imports {
        let Some(row) = rows.iter().find(|r| &r.module == mod_str && &r.name == name_str) else {
            let msg = format!("no binding for {mod_str:?}::{name_str:?}");
            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
            return 0;
        };
        let ext = match row.kind {
            HOST_EBK_CORE_FUNC => {
                if row.handle & SYNTH_HANDLE_BASE != 0 {
                    // Synthetic func minted by host_create_host_func.
                    let Some(f) = synth.lock().ok().and_then(|m| m.get(&row.handle).copied()) else {
                        let msg = format!("unknown synthetic func handle {:#x}", row.handle);
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                        return 0;
                    };
                    wasmtime::Extern::Func(f)
                } else {
                    let Some(fr) = caller.data().funcs.get(row.handle) else {
                        let msg = format!("unknown func handle {} for ({mod_str}, {name_str})", row.handle);
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                        return 0;
                    };
                    let Some(inst) = caller.data().instances.get(fr.instance_handle) else {
                        let msg = format!(
                            "orphaned func — instance {} no longer live for ({mod_str}, {name_str})",
                            fr.instance_handle
                        );
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                        return 0;
                    };
                    let Some(f) = inst.get_func(caller.as_context_mut(), &fr.name) else {
                        let msg = format!("instance no longer exports {}", fr.name);
                        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, &msg);
                        return 0;
                    };
                    wasmtime::Extern::Func(f)
                }
            }
            HOST_EBK_MEMORY => {
                let Some(m) = caller.data().memories.get(row.handle) else {
                    let msg = format!("unknown memory handle {}", row.handle);
                    write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                    return 0;
                };
                wasmtime::Extern::Memory(m)
            }
            HOST_EBK_TABLE => {
                let Some(t) = caller.data().tables.get(row.handle) else {
                    let msg = format!("unknown table handle {}", row.handle);
                    write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                    return 0;
                };
                wasmtime::Extern::Table(t)
            }
            HOST_EBK_GLOBAL => {
                let Some(g) = caller.data().globals.get(row.handle) else {
                    let msg = format!("unknown global handle {}", row.handle);
                    write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, &msg);
                    return 0;
                };
                wasmtime::Extern::Global(g)
            }
            other => {
                let msg = format!("unknown binding kind {other}");
                write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, &msg);
                return 0;
            }
        };
        externs.push(ext);
    }

    // Use a fresh Linker so we can bind the supplied externs by name
    // AND trap-fill anything the module declares but the imports frame
    // didn't cover (mirrors host_instantiate's trap-fill behavior).
    let engine = caller.engine().clone();
    let mut sublinker: wasmtime::Linker<HostState> = wasmtime::Linker::new(&engine);
    for ((mod_str, name_str), ext) in module_imports.iter().zip(externs.iter()) {
        if let Err(e) = sublinker.define(&caller, mod_str, name_str, ext.clone()) {
            let msg = e.to_string();
            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
            return 0;
        }
    }
    if let Err(e) = sublinker.define_unknown_imports_as_default_values(
        caller.as_context_mut(),
        &module_rec.module,
    ) {
        let msg = e.to_string();
        write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
        return 0;
    }
    match sublinker.instantiate(caller.as_context_mut(), &module_rec.module) {
        Ok(inst) => caller.data_mut().instances.insert(inst),
        Err(e) => {
            let msg = e.to_string();
            write_err_slot(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, &msg);
            0
        }
    }
}

fn read_string_slice(data: &[u8], ptr: usize, len: usize) -> String {
    if len == 0 {
        return String::new();
    }
    let Some(end) = ptr.checked_add(len) else { return String::new() };
    if end > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[ptr..end]).into_owned()
}

// ---------------------------------------------------------------------------
// `env.host_create_host_func` — build a wasmtime::Func trampoline that
// packages args into the value-frame codec, calls the runtime-guest's
// `wasmcm_dispatch_host_func`, and unpacks the result frame. Register
// it in the synth map keyed by a top-bit-tagged u64 handle.
//
// Type-descriptor wire (matches `wasmcm_runtime_guest::host_engine`):
//   u32 params_len | u32 results_len | u8[params_len] | u8[results_len]
// Each byte is a `HOST_VT_*` value-type tag.
// ---------------------------------------------------------------------------

fn dispatch_host_create_host_func(
    caller: &mut Caller<'_, HostState>,
    synth: &SynthMap,
    callback_id: u64,
    ty_ptr: u32,
    ty_len: u32,
    err_ptr: u32,
) -> u64 {
    let Some(mem) = caller.get_export("memory").and_then(wasmtime::Extern::into_memory) else {
        return 0;
    };
    let ty_bytes = {
        if ty_len < 8 {
            write_err_slot(mem, caller, err_ptr, HOST_ERR_INVALID, "func-type blob too short");
            return 0;
        }
        let start = ty_ptr as usize;
        let Some(end) = start.checked_add(ty_len as usize) else {
            write_err_slot(mem, caller, err_ptr, HOST_ERR_INVALID, "func-type ptr overflow");
            return 0;
        };
        let bytes = {
            let data = mem.data(&*caller);
            if end > data.len() {
                None
            } else {
                Some(data[start..end].to_vec())
            }
        };
        let Some(b) = bytes else {
            write_err_slot(mem, caller, err_ptr, HOST_ERR_INVALID, "func-type range OOB");
            return 0;
        };
        b
    };
    let params_len = u32::from_le_bytes(ty_bytes[0..4].try_into().unwrap()) as usize;
    let results_len = u32::from_le_bytes(ty_bytes[4..8].try_into().unwrap()) as usize;
    if ty_bytes.len() < 8 + params_len + results_len {
        write_err_slot(mem, caller, err_ptr, HOST_ERR_INVALID, "func-type payload shorter than header implies");
        return 0;
    }
    let params_tags: Vec<u32> = ty_bytes[8..8 + params_len].iter().map(|&t| u32::from(t)).collect();
    let results_tags: Vec<u32> = ty_bytes[8 + params_len..8 + params_len + results_len]
        .iter()
        .map(|&t| u32::from(t))
        .collect();
    let engine = caller.engine().clone();
    let params_vt: Vec<wasmtime::ValType> = params_tags.iter().map(|t| tag_to_valtype(*t)).collect();
    let results_vt: Vec<wasmtime::ValType> = results_tags.iter().map(|t| tag_to_valtype(*t)).collect();
    let ft = wasmtime::FuncType::new(&engine, params_vt.clone(), results_vt.clone());

    let params_tags_cl = params_tags.clone();
    let results_tags_cl = results_tags.clone();
    let trampoline = move |mut caller: Caller<'_, HostState>,
                           args: &[wasmtime::Val],
                           rets: &mut [wasmtime::Val]|
          -> wasmtime::Result<()> {
        trampoline_dispatch_host_func(
            &mut caller,
            callback_id,
            &params_tags_cl,
            &results_tags_cl,
            args,
            rets,
        )
    };
    let func = wasmtime::Func::new(caller.as_context_mut(), ft, trampoline);
    let Ok(mut map) = synth.lock() else {
        write_err_slot(mem, caller, err_ptr, HOST_ERR_IO, "synth map poisoned");
        return 0;
    };
    let idx = u64::try_from(map.len()).unwrap_or(0) + 1;
    let handle = SYNTH_HANDLE_BASE | idx;
    map.insert(handle, func);
    handle
}

#[allow(clippy::match_same_arms)]
fn tag_to_valtype(tag: u32) -> wasmtime::ValType {
    match tag {
        HOST_VT_I32 => wasmtime::ValType::I32,
        HOST_VT_I64 => wasmtime::ValType::I64,
        HOST_VT_F32 => wasmtime::ValType::F32,
        HOST_VT_F64 => wasmtime::ValType::F64,
        HOST_VT_V128 => wasmtime::ValType::V128,
        HOST_VT_FUNCREF => wasmtime::ValType::FUNCREF,
        HOST_VT_EXTERNREF => wasmtime::ValType::EXTERNREF,
        _ => wasmtime::ValType::I32,
    }
}

/// Trampoline body: encodes `args` into the wasmcm value-frame,
/// invokes the runtime-guest's `wasmcm_dispatch_host_func`, and
/// decodes the returned frame back into wasmtime `Val`s.
///
/// Frame layout: `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count`.
#[allow(clippy::too_many_lines)]
fn trampoline_dispatch_host_func(
    caller: &mut Caller<'_, HostState>,
    callback_id: u64,
    params: &[u32],
    results_ty: &[u32],
    args: &[wasmtime::Val],
    results: &mut [wasmtime::Val],
) -> wasmtime::Result<()> {
    let rt = caller
        .data()
        .runtime_guest
        .ok_or_else(|| wasmtime::Error::msg("runtime-guest instance unavailable"))?;
    let alloc = rt.get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc")?;
    let free = rt.get_typed_func::<(u32, u32), ()>(caller.as_context_mut(), "wasmcm_free")?;
    let dispatch = rt.get_typed_func::<(u64, u32, u32, u32, u32, u32), u32>(
        caller.as_context_mut(),
        "wasmcm_dispatch_host_func",
    )?;
    let mem = rt
        .get_memory(caller.as_context_mut(), "memory")
        .ok_or_else(|| wasmtime::Error::msg("runtime-guest exports no 'memory'"))?;

    let arg_count = args.len();
    let arg_frame_len = 4 + 24 * arg_count;
    let arg_frame_ptr = if arg_count == 0 {
        0u32
    } else {
        let len_u32 = u32::try_from(arg_frame_len).unwrap_or(u32::MAX);
        let p = alloc.call(caller.as_context_mut(), (len_u32, 8))?;
        let mut buf = Vec::with_capacity(arg_frame_len);
        buf.extend_from_slice(&u32::try_from(arg_count).unwrap_or(0).to_le_bytes());
        for (i, arg) in args.iter().enumerate() {
            let (tag, lo, hi) = encode_val(arg, params[i]);
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&lo.to_le_bytes());
            buf.extend_from_slice(&hi.to_le_bytes());
        }
        mem.write(caller.as_context_mut(), p as usize, &buf)?;
        p
    };
    let out_ptr_slot = alloc.call(caller.as_context_mut(), (4, 4))?;
    let out_len_slot = alloc.call(caller.as_context_mut(), (4, 4))?;
    let err_slot = alloc.call(caller.as_context_mut(), (16, 4))?;
    mem.write(caller.as_context_mut(), out_ptr_slot as usize, &[0u8; 4])?;
    mem.write(caller.as_context_mut(), out_len_slot as usize, &[0u8; 4])?;
    mem.write(caller.as_context_mut(), err_slot as usize, &[0u8; 16])?;

    let dispatch_res = dispatch.call(
        caller.as_context_mut(),
        (
            callback_id,
            arg_frame_ptr,
            u32::try_from(arg_frame_len).unwrap_or(0),
            out_ptr_slot,
            out_len_slot,
            err_slot,
        ),
    );
    if let Err(e) = dispatch_res {
        let _ = free.call(caller.as_context_mut(), (err_slot, 16));
        let _ = free.call(caller.as_context_mut(), (out_len_slot, 4));
        let _ = free.call(caller.as_context_mut(), (out_ptr_slot, 4));
        if arg_frame_ptr != 0 {
            let _ = free.call(
                caller.as_context_mut(),
                (arg_frame_ptr, u32::try_from(arg_frame_len).unwrap_or(0)),
            );
        }
        return Err(e);
    }

    // Read err slot.
    let mut err_buf = [0u8; 16];
    mem.read(&*caller, err_slot as usize, &mut err_buf)?;
    let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
    if tag != HOST_OK {
        let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
        let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
        let msg = if payload_len > 0 && payload_ptr != 0 {
            let mut mb = vec![0u8; payload_len as usize];
            mem.read(&*caller, payload_ptr as usize, &mut mb)?;
            String::from_utf8_lossy(&mb).into_owned()
        } else {
            format!("tag={tag}")
        };
        let _ = free.call(caller.as_context_mut(), (err_slot, 16));
        let _ = free.call(caller.as_context_mut(), (out_len_slot, 4));
        let _ = free.call(caller.as_context_mut(), (out_ptr_slot, 4));
        if arg_frame_ptr != 0 {
            let _ = free.call(
                caller.as_context_mut(),
                (arg_frame_ptr, u32::try_from(arg_frame_len).unwrap_or(0)),
            );
        }
        return Err(wasmtime::Error::msg(format!(
            "wasmcm_dispatch_host_func: {msg}"
        )));
    }

    // Read result slots.
    let mut r_ptr_buf = [0u8; 4];
    let mut r_len_buf = [0u8; 4];
    mem.read(&*caller, out_ptr_slot as usize, &mut r_ptr_buf)?;
    mem.read(&*caller, out_len_slot as usize, &mut r_len_buf)?;
    let result_ptr = u32::from_le_bytes(r_ptr_buf);
    let result_len = u32::from_le_bytes(r_len_buf);
    if result_len > 0 && result_ptr != 0 {
        let mut rbuf = vec![0u8; result_len as usize];
        mem.read(&*caller, result_ptr as usize, &mut rbuf)?;
        if rbuf.len() >= 4 {
            let count = u32::from_le_bytes(rbuf[0..4].try_into().unwrap()) as usize;
            if count != results_ty.len() {
                let _ = free.call(caller.as_context_mut(), (result_ptr, result_len));
                let _ = free.call(caller.as_context_mut(), (err_slot, 16));
                let _ = free.call(caller.as_context_mut(), (out_len_slot, 4));
                let _ = free.call(caller.as_context_mut(), (out_ptr_slot, 4));
                if arg_frame_ptr != 0 {
                    let _ = free.call(
                        caller.as_context_mut(),
                        (arg_frame_ptr, u32::try_from(arg_frame_len).unwrap_or(0)),
                    );
                }
                return Err(wasmtime::Error::msg(format!(
                    "wasmcm_dispatch_host_func returned {count} results but signature declared {}",
                    results_ty.len()
                )));
            }
            for i in 0..count {
                let base = 4 + i * 24;
                let tag = u32::from_le_bytes(rbuf[base..base + 4].try_into().unwrap());
                let lo = u64::from_le_bytes(rbuf[base + 8..base + 16].try_into().unwrap());
                let hi = u64::from_le_bytes(rbuf[base + 16..base + 24].try_into().unwrap());
                results[i] = decode_val(tag, lo, hi, results_ty[i]);
            }
        }
        let _ = free.call(caller.as_context_mut(), (result_ptr, result_len));
    }

    let _ = free.call(caller.as_context_mut(), (err_slot, 16));
    let _ = free.call(caller.as_context_mut(), (out_len_slot, 4));
    let _ = free.call(caller.as_context_mut(), (out_ptr_slot, 4));
    if arg_frame_ptr != 0 {
        let _ = free.call(
            caller.as_context_mut(),
            (arg_frame_ptr, u32::try_from(arg_frame_len).unwrap_or(0)),
        );
    }
    Ok(())
}

#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn encode_val(v: &wasmtime::Val, tag: u32) -> (u32, u64, u64) {
    match (tag, v) {
        (HOST_VT_I32, wasmtime::Val::I32(x)) => (HOST_VT_I32, u64::from(*x as u32), 0),
        (HOST_VT_I64, wasmtime::Val::I64(x)) => (HOST_VT_I64, *x as u64, 0),
        (HOST_VT_F32, wasmtime::Val::F32(bits)) => (HOST_VT_F32, u64::from(*bits), 0),
        (HOST_VT_F64, wasmtime::Val::F64(bits)) => (HOST_VT_F64, *bits, 0),
        (HOST_VT_V128, wasmtime::Val::V128(x)) => {
            let raw: u128 = (*x).into();
            (HOST_VT_V128, raw as u64, (raw >> 64) as u64)
        }
        _ => (tag, 0, 0),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn decode_val(tag: u32, lo: u64, hi: u64, target: u32) -> wasmtime::Val {
    // Follow the target (declared) type; tag is diagnostic only for the
    // scalar signatures the sandwich exercises.
    let _ = tag;
    match target {
        HOST_VT_I32 => wasmtime::Val::I32(lo as i32),
        HOST_VT_I64 => wasmtime::Val::I64(lo as i64),
        HOST_VT_F32 => wasmtime::Val::F32(lo as u32),
        HOST_VT_F64 => wasmtime::Val::F64(lo),
        HOST_VT_V128 => {
            let raw = u128::from(lo) | (u128::from(hi) << 64);
            wasmtime::Val::V128(raw.into())
        }
        _ => wasmtime::Val::I32(0),
    }
}
