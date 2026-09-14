//! `wasmos:host/embedder@0.1.0` — ADR-011 native-CM pass-through.
//!
//! Under ADR-011, when the embedder's engine already implements the
//! Component Model natively (wasmtime today), the embedder implements
//! the `wasmos:host/embedder@0.1.0` WIT surface as a *thin pass-through*
//! to the underlying engine's native CM. No `wasmcm_runtime_guest.wasm`
//! involvement — wasmtime's own CM implementation carries the component
//! being run.
//!
//! Rewrite receipt (2026-07-25): this module replaces the ~1900 LOC
//! `wasmtime::component::bindgen!`-driven runtime-guest consumer that
//! consumed the componentized `wasmcm_runtime_guest.component.wasm` on
//! top of wasmtime's native CM (Task 51's ceiling, wasmtime issue
//! #13976). Per ADR-011 §Rationale that composition was
//! architecturally circular; the pass-through removes the class of
//! problem by treating wasmtime's native CM as the CM implementation
//! and translating WIT-surface calls to `wasmtime::component::*` API
//! calls directly.
//!
//! # Downstream compatibility
//!
//! The public surface names — `EmbedderRuntime`, `HostProvider`,
//! `ImportSatisfaction`, `RuntimeInstance`, `EmbedderCallbacks`,
//! `wasmos_start`, `TRANSPORT_STUB_TAG` — are preserved verbatim so
//! `hosts/rust-cm/tests/sandwich.rs` and any other consumer that
//! landed against the pre-ADR-011 shape keep compiling. Semantics
//! shift for `HostProvider` (was a `wasmtime::component::ResourceAny`
//! handed back by the runtime-guest; now a u32 the pass-through
//! allocates itself) and for `wasmos_start`'s runtime-guest bytes
//! (ignored — pass-through does not consume a runtime-guest).
//!
//! # WIT surface coverage
//!
//! Fully passes through:
//! * `runtime-instance.instantiate` — `Component::from_binary` +
//!   `Linker::instantiate` on the host engine.
//! * `runtime-instance.call-export` — `Instance::get_func` +
//!   `Func::call` with typed decode/encode against the exported
//!   function's `types::ComponentFunc` signature.
//! * `embedder-callbacks.host-call` routing — every import satisfied
//!   by a `HostProvider` is wired to a `LinkerInstance::func_new`
//!   closure that packages `&[Val]` args into the shared wire frame
//!   and dispatches through the caller's `EmbedderCallbacks`.
//! * `host-provider.constructor` — `EmbedderRuntime::register_host_provider`.
//! * Resource-only import interfaces (e.g. `wasi:io/poll@0.2.3` in the
//!   sandwich) — satisfied via `Linker::define_unknown_imports_as_traps`
//!   so instantiation succeeds; traps only fire if the guest actually
//!   invokes them.
//!
//! Not yet implemented (TODO markers below):
//! * `TODO(ADR-011.1)` — top-level (non-instance) function imports.
//!   Wasmtime supports these via `Linker::root().func_new(...)`; not
//!   exercised by the sandwich fixture so left as an unhandled arm.
//! * `TODO(ADR-011.2)` — `runtime-instance.introspect` returning a
//!   JSON dump of the component's WIT surface. Wasmtime exposes the
//!   structure through `Component::component_type()`; needs a formatter.
//! * `TODO(ADR-011.3)` — `runtime-instance.verify-world` structural
//!   comparison against an expected WIT source. Needs a WIT parser
//!   plus subtype rules mirroring `wasmcm validate --against`.
//! * `TODO(ADR-011.4)` — codec support for complex CM value types
//!   (List, Record, Tuple, Variant, Enum, Option, Result, Flags,
//!   Resource, Future, Stream, ErrorContext). The sandwich exercises
//!   `u64` only; complex-shape callbacks surface an `unsupported result
//!   tag` error from the frame decoder until this lands.
//!
//! # Wire frame reuse
//!
//! The `call_export` args/results and `host_call` args/results bytes
//! use the same tagged frame layout as
//! `crates/wasmcm-runtime-guest/src/codec.rs`. Under pass-through we
//! do not consume the runtime-guest, but keeping the frame format
//! stable lets existing downstream tests (sandwich, Endive parity
//! receipts) round-trip unchanged and lets the same
//! `EmbedderCallbacks` implementation serve both categories of
//! embedder from ADR-011 §Decision.

#![allow(clippy::doc_markdown)]

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::anyhow;
use wasmtime::component::{types, Component, Instance, Linker, Val};
use wasmtime::{Engine, Store};

// ---------------------------------------------------------------------------
// Wire-frame constants — mirror crates/wasmcm-runtime-guest/src/codec.rs.
// ---------------------------------------------------------------------------

const TAG_BOOL: u32 = 0;
const TAG_S8: u32 = 1;
const TAG_U8: u32 = 2;
const TAG_S16: u32 = 3;
const TAG_U16: u32 = 4;
const TAG_S32: u32 = 5;
const TAG_U32: u32 = 6;
const TAG_S64: u32 = 7;
const TAG_U64: u32 = 8;
const TAG_F32: u32 = 9;
const TAG_F64: u32 = 10;
const TAG_CHAR: u32 = 11;
const TAG_STRING: u32 = 12;

/// Retired sentinel from the pre-ADR-011 lane's transport stub
/// (Task 45 / ADR-010). No pass-through code path emits this tag —
/// transport primitives no longer exist under ADR-011. Preserved as a
/// public constant so the sandwich test's `REGRESSION` guard-match
/// keeps compiling; that guard-match will never fire on the
/// pass-through and stays as a receipt for the retired stub.
pub const TRANSPORT_STUB_TAG: &str = "TASK45_TRANSPORT_STUB";

// ---------------------------------------------------------------------------
// WIT-surface types — mirror `interface embedder-api` in
// `wit/wasmos-host/embedder.wit`.
// ---------------------------------------------------------------------------

/// Coded reason for an embedder-surface failure. Mirrors WIT
/// `enum error-code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The bytes passed to `runtime-instance.instantiate` did not
    /// parse or validate as a Component Model binary.
    InvalidComponent,
    /// A component import name was not satisfied by any entry in the
    /// `imports` list passed to `instantiate`.
    UnsatisfiedImport,
    /// `call-export` was invoked with a name not present in the
    /// instantiated component's exports.
    MissingExport,
    /// A host-side dispatcher returned an error. The `error.message`
    /// carries the host-side reason string verbatim.
    HostCallbackFailed,
    /// Guest execution trapped.
    Trap,
    /// `verify-world` found a structural mismatch.
    WitMismatch,
    /// Catch-all — includes wasmtime-side setup failures.
    Other,
}

/// Free-form-message error record. Mirrors WIT `record error`.
#[derive(Debug, Clone)]
pub struct Error {
    /// Coded reason.
    pub code: ErrorCode,
    /// Diagnostic message.
    pub message: String,
}

impl Error {
    fn other(msg: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Other,
            message: msg.into(),
        }
    }
    fn invalid_component(msg: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::InvalidComponent,
            message: msg.into(),
        }
    }
    fn unsatisfied_import(msg: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::UnsatisfiedImport,
            message: msg.into(),
        }
    }
    fn missing_export(name: &str) -> Self {
        Self {
            code: ErrorCode::MissingExport,
            message: format!("no exported function named {name:?}"),
        }
    }
    fn trap(msg: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Trap,
            message: msg.into(),
        }
    }
}

/// Host-implemented trait routing every guest-side host call, monotonic
/// clock read, and random-byte request back through the caller.
///
/// Mirrors WIT `interface embedder-callbacks`. Under ADR-011 pass-
/// through, `host_call` fires when a component invokes an imported
/// function whose interface was satisfied by a [`HostProvider`]. The
/// callback receives the same wire-frame `args` bytes it always did
/// (see `crates/wasmcm-runtime-guest/src/codec.rs`) so bindings that
/// consumed the pre-ADR-011 shape round-trip unchanged.
pub trait EmbedderCallbacks: Send + Sync + 'static {
    /// Route a guest-triggered host call.
    ///
    /// # Errors
    /// Returns a message that surfaces to the caller of
    /// [`RuntimeInstance::call_export`] as a Rust `Err` wrapping the
    /// wasmtime trap that terminates the invocation.
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        args: &[u8],
    ) -> Result<Vec<u8>, String>;

    /// Monotonic nanoseconds since an unspecified epoch. Currently
    /// only surfaced for API parity with the pre-ADR-011 shape; the
    /// pass-through does not itself consult it (wasmtime's native CM
    /// carries the runtime).
    fn now_monotonic_ns(&self) -> u64;

    /// Fill `len` bytes with cryptographic randomness. Same rationale
    /// as [`Self::now_monotonic_ns`] — kept for API parity.
    fn read_random(&self, len: u32) -> Vec<u8>;
}

/// Opaque registration handle for a host-implemented WIT interface.
///
/// Under ADR-011 pass-through the underlying `resource host-provider`
/// concept becomes a `u32` allocated by the pass-through itself —
/// there is no `ResourceAny` because the runtime-guest is not
/// involved. The `u32` is what
/// [`EmbedderCallbacks::host_call`] receives as `provider_handle`.
#[derive(Clone, Debug)]
pub struct HostProvider {
    handle: u32,
    interface_name: String,
    num_funcs: u32,
}

impl HostProvider {
    /// The opaque handle keyed on by callback dispatch. Same identity
    /// [`EmbedderCallbacks::host_call`] receives.
    #[must_use]
    pub fn handle(&self) -> u32 {
        self.handle
    }

    /// Fully-qualified WIT interface name this provider satisfies.
    #[must_use]
    pub fn interface_name(&self) -> &str {
        &self.interface_name
    }

    /// Function count this provider was constructed with — used as a
    /// bounds hint for callbacks.
    #[must_use]
    pub fn num_funcs(&self) -> u32 {
        self.num_funcs
    }

    /// Backwards-compat with the pre-ADR-011 `ResourceAny`-based
    /// shape. Returns [`Self::handle`]; kept so downstream code that
    /// keyed a router on `.resource_any()` continues to compile.
    #[must_use]
    pub fn resource_any(&self) -> u32 {
        self.handle
    }
}

/// One `import-satisfaction` row — pairs a WIT interface name with
/// the [`HostProvider`] that satisfies it. Borrows the provider so a
/// single provider may satisfy multiple interfaces.
pub struct ImportSatisfaction<'a> {
    /// Fully-qualified interface name, e.g. `"wasip2:host/primitives@0.1.0"`.
    pub interface_name: String,
    /// Provider satisfying the interface.
    pub provider: &'a HostProvider,
}

impl<'a> ImportSatisfaction<'a> {
    /// Constructor.
    #[must_use]
    pub fn new(interface_name: impl Into<String>, provider: &'a HostProvider) -> Self {
        Self {
            interface_name: interface_name.into(),
            provider,
        }
    }
}

// ---------------------------------------------------------------------------
// Store data + runtime.
// ---------------------------------------------------------------------------

/// Per-store state carried by the wasmtime `Store<HostState>`.
pub struct HostState {
    callbacks: Arc<dyn EmbedderCallbacks>,
}

impl HostState {
    /// The [`EmbedderCallbacks`] dispatcher used by every pass-through
    /// closure this crate registers.
    #[must_use]
    pub fn callbacks(&self) -> &Arc<dyn EmbedderCallbacks> {
        &self.callbacks
    }
}

/// The `wasmos_start` return value — the object the embedder hands
/// out to application code. Owns the wasmtime engine and store the
/// pass-through operates against.
///
/// Not `Clone` — wasmtime `Store` is single-owner.
pub struct EmbedderRuntime {
    engine: Engine,
    store: Store<HostState>,
    next_handle: u32,
}

impl EmbedderRuntime {
    /// Task 31 API compat alias for [`wasmos_start`]. Under ADR-011
    /// pass-through the `_runtime_guest_bytes` argument is **ignored**
    /// — the pass-through does not consume a runtime-guest blob.
    /// Preserved so existing callers keep compiling; new code should
    /// prefer [`Self::new`].
    ///
    /// # Errors
    /// Currently infallible under pass-through; typed as `Result` for
    /// forward-compat with future engine-configuration failures.
    pub fn start(
        _runtime_guest_bytes: &[u8],
        callbacks: Arc<dyn EmbedderCallbacks>,
    ) -> Result<Self, Error> {
        Self::new(callbacks)
    }

    /// Fresh pass-through backed by a default `wasmtime::Engine`.
    ///
    /// # Errors
    /// Currently infallible; typed as `Result` for forward-compat.
    pub fn new(callbacks: Arc<dyn EmbedderCallbacks>) -> Result<Self, Error> {
        let engine = Engine::default();
        let store = Store::new(&engine, HostState { callbacks });
        Ok(Self {
            engine,
            store,
            next_handle: 1,
        })
    }

    /// The wasmtime engine backing this runtime. Exposed for tooling
    /// (introspection, resource-limit configuration).
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Register a host-implemented WIT interface. Mirrors
    /// `host-provider.constructor(interface-name, num-funcs)`.
    ///
    /// # Errors
    /// [`ErrorCode::Other`] if the internal handle counter overflows
    /// `u32::MAX` (only reachable on unrealistic register-loop
    /// workloads).
    pub fn register_host_provider(
        &mut self,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<HostProvider, Error> {
        let handle = self.next_handle;
        self.next_handle = handle
            .checked_add(1)
            .ok_or_else(|| Error::other("host-provider handles exhausted (u32::MAX registered)"))?;
        Ok(HostProvider {
            handle,
            interface_name: interface_name.to_string(),
            num_funcs,
        })
    }

    /// Load, validate, and instantiate a Component Model binary with
    /// the supplied import satisfactions. Mirrors
    /// `runtime-instance.instantiate`.
    ///
    /// # Errors
    /// * [`ErrorCode::InvalidComponent`] — bytes did not parse as CM.
    /// * [`ErrorCode::UnsatisfiedImport`] — the component imports an
    ///   interface no `ImportSatisfaction` names.
    /// * [`ErrorCode::Other`] — any wasmtime-side linker or
    ///   instantiate failure.
    pub fn instantiate(
        &mut self,
        component_bytes: &[u8],
        imports: &[ImportSatisfaction<'_>],
    ) -> Result<RuntimeInstance, Error> {
        let component = Component::from_binary(&self.engine, component_bytes)
            .map_err(|e| Error::invalid_component(format!("Component::from_binary: {e}")))?;

        let mut linker: Linker<HostState> = Linker::new(&self.engine);
        // Enable shadowing so our real handlers can override the trap
        // stubs `define_unknown_imports_as_traps` installs first.
        // Without shadowing, the second registration errors with
        // "map entry defined twice" — see wasmtime linker.rs:139.
        linker.allow_shadowing(true);

        // Fill *all* imports with trap stubs up-front. Interfaces we
        // don't touch below (e.g. `wasi:io/poll@0.2.3`'s resource-
        // only marker) stay as traps; interfaces we do satisfy get
        // shadowed by the real handler.
        linker
            .define_unknown_imports_as_traps(&component)
            .map_err(|e| Error::other(format!("define_unknown_imports_as_traps: {e}")))?;

        // Walk the component's declared imports and pair each
        // `ImportSatisfaction` with the exact `ComponentInstance`
        // shape wasmtime expects.
        let comp_ty = component.component_type();
        let declared: Vec<(String, types::ComponentItem)> = comp_ty
            .imports(&self.engine)
            .map(|(n, e)| (n.to_string(), e.ty))
            .collect();

        for imp in imports {
            let Some(item) = declared
                .iter()
                .find(|(n, _)| n == &imp.interface_name)
                .map(|(_, ty)| ty)
            else {
                return Err(Error::unsatisfied_import(format!(
                    "provider registered for {:?} but the component does not import that interface",
                    imp.interface_name
                )));
            };
            match item {
                types::ComponentItem::ComponentInstance(inst_ty) => {
                    Self::wire_instance_import(
                        &mut linker,
                        &imp.interface_name,
                        inst_ty,
                        &self.engine,
                        imp.provider.handle,
                    )?;
                }
                types::ComponentItem::ComponentFunc(_) => {
                    // TODO(ADR-011.1): top-level function imports.
                    // Wasmtime supports these via `Linker::root().func_new(...)`.
                    // Not exercised by the sandwich fixture — leaving as a
                    // marker rather than a silent skip.
                    return Err(Error::other(format!(
                        "TODO(ADR-011.1) top-level function import {:?} not yet wired by \
                         hosts/rust-cm pass-through — add a `Linker::root().func_new(...)` \
                         binding when a fixture exercises this shape",
                        imp.interface_name
                    )));
                }
                _ => {
                    // Resources, modules, etc. — trap stubs already
                    // installed by `define_unknown_imports_as_traps`
                    // above cover them.
                }
            }
        }

        let instance = linker
            .instantiate(&mut self.store, &component)
            .map_err(|e| Error::other(format!("Linker::instantiate: {e:#}")))?;
        Ok(RuntimeInstance { instance })
    }

    /// Register real closures for every `ComponentFunc` export of the
    /// declared instance import. Each closure packages `&[Val]` args
    /// into the wire frame, dispatches through
    /// [`EmbedderCallbacks::host_call`] with the provider's handle
    /// and the function's declaration index, and decodes the returned
    /// bytes back into the `results` slot.
    fn wire_instance_import(
        linker: &mut Linker<HostState>,
        interface_name: &str,
        inst_ty: &types::ComponentInstance,
        engine: &Engine,
        provider_handle: u32,
    ) -> Result<(), Error> {
        // Collect the interface's ComponentFunc exports in
        // declaration order. Wasmtime's `types::ComponentInstance`
        // preserves the order from the WIT / component, which matches
        // the func-idx contract downstream `EmbedderCallbacks::host_call`
        // implementations rely on (JVM lane's ProviderRouter,
        // sandwich test's SandwichCallbacks).
        let funcs: Vec<String> = inst_ty
            .exports(engine)
            .filter_map(|(name, ext)| match ext.ty {
                types::ComponentItem::ComponentFunc(_) => Some(name.to_string()),
                _ => None,
            })
            .collect();

        if funcs.is_empty() {
            // Marker / resource-only interface (like `wasi:io/poll@0.2.3`
            // whose only export is the `pollable` resource). Do NOT
            // call `linker.instance(name)` — with `allow_shadowing(true)`
            // that would wipe the trap-stub resource
            // `define_unknown_imports_as_traps` already installed and
            // leave the resource unsatisfied at instantiate time.
            return Ok(());
        }

        let mut linker_inst = linker
            .instance(interface_name)
            .map_err(|e| Error::other(format!("linker.instance({interface_name:?}): {e}")))?;

        for (idx, func_name) in funcs.iter().enumerate() {
            let func_idx = u32::try_from(idx).map_err(|_| {
                Error::other(format!(
                    "interface {interface_name:?} has more than u32::MAX functions"
                ))
            })?;
            let name_owned = func_name.clone();
            linker_inst
                .func_new(func_name, move |store, _cf_ty, args, results| {
                    let cbs = store.data().callbacks.clone();
                    let args_frame = encode_frame(args);
                    let out = cbs.host_call(provider_handle, func_idx, &args_frame).map_err(
                        |e| {
                            wasmtime::Error::msg(format!(
                                "EmbedderCallbacks::host_call failed for provider_handle={provider_handle} \
                                 func_idx={func_idx} func_name={name_owned:?}: {e}"
                            ))
                        },
                    )?;
                    decode_frame_into(&out, results)
                        .map_err(|e| wasmtime::Error::msg(format!("decode host-callback result frame: {e}")))?;
                    Ok(())
                })
                .map_err(|e| {
                    Error::other(format!(
                        "linker.instance({interface_name:?}).func_new({func_name:?}): {e}"
                    ))
                })?;
        }
        Ok(())
    }
}

/// Handle onto a live wasmtime `Instance`. Every op flows through
/// the owning [`EmbedderRuntime`]. Mirrors WIT `resource runtime-instance`.
#[derive(Clone, Copy, Debug)]
pub struct RuntimeInstance {
    instance: Instance,
}

impl RuntimeInstance {
    /// Invoke a component export by fully-qualified name. Mirrors
    /// `runtime-instance.call-export(name, args)`.
    ///
    /// # Errors
    /// * [`ErrorCode::MissingExport`] — no such export on the instance.
    /// * [`ErrorCode::Trap`] — the guest trapped during execution.
    /// * [`ErrorCode::Other`] — arg decode failure or callback wire error.
    pub fn call_export(
        self,
        runtime: &mut EmbedderRuntime,
        name: &str,
        args_bytes: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let func = self
            .instance
            .get_func(&mut runtime.store, name)
            .ok_or_else(|| Error::missing_export(name))?;
        let ty = func.ty(&runtime.store);
        let param_types: Vec<types::Type> = ty.params().map(|(_, t)| t).collect();
        let result_types: Vec<types::Type> = ty.results().collect();

        let args = decode_frame_typed(args_bytes, &param_types)
            .map_err(|e| Error::other(format!("decode call_export args frame: {e}")))?;
        let mut results: Vec<Val> = result_types.iter().map(default_val).collect();
        func.call(&mut runtime.store, &args, &mut results)
            .map_err(|e| Error::trap(format!("Func::call {name:?}: {e:#}")))?;
        Ok(encode_frame(&results))
    }

    /// Mirrors `runtime-instance.introspect`.
    ///
    /// # Errors
    /// Currently infallible; typed as `Result` for forward-compat.
    #[allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)]
    pub fn introspect(self, _runtime: &mut EmbedderRuntime) -> Result<String, Error> {
        // TODO(ADR-011.2): serialize the component's WIT structure
        // (imports, exports, resource types, records, variants) as
        // JSON. Wasmtime exposes the structure through
        // `Component::component_type()`; needs a formatter. Return an
        // empty string in the meantime to preserve the WIT return
        // shape without emitting fake data.
        Ok(String::new())
    }

    /// Mirrors `runtime-instance.verify-world(expected-wit)`.
    ///
    /// # Errors
    /// Currently returns [`ErrorCode::WitMismatch`] unconditionally
    /// with a `TODO(ADR-011.3)` message. Structural comparison is not
    /// yet implemented.
    #[allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)]
    pub fn verify_world(
        self,
        _runtime: &mut EmbedderRuntime,
        _expected_wit: &str,
    ) -> Result<(), Error> {
        Err(Error {
            code: ErrorCode::WitMismatch,
            message: "TODO(ADR-011.3) verify_world: structural WIT comparison against \
                      expected source is not yet wired on the ADR-011 pass-through. \
                      Needs a WIT parser plus subtype rules mirroring `wasmcm validate --against`."
                .into(),
        })
    }
}

// ---------------------------------------------------------------------------
// wasmos_start — the ADR-006 native shim, now a thin pass-through boot.
// ---------------------------------------------------------------------------

/// `wasmos_start` (ADR-006). Boot a pass-through embedder.
///
/// Under ADR-011 the pass-through does not consume a runtime-guest
/// blob, so `_runtime_guest_bytes` is ignored. The argument is
/// preserved so downstream callers that landed against the pre-
/// ADR-011 shape continue to compile.
///
/// # Errors
/// Currently infallible; typed as `Result` for forward-compat.
pub fn wasmos_start(
    _runtime_guest_bytes: &[u8],
    callbacks: Arc<dyn EmbedderCallbacks>,
) -> Result<EmbedderRuntime, Error> {
    EmbedderRuntime::new(callbacks)
}

/// Discovery helper preserved from the pre-ADR-011 shape. Returns
/// the same env-var → filesystem fallback path an earlier receipt
/// used, or `None` on both misses. Under ADR-011 pass-through the
/// returned path is not consumed — [`wasmos_start`] ignores its
/// runtime-guest argument — but existing sandwich tests use this
/// helper to gate on "the workspace is fully built."
#[must_use]
pub fn locate_componentized_runtime_guest(manifest_dir: &str) -> Option<PathBuf> {
    const ENV_KEY: &str = "WASMCM_RUNTIME_GUEST_COMPONENT_WASM";
    if let Ok(v) = std::env::var(ENV_KEY) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let candidates = [
        "../../dist/wasmcm_runtime_guest.component.wasm",
        "../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm",
    ];
    for rel in candidates {
        let p = PathBuf::from(manifest_dir).join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Wire-frame codec — mirror wasmcm-runtime-guest/src/codec.rs.
// ---------------------------------------------------------------------------

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u32(bytes: &[u8], at: usize) -> anyhow::Result<u32> {
    if bytes.len() < at + 4 {
        return Err(anyhow!("frame truncated reading u32 at {at}"));
    }
    Ok(u32::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
    ]))
}

fn read_u64(bytes: &[u8], at: usize) -> anyhow::Result<u64> {
    if bytes.len() < at + 8 {
        return Err(anyhow!("frame truncated reading u64 at {at}"));
    }
    Ok(u64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ]))
}

/// Encode a value list as `[u32 total][u32 count][value*]`. Matches
/// the wire format `wasmcm_runtime_guest::codec::encode_frame` writes.
fn encode_frame(vals: &[Val]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + vals.len() * 12);
    buf.extend_from_slice(&[0u8; 4]); // total placeholder
    put_u32(&mut buf, u32::try_from(vals.len()).unwrap_or(u32::MAX));
    for v in vals {
        encode_val(&mut buf, v);
    }
    let total = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

/// Encode one CM value as `[u32 tag][payload]`. Scalar arms match the
/// runtime-guest codec. Complex arms surface via a synthetic
/// tag=u32::MAX placeholder that the decoder rejects — see
/// `TODO(ADR-011.4)`.
#[allow(clippy::cast_sign_loss)]
fn encode_val(buf: &mut Vec<u8>, v: &Val) {
    match v {
        Val::Bool(b) => {
            put_u32(buf, TAG_BOOL);
            buf.push(u8::from(*b));
        }
        Val::S8(x) => {
            put_u32(buf, TAG_S8);
            buf.push(*x as u8);
        }
        Val::U8(x) => {
            put_u32(buf, TAG_U8);
            buf.push(*x);
        }
        Val::S16(x) => {
            put_u32(buf, TAG_S16);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::U16(x) => {
            put_u32(buf, TAG_U16);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::S32(x) => {
            put_u32(buf, TAG_S32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::U32(x) => {
            put_u32(buf, TAG_U32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::S64(x) => {
            put_u32(buf, TAG_S64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::U64(x) => {
            put_u32(buf, TAG_U64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Val::Float32(x) => {
            put_u32(buf, TAG_F32);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        Val::Float64(x) => {
            put_u32(buf, TAG_F64);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        Val::Char(c) => {
            put_u32(buf, TAG_CHAR);
            put_u32(buf, u32::from(*c));
        }
        Val::String(s) => {
            put_u32(buf, TAG_STRING);
            put_u32(buf, u32::try_from(s.len()).unwrap_or(u32::MAX));
            buf.extend_from_slice(s.as_bytes());
        }
        // TODO(ADR-011.4): List, Map, Record, Tuple, Variant, Enum,
        // Option, Result, Flags, Resource, Future, Stream, ErrorContext.
        // Sentinel tag so a decoder that receives this fails loudly
        // instead of silently producing a wrong value.
        _ => {
            put_u32(buf, u32::MAX);
        }
    }
}

/// Decode a frame against expected [`types::Type`] parameter signatures.
/// Empty `bytes` is legal when `param_types` is empty (matches the
/// sandwich test's `elapsed(base=0)` argless-callback shape).
fn decode_frame_typed(bytes: &[u8], param_types: &[types::Type]) -> anyhow::Result<Vec<Val>> {
    if bytes.is_empty() && param_types.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() < 8 {
        return Err(anyhow!(
            "frame < 8 bytes header (got {}) but {} params expected",
            bytes.len(),
            param_types.len()
        ));
    }
    let count = read_u32(bytes, 4)? as usize;
    if count != param_types.len() {
        return Err(anyhow!(
            "frame count {count} != expected params {}",
            param_types.len()
        ));
    }
    let mut cur = 8;
    let mut out = Vec::with_capacity(count);
    for pty in param_types {
        let (v, next) = decode_val_typed(bytes, cur, pty)?;
        cur = next;
        out.push(v);
    }
    Ok(out)
}

#[allow(clippy::cast_possible_wrap, clippy::too_many_lines)]
fn decode_val_typed(
    bytes: &[u8],
    cur: usize,
    expected: &types::Type,
) -> anyhow::Result<(Val, usize)> {
    let tag = read_u32(bytes, cur)?;
    let mut p = cur + 4;
    let v = match (tag, expected) {
        (TAG_BOOL, types::Type::Bool) => {
            let b = *bytes
                .get(p)
                .ok_or_else(|| anyhow!("bool payload truncated"))?;
            p += 1;
            Val::Bool(b != 0)
        }
        (TAG_S8, types::Type::S8) => {
            let x = *bytes.get(p).ok_or_else(|| anyhow!("s8 truncated"))? as i8;
            p += 1;
            Val::S8(x)
        }
        (TAG_U8, types::Type::U8) => {
            let x = *bytes.get(p).ok_or_else(|| anyhow!("u8 truncated"))?;
            p += 1;
            Val::U8(x)
        }
        (TAG_S16, types::Type::S16) => {
            if bytes.len() < p + 2 {
                return Err(anyhow!("s16 truncated"));
            }
            let x = i16::from_le_bytes([bytes[p], bytes[p + 1]]);
            p += 2;
            Val::S16(x)
        }
        (TAG_U16, types::Type::U16) => {
            if bytes.len() < p + 2 {
                return Err(anyhow!("u16 truncated"));
            }
            let x = u16::from_le_bytes([bytes[p], bytes[p + 1]]);
            p += 2;
            Val::U16(x)
        }
        (TAG_S32, types::Type::S32) => {
            let x = read_u32(bytes, p)? as i32;
            p += 4;
            Val::S32(x)
        }
        (TAG_U32, types::Type::U32) => {
            let x = read_u32(bytes, p)?;
            p += 4;
            Val::U32(x)
        }
        (TAG_S64, types::Type::S64) => {
            let x = read_u64(bytes, p)? as i64;
            p += 8;
            Val::S64(x)
        }
        (TAG_U64, types::Type::U64) => {
            let x = read_u64(bytes, p)?;
            p += 8;
            Val::U64(x)
        }
        (TAG_F32, types::Type::Float32) => {
            let bits = read_u32(bytes, p)?;
            p += 4;
            Val::Float32(f32::from_bits(bits))
        }
        (TAG_F64, types::Type::Float64) => {
            let bits = read_u64(bytes, p)?;
            p += 8;
            Val::Float64(f64::from_bits(bits))
        }
        (TAG_CHAR, types::Type::Char) => {
            let cp = read_u32(bytes, p)?;
            p += 4;
            let c = char::from_u32(cp).ok_or_else(|| anyhow!("invalid char codepoint {cp:#x}"))?;
            Val::Char(c)
        }
        (TAG_STRING, types::Type::String) => {
            let n = read_u32(bytes, p)? as usize;
            p += 4;
            if bytes.len() < p + n {
                return Err(anyhow!("string payload truncated ({n} bytes wanted)"));
            }
            let s = std::str::from_utf8(&bytes[p..p + n])
                .map_err(|e| anyhow!("invalid utf-8 in string payload: {e}"))?
                .to_string();
            p += n;
            Val::String(s)
        }
        _ => {
            return Err(anyhow!(
                "TODO(ADR-011.4) cannot decode wire tag {tag} as CM type {expected:?} — \
                 complex types (List/Record/Tuple/Variant/Enum/Option/Result/Flags/\
                 Resource/Future/Stream/ErrorContext) not yet wired on the ADR-011 \
                 pass-through codec"
            ));
        }
    };
    Ok((v, p))
}

/// Decode a callback result frame directly into `results` slots.
/// Unlike [`decode_frame_typed`], the target types come from the
/// pre-populated `Val` variants in `results` — the encoder side of
/// the wire is expected to emit the same variant.
fn decode_frame_into(bytes: &[u8], results: &mut [Val]) -> anyhow::Result<()> {
    if bytes.is_empty() && results.is_empty() {
        return Ok(());
    }
    if bytes.len() < 8 {
        return Err(anyhow!("callback result frame < 8-byte header"));
    }
    let count = read_u32(bytes, 4)? as usize;
    if count != results.len() {
        return Err(anyhow!(
            "callback result count {count} != expected {}",
            results.len()
        ));
    }
    let mut cur = 8;
    for slot in results.iter_mut() {
        let (v, next) = decode_val_untyped(bytes, cur)?;
        cur = next;
        *slot = v;
    }
    Ok(())
}

/// Untyped scalar decode used by [`decode_frame_into`] — the callback
/// wire carries a self-describing tag so we can produce the matching
/// `Val` without external type info.
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn decode_val_untyped(bytes: &[u8], cur: usize) -> anyhow::Result<(Val, usize)> {
    let tag = read_u32(bytes, cur)?;
    let mut p = cur + 4;
    let v = match tag {
        TAG_BOOL => {
            let b = *bytes.get(p).ok_or_else(|| anyhow!("bool truncated"))?;
            p += 1;
            Val::Bool(b != 0)
        }
        TAG_S8 => {
            let x = *bytes.get(p).ok_or_else(|| anyhow!("s8 truncated"))? as i8;
            p += 1;
            Val::S8(x)
        }
        TAG_U8 => {
            let x = *bytes.get(p).ok_or_else(|| anyhow!("u8 truncated"))?;
            p += 1;
            Val::U8(x)
        }
        TAG_S16 => {
            if bytes.len() < p + 2 {
                return Err(anyhow!("s16 truncated"));
            }
            let x = i16::from_le_bytes([bytes[p], bytes[p + 1]]);
            p += 2;
            Val::S16(x)
        }
        TAG_U16 => {
            if bytes.len() < p + 2 {
                return Err(anyhow!("u16 truncated"));
            }
            let x = u16::from_le_bytes([bytes[p], bytes[p + 1]]);
            p += 2;
            Val::U16(x)
        }
        TAG_S32 => {
            let x = read_u32(bytes, p)? as i32;
            p += 4;
            Val::S32(x)
        }
        TAG_U32 => {
            let x = read_u32(bytes, p)?;
            p += 4;
            Val::U32(x)
        }
        TAG_S64 => {
            let x = read_u64(bytes, p)? as i64;
            p += 8;
            Val::S64(x)
        }
        TAG_U64 => {
            let x = read_u64(bytes, p)?;
            p += 8;
            Val::U64(x)
        }
        TAG_F32 => {
            let bits = read_u32(bytes, p)?;
            p += 4;
            Val::Float32(f32::from_bits(bits))
        }
        TAG_F64 => {
            let bits = read_u64(bytes, p)?;
            p += 8;
            Val::Float64(f64::from_bits(bits))
        }
        TAG_CHAR => {
            let cp = read_u32(bytes, p)?;
            p += 4;
            let c = char::from_u32(cp).ok_or_else(|| anyhow!("invalid char codepoint {cp:#x}"))?;
            Val::Char(c)
        }
        TAG_STRING => {
            let n = read_u32(bytes, p)? as usize;
            p += 4;
            if bytes.len() < p + n {
                return Err(anyhow!("string truncated"));
            }
            let s = std::str::from_utf8(&bytes[p..p + n])
                .map_err(|e| anyhow!("invalid utf-8: {e}"))?
                .to_string();
            p += n;
            Val::String(s)
        }
        _ => {
            return Err(anyhow!(
                "TODO(ADR-011.4) unsupported wire tag {tag} in host-callback result — \
                 complex CM types not yet wired on the ADR-011 pass-through codec"
            ));
        }
    };
    Ok((v, p))
}

/// Seed the `results` slice with the right `Val` variants ahead of
/// `Func::call`. Wasmtime overwrites these on success; the initial
/// variant selects which decode arm the codec will hit if a caller
/// inspects the slice before `Func::call` runs (defensive default).
#[allow(clippy::match_same_arms)]
fn default_val(t: &types::Type) -> Val {
    match t {
        types::Type::Bool => Val::Bool(false),
        types::Type::S8 => Val::S8(0),
        types::Type::U8 => Val::U8(0),
        types::Type::S16 => Val::S16(0),
        types::Type::U16 => Val::U16(0),
        types::Type::S32 => Val::S32(0),
        types::Type::U32 => Val::U32(0),
        types::Type::S64 => Val::S64(0),
        types::Type::U64 => Val::U64(0),
        types::Type::Float32 => Val::Float32(0.0),
        types::Type::Float64 => Val::Float64(0.0),
        types::Type::Char => Val::Char('\0'),
        types::Type::String => Val::String(String::new()),
        // Any variant works as a placeholder — wasmtime overwrites on
        // success and complex-type decode paths return a `Val` shaped
        // to the actual result anyway.
        _ => Val::Bool(false),
    }
}

// ---------------------------------------------------------------------------
// Unit tests — cover the codec round-trip and the register/instantiate
// happy path against a WAT-authored empty component so the sandwich
// test's coverage isn't the only signal.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopCallbacks;
    impl EmbedderCallbacks for NoopCallbacks {
        fn host_call(
            &self,
            _provider_handle: u32,
            _func_idx: u32,
            _args: &[u8],
        ) -> Result<Vec<u8>, String> {
            Err("noop callbacks: host_call not exercised in these tests".into())
        }
        fn now_monotonic_ns(&self) -> u64 {
            0
        }
        fn read_random(&self, _len: u32) -> Vec<u8> {
            Vec::new()
        }
    }

    #[test]
    fn register_host_provider_allocates_distinct_handles() {
        let mut r = EmbedderRuntime::new(Arc::new(NoopCallbacks)).unwrap();
        let a = r
            .register_host_provider("wasip2:host/primitives@0.1.0", 3)
            .unwrap();
        let b = r.register_host_provider("wasi:io/poll@0.2.3", 0).unwrap();
        assert_ne!(a.handle(), b.handle());
        assert_eq!(a.num_funcs(), 3);
        assert_eq!(b.num_funcs(), 0);
        assert_eq!(a.interface_name(), "wasip2:host/primitives@0.1.0");
        // resource_any() compat alias returns the handle.
        assert_eq!(a.resource_any(), a.handle());
    }

    #[test]
    fn encode_decode_u64_round_trip() {
        let vals = vec![Val::U64(0xdead_beef_cafe_babe)];
        let bytes = encode_frame(&vals);
        // Format: [total u32][count u32][tag u32][u64] = 20 bytes.
        assert_eq!(bytes.len(), 20);
        assert_eq!(&bytes[0..4], &20u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &TAG_U64.to_le_bytes());
        assert_eq!(&bytes[12..20], &0xdead_beef_cafe_babe_u64.to_le_bytes(),);
        let mut results = vec![Val::U64(0)];
        decode_frame_into(&bytes, &mut results).unwrap();
        match results[0] {
            Val::U64(v) => assert_eq!(v, 0xdead_beef_cafe_babe),
            _ => panic!("expected U64"),
        }
    }

    #[test]
    fn encode_decode_empty_frame_round_trips() {
        let bytes = encode_frame(&[]);
        // [total=8][count=0] = 8 bytes.
        assert_eq!(bytes.len(), 8);
        let mut out: Vec<Val> = Vec::new();
        decode_frame_into(&bytes, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn decode_typed_u64_matches_expected_type() {
        let bytes = encode_frame(&[Val::U64(42)]);
        let out = decode_frame_typed(&bytes, &[types::Type::U64]).unwrap();
        match &out[0] {
            Val::U64(v) => assert_eq!(*v, 42),
            _ => panic!("expected U64"),
        }
    }

    #[test]
    fn decode_typed_rejects_tag_type_mismatch() {
        let bytes = encode_frame(&[Val::U64(42)]);
        let err = decode_frame_typed(&bytes, &[types::Type::U32]).unwrap_err();
        assert!(
            format!("{err}").contains("TODO(ADR-011.4)"),
            "expected TODO(ADR-011.4) mismatch marker; got: {err}"
        );
    }

    #[test]
    fn instantiate_trivial_component_succeeds() {
        // A minimal component with no imports and a trivial export
        // exercises the linker+instantiate happy path end-to-end
        // without needing the sandwich fixture on disk.
        let wat = r#"
            (component
              (core module $m
                (func (export "id") (param i32) (result i32) local.get 0))
              (core instance $mi (instantiate $m))
              (func $lifted (param "x" u32) (result u32)
                (canon lift (core func $mi "id")))
              (export "id" (func $lifted)))
        "#;
        let bytes = wat::parse_str(wat).expect("parse component WAT");
        let mut r = EmbedderRuntime::new(Arc::new(NoopCallbacks)).unwrap();
        let instance = r.instantiate(&bytes, &[]).expect("instantiate");
        // Frame layout for one u32 arg = 42:
        // [total=16][count=1][tag=U32][u32].
        let mut arg = Vec::new();
        arg.extend_from_slice(&16u32.to_le_bytes());
        arg.extend_from_slice(&1u32.to_le_bytes());
        arg.extend_from_slice(&TAG_U32.to_le_bytes());
        arg.extend_from_slice(&42u32.to_le_bytes());
        let result = instance
            .call_export(&mut r, "id", &arg)
            .expect("call_export");
        let count = u32::from_le_bytes(result[4..8].try_into().unwrap());
        assert_eq!(count, 1);
        let tag = u32::from_le_bytes(result[8..12].try_into().unwrap());
        assert_eq!(tag, TAG_U32);
        let v = u32::from_le_bytes(result[12..16].try_into().unwrap());
        assert_eq!(v, 42);
    }

    #[test]
    fn missing_export_surfaces_coded_error() {
        let wat = r#"
            (component
              (core module $m
                (func (export "id") (param i32) (result i32) local.get 0))
              (core instance $mi (instantiate $m))
              (func $lifted (param "x" u32) (result u32)
                (canon lift (core func $mi "id")))
              (export "id" (func $lifted)))
        "#;
        let bytes = wat::parse_str(wat).unwrap();
        let mut r = EmbedderRuntime::new(Arc::new(NoopCallbacks)).unwrap();
        let instance = r.instantiate(&bytes, &[]).unwrap();
        let e = instance
            .call_export(&mut r, "does_not_exist", &encode_frame(&[]))
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MissingExport);
    }

    #[test]
    fn invalid_component_bytes_surface_coded_error() {
        let mut r = EmbedderRuntime::new(Arc::new(NoopCallbacks)).unwrap();
        let e = r.instantiate(&[0, 0, 0, 0], &[]).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidComponent);
    }

    #[test]
    fn verify_world_stub_returns_wit_mismatch() {
        let wat = "(component)";
        let bytes = wat::parse_str(wat).unwrap();
        let mut r = EmbedderRuntime::new(Arc::new(NoopCallbacks)).unwrap();
        let instance = r.instantiate(&bytes, &[]).unwrap();
        let e = instance.verify_world(&mut r, "").unwrap_err();
        assert_eq!(e.code, ErrorCode::WitMismatch);
        assert!(e.message.contains("TODO(ADR-011.3)"));
    }
}
