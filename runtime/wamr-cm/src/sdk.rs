//! `wamr-cm-sdk` feature module — Slice 3 real wiring via
//! `WamrPortableRuntime`.
//!
//! ## Architecture
//!
//! Mirrors `runtime/wamr/src/sdk.rs`'s worker-thread pattern (recon
//! `phase-6-11-wamr-adapter-cm-recon.md` §"Async model answer"):
//! `WamrPortableRuntime` owns `WamrEngine` transitively, and those
//! types inherit wamrx-side `!Send + !Sync` semantics through
//! `wamr-rust-sdk`. So each [`WorkerHandle`] spawns a dedicated OS
//! thread that owns the runtime and services async trait methods via
//! `std::sync::mpsc` (send) + `tokio::sync::oneshot` (receive).
//!
//! Same net effect as `spawn_blocking` — one thread hop per call —
//! but avoids the `Send`-closure requirement.
//!
//! ## Slice 3 scope
//!
//! * `compile_component` — reads bytes/path, sends `Cmd::Compile`,
//!   returns a `Send + Sync` id-carrying `WamrCmCompiledComponent`.
//! * `instantiate` — with empty `ImportBag` only (recon Risk #1:
//!   `wasmcm_runtime_api::ComponentRuntime::instantiate` refuses
//!   non-empty bags; Slice 3 fixture is import-free). Non-empty
//!   `host_imports` on the ExecutionContext returns
//!   `CapabilityUnavailable`.
//! * `call_export` — lowers `&[Value]` → `Vec<ComponentValue>`,
//!   sends `Cmd::CallExport`, lifts the result back.
//! * Everything else (`create_shared_memory`, `instantiate_module`,
//!   consumer state, engine extension) stays default per the
//!   skeleton.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use async_trait::async_trait;
use tokio::sync::oneshot;

use wasmcm_cm_host_wamr::{WamrPortableRuntime, WasiCtx, WasiCtxBuilder};
use wasmcm_runtime::RuntimeError as WasmcmRuntimeError;
// wasmcm-runtime-api types — used for compile/get_export/call.
use wasmcm_runtime_api::{ComponentRuntime, ImportBag};
// wasmcm-runtime INTERNAL types — used to bypass provider.rs:115's
// non-empty-bag refusal by calling `Runtime::instantiate_with_imports`
// directly. Recon Risk #1 workaround: the provider trait's
// instantiate refuses non-empty bags at this milestone; the
// internal Runtime layer accepts the wider `ImportedInstance` map
// shape.
use wasmcm_runtime::{
    HostCallbackDispatch as WrHostCallbackDispatch,
    HostProviderId as WrHostProviderId, ImportedInstance as WrImportedInstance,
};
use wasmos_runtime_api::component::CompiledComponentImpl;
use wasmos_runtime_api::error::{CapabilityError, CompilationError, MissingImportError};
use wasmos_runtime_api::host_imports::{HostCall, HostCallContext};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    CompiledComponent, ComponentSource, ExecutionContext, Instance, InstanceImpl, RuntimeError,
    RuntimeResult, Value,
};

use crate::host_ctx::WamrCmHostCallCtx;
use crate::marshal::{api_to_canonical, canonical_to_api, component_to_value, value_to_component};

/// Classification of a wasmcm-side failure the worker returns.
/// Preserves the variant across the mpsc channel so the caller can
/// map to the correct `wasmos_runtime_api::RuntimeError` shape —
/// stringifying at the worker boundary would collapse all failures
/// to `Internal`, defeating pattern-matching consumers (second-adapter
/// arc Slice 4 friction-ledger entries closed here).
#[derive(Debug)]
pub(crate) enum SdkError {
    /// Parse / validate failure from `wasmcm_parser`. Maps to
    /// `RuntimeError::Compilation`.
    Compilation(String),
    /// `RuntimeError::MissingExport` from `wasmcm-runtime` — the
    /// requested export name wasn't found on the component's export
    /// list, or wasn't a func. Maps to
    /// `wasmos_runtime_api::RuntimeError::MissingImport`.
    MissingExport(String),
    /// `RuntimeError::UnsatisfiedImport` from `wasmcm-runtime` — a
    /// component-level import wasn't in the caller's ImportBag.
    /// Maps to `wasmos_runtime_api::RuntimeError::MissingImport`.
    UnsatisfiedImport(String),
    /// Any other wasmcm failure — engine, canonical-ABI, resource
    /// errors, or non-parse `Unsupported` messages. Maps to
    /// `RuntimeError::Internal`.
    Other(String),
}

impl SdkError {
    /// Classify a `wasmcm_runtime::RuntimeError` at the wasmcm →
    /// wasmos boundary, preserving the variant. The `Unsupported`
    /// arm needs prefix inspection because wasmcm-runtime's
    /// `Runtime::compile` (provider.rs:96-98) wraps parse failures
    /// as `Unsupported("component parse failed: …")` — treating
    /// those as `Internal` on the wasmos side collapses a legitimate
    /// Compilation into a runtime failure.
    fn from_wasmcm(err: WasmcmRuntimeError) -> Self {
        match err {
            WasmcmRuntimeError::MissingExport(name) => SdkError::MissingExport(name),
            WasmcmRuntimeError::UnsatisfiedImport { name } => {
                SdkError::UnsatisfiedImport(name)
            }
            WasmcmRuntimeError::Unsupported(msg)
                if msg.starts_with("component parse failed") =>
            {
                // The provider.rs:96-98 wrap point. Peel the prefix
                // so the compilation-error message reads like a
                // wasmtime-style Compilation error rather than an
                // Unsupported-wrapped one.
                let stripped = msg
                    .strip_prefix("component parse failed: ")
                    .unwrap_or(&msg)
                    .to_string();
                SdkError::Compilation(stripped)
            }
            other => SdkError::Other(other.to_string()),
        }
    }

    /// Map back to the wasmos-runtime-api error taxonomy. Called on
    /// the caller side (post-mpsc), where we own `wasmos_runtime_api`
    /// visibility.
    fn into_runtime_error(self) -> RuntimeError {
        match self {
            SdkError::Compilation(msg) => {
                RuntimeError::Compilation(CompilationError::new(msg))
            }
            // wasmcm's "MissingExport" and wasmos's "MissingImport"
            // aren't identical taxonomy-wise (one is guest-side, the
            // other host-side), but the conformance suite's
            // `call_export_missing_name_yields_missing_import` check
            // asks the *runtime* for MissingImport on an unknown
            // export name — the semantic overlap is "the name you
            // asked for isn't wired". Match the suite's expectation.
            SdkError::MissingExport(name) => {
                RuntimeError::MissingImport(MissingImportError::interface(name))
            }
            SdkError::UnsatisfiedImport(name) => {
                RuntimeError::MissingImport(MissingImportError::interface(name))
            }
            SdkError::Other(msg) => {
                // Slice-9-extension (2026-09-27): wamr-cm-host's
                // `HostEngine::call` encodes WAMR's preview1
                // `proc_exit` exception as
                // `wasmos-wamr-cm:wasi-exit:<code>` (see
                // host_engine_impl.rs). Recognise and re-map to
                // `RuntimeError::WasiExit(code)` so consumers can
                // pattern-match on the clean-exit taxonomy.
                if let Some(tail) = msg
                    .rsplit_once("wasmos-wamr-cm:wasi-exit:")
                    .map(|(_, t)| t)
                {
                    let digits: String =
                        tail.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(code) = digits.parse::<u32>() {
                        #[allow(clippy::cast_possible_wrap)]
                        return RuntimeError::WasiExit(code as i32);
                    }
                }
                RuntimeError::msg(msg)
            }
        }
    }
}

/// Worker-owned id counter. Per-runtime, so `store_id`-style
/// semantics on Value::Resource stay unambiguous once handles land
/// (Slice 3 doesn't need them; kept centralised so the eventual
/// resource wiring reuses the same counter).
type Id = u64;

/// Session-3 command surface. One variant per gated Runtime method
/// the SDK path implements.
///
/// Response types carry [`SdkError`] rather than `String` — the
/// wasmcm error variant survives the channel so `into_runtime_error`
/// on the caller side can produce the correct
/// `wasmos_runtime_api::RuntimeError` shape (Compilation / MissingImport
/// / Internal). Second-adapter arc Slice 4 friction-ledger entries
/// closed here.
enum Cmd {
    Compile {
        bytes: Vec<u8>,
        resp: oneshot::Sender<Result<CompiledEntry, SdkError>>,
    },
    Instantiate {
        component_id: Id,
        /// HostImports plumbing (2026-09-26 Slice-3 follow-on).
        /// Each entry is `(interface_name, HostCall handle)`; the
        /// worker walks the component's declared imports, matches
        /// each instance-typed import to a HostCall by name, and
        /// builds an `ImportBag::add_host_callback` per match.
        /// Missing required imports surface as
        /// `SdkError::UnsatisfiedImport`.
        ///
        /// Empty vec = the pre-follow-on behaviour (empty
        /// ImportBag). Preserves the Slice-3 fixture path.
        host_imports: Vec<(String, Arc<dyn HostCall>)>,
        /// WasiEnvironment carrier — roadmap-post-second-adapter §A1a
        /// Slice 1. Extracted from `ExecutionContext.wasi` on the
        /// caller side and threaded across the mpsc so the worker can
        /// translate it into wamrx's `WasiCtxBuilder` before
        /// `Instance::new_with_args`. `None` means the caller did
        /// not opt into WASI — the guest gets no WASI wiring.
        ///
        /// Slice 1 (this landing): field carries the environment
        /// verbatim; the worker LOGS its presence via
        /// `wasmcm-cm-host-wamr`'s diagnostic surface but does not
        /// yet call `Module::set_wasi_context`. Slice 2 wires the
        /// actual wamrx call + adds the preview1↔preview2 shim
        /// composition.
        wasi_env: Option<WasiEnvironment>,
        /// Captured tokio runtime handle. The dispatch closures
        /// live on the wamr-cm worker OS thread and need to
        /// `.block_on(HostCall::call(...).await)` because
        /// `HostCall::call` is `async`. The handle is captured on
        /// the caller side (which owns the tokio context) and
        /// carried across the channel so the worker can enter it
        /// synchronously per-dispatch.
        tokio_handle: tokio::runtime::Handle,
        resp: oneshot::Sender<Result<Id, SdkError>>,
    },
    CallExport {
        instance_id: Id,
        export: String,
        args: Vec<wasmcm_runtime_api::ComponentValue>,
        resp: oneshot::Sender<Result<Vec<wasmcm_runtime_api::ComponentValue>, SdkError>>,
    },
    DropComponent(Id),
    DropInstance(Id),
    Shutdown,
}

/// What the worker returns from a successful `Cmd::Compile`: the
/// id it registered plus the imported instance names it walked out
/// of the parsed component. `imported_instance_names` conformance
/// (`component_metadata.imported_instance_names_returns_wit_canonical_names`)
/// requires the list — recon Risk #3.
///
/// Names are the wasmcm-runtime component's declared `imports` walk;
/// wasmcm-ir gives them in WIT-canonical form (e.g.
/// `"example:host/echo"`) which matches how v48 emits them
/// (`runtime/wasmtime/v48/src/component.rs` uses the same shape).
pub(crate) struct CompiledEntry {
    pub(crate) id: Id,
    pub(crate) imported_instance_names: Vec<String>,
}

/// Cheap-to-clone worker handle (`Arc<WorkerInner>`).
///
/// Sent from every async Runtime method. `WamrPortableRuntime`
/// itself never escapes the worker.
#[derive(Clone)]
pub(crate) struct WorkerHandle {
    inner: Arc<WorkerInner>,
}

impl std::fmt::Debug for WorkerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerHandle").finish_non_exhaustive()
    }
}

struct WorkerInner {
    tx: mpsc::Sender<Cmd>,
}

impl Drop for WorkerInner {
    fn drop(&mut self) {
        // Last handle drop → tell the worker to exit cleanly. If it
        // already exited the send fails silently; harmless.
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

impl WorkerHandle {
    pub(crate) fn spawn() -> RuntimeResult<Self> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        // Rendezvous channel for init report — surfaces
        // WamrPortableRuntime::new failures synchronously rather than
        // dying silently on the worker.
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(0);
        thread::Builder::new()
            .name("wasmos-runtime-wamr-cm".to_string())
            .spawn(move || {
                let runtime = match WamrPortableRuntime::new() {
                    Ok(r) => {
                        let _ = init_tx.send(Ok(()));
                        r
                    }
                    Err(()) => {
                        // WamrPortableRuntime::new is documented as
                        // currently-infallible but returns Result for
                        // symmetry. If it ever fails we surface a
                        // generic message — the () error type carries
                        // no detail.
                        let _ = init_tx.send(Err(
                            "WamrPortableRuntime::new failed (no detail — wamr-cm-host's \
                             error type is `()` today)"
                                .to_string(),
                        ));
                        return;
                    }
                };
                worker_loop(runtime, rx);
            })
            .map_err(|e| RuntimeError::msg(format!("wamr-cm worker thread spawn: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                inner: Arc::new(WorkerInner { tx }),
            }),
            Ok(Err(e)) => Err(RuntimeError::msg(e)),
            Err(_) => Err(RuntimeError::msg(
                "wamr-cm worker thread died before reporting init",
            )),
        }
    }

    fn send(&self, cmd: Cmd) -> RuntimeResult<()> {
        self.inner
            .tx
            .send(cmd)
            .map_err(|_| RuntimeError::msg("wamr-cm worker thread has exited"))
    }
}

/// Worker event loop — owns the [`WamrPortableRuntime`] plus the id-
/// keyed handle maps for its compiled components + live instances.
///
/// Runs on the dedicated OS thread. `WamrPortableRuntime`'s methods
/// are all sync (per its `ComponentRuntime` impl), so this loop is
/// straight-line — no `Handle::block_on` needed here (unlike the
/// core-Wasm sibling in `runtime/wamr/src/sdk.rs` which drives async
/// import handlers).
fn worker_loop(mut runtime: WamrPortableRuntime, rx: mpsc::Receiver<Cmd>) {
    let mut components: BTreeMap<Id, wasmcm_runtime::provider::RuntimeComponentHandle> =
        BTreeMap::new();
    // Companion cache of parsed imported-instance names per component.
    // Populated at compile time (recon Risk #3 fix) so `imported_instance_names`
    // returns the same list v48 emits.
    let mut component_imports: BTreeMap<Id, Vec<String>> = BTreeMap::new();
    // HostImports plumbing companion (Slice-3 follow-on): per
    // instance-typed import, the ordered method-name list that the
    // Instantiate command's dispatch closure uses for func-idx
    // reverse lookup. Populated at compile time by
    // `walk_imported_interface_methods` to avoid re-parsing on
    // every instantiate.
    let mut component_import_methods: BTreeMap<
        Id,
        std::collections::BTreeMap<String, Vec<String>>,
    > = BTreeMap::new();
    // Cached parsed `Arc<Component>` per id. Needed for the
    // HostImports-plumbing path which calls
    // `wasmcm_runtime::Runtime::instantiate_with_imports` directly
    // (recon Risk #1: the provider trait's `instantiate` refuses
    // non-empty ImportBags at this milestone). The empty-bag path
    // still routes through the provider trait via
    // `WamrPortableRuntime::instantiate` (component handle).
    let mut component_ir: BTreeMap<Id, Arc<wasmcm_ir::Component>> = BTreeMap::new();
    let mut instances: BTreeMap<Id, InstanceEntry> = BTreeMap::new();
    let mut next_component_id: Id = 1;
    let mut next_instance_id: Id = 1;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Compile { bytes, resp } => {
                // Two-step: (1) parse bytes ourselves to enumerate imports
                // for the metadata surface (`imported_instance_names`);
                // (2) hand to WamrPortableRuntime for the executable
                // build. If either side rejects the bytes, we classify
                // the error variant so the caller can produce the
                // correct RuntimeError shape.
                let (ir_arc, import_names, import_methods) =
                    match wasmcm_parser::parse(&bytes) {
                        Ok(ir) => {
                            let names = walk_imported_instance_names(&ir);
                            let methods = walk_imported_interface_methods(&ir);
                            (Arc::new(ir), names, methods)
                        }
                        Err(e) => {
                            let _ = resp.send(Err(SdkError::Compilation(e.to_string())));
                            continue;
                        }
                    };
                let out = runtime
                    .compile(&bytes)
                    .map(|handle| {
                        let id = next_component_id;
                        next_component_id += 1;
                        components.insert(id, handle);
                        component_imports.insert(id, import_names.clone());
                        component_import_methods.insert(id, import_methods);
                        component_ir.insert(id, ir_arc);
                        CompiledEntry {
                            id,
                            imported_instance_names: import_names,
                        }
                    })
                    .map_err(SdkError::from_wasmcm);
                let _ = resp.send(out);
            }
            Cmd::Instantiate {
                component_id,
                host_imports,
                wasi_env,
                tokio_handle,
                resp,
            } => {
                // Slice 1 of the wasi-on-wamr-cm arc: acknowledge
                // the WasiEnvironment carrier. Slice 2 turns this
                // into an actual `Module::set_wasi_context` call
                // through the wasmcm-cm-host-wamr layer. Until
                // then, log the intent so smokes can observe that
                // the plumbing works even before the wamrx wiring
                // lands. `WASMOS_WAMR_WASI_TRACE=1` opts into the
                // trace.
                // Roadmap-post-second-adapter §A1a Slice 2 — stage
                // the WASI ctx (if any) onto the WamrEngine's pending
                // slot immediately before dispatching through
                // wasmcm-runtime → HostEngine::instantiate. The next
                // HostEngine::instantiate call reads the slot with
                // `take_pending_wasi_ctx` and applies via
                // `Module::set_wasi_context`. If wasi_env is None
                // the slot stays empty and the fresh module receives
                // no WASI wiring (unchanged pre-Slice-2 behaviour).
                if let Some(env_ref) = wasi_env.as_ref() {
                    let ctx = translate_wasi_env(env_ref);
                    runtime.portable_runtime_mut().engine_mut().set_pending_wasi_ctx(ctx);
                }
                // Route through the provider-trait empty-bag path
                // ONLY when the component has NO imports at all —
                // preserves the Slice-3 fixture shape (no walker parse
                // needed, no stub-callback marshaling).
                //
                // As soon as the component declares ANY imports
                // (function-carrying OR type-only), route through
                // `instantiate_with_imports` so the stub-HostCallback
                // path in `build_wasmcm_import_map` handles type-only
                // interfaces. Surfaced 2026-09-26 by the vtpm-wasm
                // smoke: `tpm-ephemeral.component.wasm` imports
                // `tegmentum:tpm/types@0.1.0` (type-only); previously
                // routed through the empty-bag path even with empty
                // host_imports, which wasmcm-runtime's
                // `validate_ref_imports` rejected because it only
                // auto-skips `ExternType::Type(_)`, not
                // `ExternType::Instance(_)` with zero function exports.
                let has_component_imports = component_import_methods
                    .get(&component_id)
                    .is_some_and(|m| !m.is_empty());
                let out: Result<Id, SdkError> = if host_imports.is_empty()
                    && !has_component_imports
                {
                    // Empty-imports path — component has no imports
                    // AND caller supplied none.
                    match components.get(&component_id) {
                        Some(component) => {
                            let empty = ImportBag::new();
                            runtime
                                .instantiate(component, &empty)
                                .map(|handle| {
                                    let id = next_instance_id;
                                    next_instance_id += 1;
                                    instances
                                        .insert(id, InstanceEntry::ProviderHandle(handle));
                                    id
                                })
                                .map_err(SdkError::from_wasmcm)
                        }
                        None => Err(SdkError::Other(format!(
                            "no such component id: {component_id}"
                        ))),
                    }
                } else {
                    // Non-empty-imports path: bypass the provider
                    // trait (which refuses non-empty bags at this
                    // milestone, recon Risk #1) and call the inner
                    // `Runtime::instantiate_with_imports` directly.
                    // Needs the cached `Arc<Component>` we stashed
                    // at compile time.
                    let ir_opt = component_ir.get(&component_id).cloned();
                    let methods_opt = component_import_methods.get(&component_id);
                    match (ir_opt, methods_opt) {
                        (Some(ir), Some(methods)) => {
                            // Roadmap-post-second-adapter §A1b Slice
                            // 1b: fresh minter slot per instance.
                            // Populated after `instantiate_with_imports`
                            // returns (see below).
                            let minter_slot: MinterSlot = Arc::new(
                                std::sync::Mutex::new(None),
                            );
                            match build_wasmcm_import_map(
                                &host_imports,
                                methods,
                                tokio_handle,
                                minter_slot.clone(),
                            ) {
                                Ok(imports_map) => {
                                    // Reach through to the inner
                                    // Runtime<E> and call the M7
                                    // entry that accepts non-empty
                                    // bags.
                                    let inner = runtime.portable_runtime_mut();
                                    inner
                                        .instantiate_with_imports(ir, imports_map)
                                        .map(|inst| {
                                            // Slice 1b + 1c: build
                                            // the ResourceCtx and
                                            // install into the slot
                                            // so dispatch closures
                                            // see it at first
                                            // guest-call time. The
                                            // name→TypeIdx map is
                                            // built once here by
                                            // walking the component's
                                            // imported resource
                                            // types; dispatch
                                            // closures then look up
                                            // by (interface,
                                            // resource_name) tuple in
                                            // O(log n) per call.
                                            // Slice 1c + Slice 4: normalize
                                            // keys to base interface names
                                            // (no `@x.y.z` suffix). A guest
                                            // that imports
                                            // `"wasi:io/streams@0.2.6"` and a
                                            // handler that calls
                                            // `ctx.new_host_resource(
                                            // "wasi:io/streams@0.2.0", ...)`
                                            // both resolve via the same base
                                            // key. Matches
                                            // `default_wasi_import_for`'s
                                            // version-agnostic dispatch.
                                            let mut type_idx_map:
                                                std::collections::BTreeMap<
                                                    (String, String),
                                                    wasmcm_ir::TypeIdx,
                                                > = std::collections::BTreeMap::new();
                                            for (iface, res, ty) in inst.imported_resource_types() {
                                                let (base_iface, _v) =
                                                    crate::wasi_native::split_wit_version(&iface);
                                                type_idx_map.insert(
                                                    (base_iface.to_string(), res),
                                                    ty,
                                                );
                                            }
                                            let id = next_instance_id;
                                            next_instance_id += 1;
                                            let resource_ctx =
                                                crate::host_ctx::ResourceCtx {
                                                    minter: inst.host_resource_minter(),
                                                    type_idx_map: Arc::new(type_idx_map),
                                                    // Stable per-
                                                    // instance store id
                                                    // = instance id +
                                                    // 1 (avoid 0 which
                                                    // is the "unset"
                                                    // sentinel a
                                                    // future adapter
                                                    // might collide
                                                    // against). Any
                                                    // Value::Resource
                                                    // this ctx emits
                                                    // carries this id;
                                                    // resource_rep on
                                                    // return-path
                                                    // rejects
                                                    // cross-store
                                                    // handles.
                                                    store_id: u64::from(id) + 1,
                                                };
                                            *minter_slot
                                                .lock()
                                                .expect("minter_slot lock (install)")
                                                = Some(resource_ctx);
                                            // Wrap the raw
                                            // RuntimeInstance in the
                                            // provider's
                                            // RuntimeInstanceHandle
                                            // shape so downstream
                                            // get_export / call go
                                            // through the same code
                                            // path as the empty-bag
                                            // route.
                                            let handle = wrap_runtime_instance(inst);
                                            instances.insert(id, handle);
                                            id
                                        })
                                        .map_err(SdkError::from_wasmcm)
                                }
                                Err(e) => Err(e),
                            }
                        }
                        _ => Err(SdkError::Other(format!(
                            "no such component id or missing cached IR: {component_id}"
                        ))),
                    }
                };
                let _ = resp.send(out);
            }
            Cmd::CallExport {
                instance_id,
                export,
                args,
                resp,
            } => {
                let out = match instances.get_mut(&instance_id) {
                    Some(InstanceEntry::ProviderHandle(handle)) => {
                        // Empty-imports path — provider trait route.
                        // Immutable-handle-based; safe to keep the
                        // pre-follow-on shape.
                        match runtime.get_export(handle, &export) {
                            Ok(func) => runtime
                                .call(&func, &args)
                                .map_err(SdkError::from_wasmcm),
                            Err(e) => Err(SdkError::from_wasmcm(e)),
                        }
                    }
                    Some(InstanceEntry::Raw(instance)) => {
                        // HostImports-plumbing path — direct
                        // RuntimeInstance::call_export. Translates
                        // args + results through wasmcm-canonical
                        // (the shape RuntimeInstance uses; distinct
                        // from wasmcm-runtime-api's ComponentValue
                        // that the provider-trait layer expects).
                        let canon_args_res: RuntimeResult<Vec<_>> = args
                            .iter()
                            .map(api_to_canonical)
                            .collect();
                        match canon_args_res {
                            Ok(canon_args) => {
                                let engine = runtime.portable_runtime_mut().engine_mut();
                                match instance.call_export(engine, &export, &canon_args) {
                                    Ok(canon_results) => {
                                        let api_results: RuntimeResult<Vec<_>> =
                                            canon_results
                                                .iter()
                                                .map(canonical_to_api)
                                                .collect();
                                        api_results.map_err(|e| {
                                            SdkError::Other(format!(
                                                "wamr-cm call_export result lift failed: {e}"
                                            ))
                                        })
                                    }
                                    Err(e) => Err(SdkError::from_wasmcm(e)),
                                }
                            }
                            Err(e) => Err(SdkError::Other(format!(
                                "wamr-cm call_export arg lower failed: {e}"
                            ))),
                        }
                    }
                    None => Err(SdkError::Other(format!(
                        "no such instance id: {instance_id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Cmd::DropComponent(id) => {
                components.remove(&id);
                component_imports.remove(&id);
                component_import_methods.remove(&id);
                component_ir.remove(&id);
            }
            Cmd::DropInstance(id) => {
                instances.remove(&id);
            }
            Cmd::Shutdown => break,
        }
    }
}

/// Walk a parsed `wasmcm_ir::Component`'s declared imports and
/// return the WIT-canonical names of instance-typed imports only.
/// Recon Risk #3 / Slice 4 friction-ledger entry #3 closed.
///
/// `imported_instance_names()` semantically asks for INSTANCE
/// names (an imported interface = one imported instance whose
/// exports are the interface's funcs) — not per-method names, not
/// core-module or func-typed imports. `wasmcm_ir::ExternType::Instance`
/// is the discriminant. The conformance suite check
/// `component_metadata.imported_instance_names_returns_wit_canonical_names`
/// uses a fixture with one instance-typed interface import and
/// expects a single name back.
///
/// Deduplication + sort: two imports could carry the same base name
/// with different attribute lists; the API asks for distinct
/// instance NAMES so we dedup by the wire name. Sorted for stable
/// output across boots.
fn walk_imported_instance_names(ir: &wasmcm_ir::Component) -> Vec<String> {
    let mut names: Vec<String> = ir
        .imports
        .iter()
        .filter(|imp| matches!(imp.ty, wasmcm_ir::ExternType::Instance(_)))
        .map(|imp| imp.name.name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// HostImports plumbing companion to [`walk_imported_instance_names`]:
/// build a per-interface `Vec<String>` of method names in
/// declaration order (that ordering IS the func-idx numbering
/// wasmcm-runtime's `HostCallbackDispatch` uses, per the recon).
///
/// Reverse-lookup shape: `func_idx N` → `interface_methods[iface][N]`
/// gives the wasmos-side WIT method name to hand to
/// `HostCall::call(iface, method, args, ctx)`.
///
/// Interfaces whose type doesn't resolve (a type alias chain we
/// don't handle here) map to an empty vec — the eventual dispatch
/// will fail with `IndexOutOfBounds`-style error rather than
/// misdispatch. The Slice-3 fixture range is direct
/// `TypeDef::Instance` bodies via `Origin::Definition`.
pub(crate) fn walk_imported_interface_methods(
    ir: &wasmcm_ir::Component,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for imp in &ir.imports {
        let wasmcm_ir::ExternType::Instance(type_idx) = imp.ty else {
            continue;
        };
        let name = imp.name.name.to_string();
        let methods = resolve_instance_type_methods(ir, type_idx);
        out.insert(name, methods);
    }
    out
}

/// An instance entry — either from the provider-trait path
/// (empty imports) or the raw internal Runtime path (non-empty
/// imports). The two paths return different container shapes for
/// legacy reasons (provider trait wraps in a public handle;
/// internal Runtime returns raw RuntimeInstance).
///
/// CallExport branches on this to dispatch through the right
/// path — but ultimately the SAME `RuntimeInstance::call_export`
/// implementation runs on both, so behaviour matches.
pub(crate) enum InstanceEntry {
    /// Provider-trait handle. Compile→instantiate produced this
    /// via `WamrPortableRuntime::instantiate` (empty ImportBag).
    ProviderHandle(wasmcm_runtime::provider::RuntimeInstanceHandle),
    /// Raw `RuntimeInstance` produced by
    /// `Runtime::instantiate_with_imports`. HostImports-plumbing
    /// path (recon Risk #1 workaround).
    Raw(wasmcm_runtime::RuntimeInstance),
}

/// Wrap a raw `RuntimeInstance` in the enum variant CallExport
/// dispatches on. Kept as a fn for symmetry — the enum variant
/// is trivial to construct inline but the fn makes the callsite's
/// intent explicit.
fn wrap_runtime_instance(inst: wasmcm_runtime::RuntimeInstance) -> InstanceEntry {
    InstanceEntry::Raw(inst)
}

/// Roadmap-post-second-adapter §A1a Slice 2 — translate a wasmos
/// `WasiEnvironment` into a wamrx `WasiCtx` suitable for
/// `Module::set_wasi_context`.
///
/// **Preview1 only.** WAMR's built-in libc-wasi wires
/// `wasi_snapshot_preview1` imports. Preview2 guests (the common
/// wit-bindgen 0.3x+ shape) need a preview1↔preview2 shim on top
/// (Slice 3 / bytecodealliance/wasi-adapter) — the translation
/// here is orthogonal to that. Fields with no wamrx equivalent
/// are silently dropped; a `WASMOS_WAMR_WASI_TRACE=1` diagnostic
/// records what got mapped.
///
/// Mapping:
/// - `WasiEnvironment.args` → `WasiCtxBuilder::set_arguments`
/// - `WasiEnvironment.env` (Vec<(K, V)>) →
///   `WasiCtxBuilder::set_env_vars` (Vec of `KEY=VALUE`)
/// - `WasiEnvironment.preopens` → `WasiCtxBuilder::set_pre_open_path`
///   (host_path=real, guest_path=mapped)
/// - `WasiEnvironment.allow_network` (currently) → left off; wamrx
///   `set_allowed_address` + `set_allowed_dns` take explicit
///   allowlists, not a boolean. Adding a wide-open "*" would
///   diverge from the wasmtime adapter which honors the boolean
///   via wasmtime-wasi's own defaults. Preview1 doesn't have a
///   sockets surface anyway, so this is inert at Slice 2.
/// - `capture_stdout` / `capture_stderr` / `stdio_sink` — no wamrx
///   preview1 hook; silently dropped. Filed as a follow-on gap
///   in the friction ledger if the wamr-cm-vs-wasmtime smoke
///   diverges on captured output.
/// - `inherit_stdin/stdout/stderr` — WAMR's preview1 inherits
///   host stdio by default; toggling to closed streams requires
///   additional wamrx wiring not exercised at Slice 2.
pub(crate) fn translate_wasi_env(env: &WasiEnvironment) -> WasiCtx {
    let mut builder = WasiCtxBuilder::new();
    if !env.args.is_empty() {
        let args: Vec<&str> = env.args.iter().map(String::as_str).collect();
        builder = builder.set_arguments(args);
    }
    if !env.env.is_empty() {
        // WasiCtxBuilder expects flat `KEY=VALUE` strings.
        let pairs: Vec<String> = env
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let pair_refs: Vec<&str> = pairs.iter().map(String::as_str).collect();
        builder = builder.set_env_vars(pair_refs);
    }
    if !env.preopens.is_empty() {
        let hosts: Vec<String> = env
            .preopens
            .iter()
            .map(|p| p.host_path.to_string_lossy().into_owned())
            .collect();
        let guests: Vec<String> = env
            .preopens
            .iter()
            .map(|p| p.guest_path.clone())
            .collect();
        let host_refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let guest_refs: Vec<&str> = guests.iter().map(String::as_str).collect();
        builder = builder.set_pre_open_path(host_refs, guest_refs);
    }
    if std::env::var("WASMOS_WAMR_WASI_TRACE").ok().as_deref() == Some("1") {
        eprintln!(
            "wamr-cm: translate_wasi_env → WasiCtx (args={}, env={}, \
             preopens={}, allow_network={} [dropped-Slice2])",
            env.args.len(),
            env.env.len(),
            env.preopens.len(),
            env.allow_network,
        );
    }
    builder.build()
}

/// Translate wasmos-side host_imports + method-name tables into
/// the wasmcm_runtime-internal `ImportedInstance::HostCallback`
/// map shape that `Runtime::instantiate_with_imports` accepts.
///
/// Sibling to the (removed) `build_import_bag` — this bypasses
/// the wasmcm-runtime-api layer's `HostCallbackError` /
/// `HostProviderId` newtypes in favour of the internal
/// `wasmcm_runtime::{HostCallbackDispatch, HostProviderId,
/// ImportedInstance}` shapes.
/// Roadmap-post-second-adapter §A1b Slice 1b + 1c — the shared slot
/// that carries the enclosing `RuntimeInstance`'s
/// [`crate::host_ctx::ResourceCtx`] bundle (minter + name→TypeIdx
/// map + store_id) through the dispatch closures. The
/// Cmd::Instantiate handler creates a fresh slot per instance, hands
/// a clone to each dispatch closure, then installs the bundle into
/// the slot after `instantiate_with_imports` returns (the
/// RuntimeInstance whose minter/map go in the slot doesn't exist
/// yet at closure-construction time — the slot bridges the
/// chicken-and-egg).
pub(crate) type MinterSlot =
    Arc<std::sync::Mutex<Option<crate::host_ctx::ResourceCtx>>>;

fn build_wasmcm_import_map(
    host_imports: &[(String, Arc<dyn HostCall>)],
    import_methods: &std::collections::BTreeMap<String, Vec<String>>,
    tokio_handle: tokio::runtime::Handle,
    minter_slot: MinterSlot,
) -> Result<std::collections::BTreeMap<String, WrImportedInstance<'static>>, SdkError> {
    let host_by_name: std::collections::BTreeMap<&str, &Arc<dyn HostCall>> = host_imports
        .iter()
        .map(|(k, v)| (k.as_str(), v))
        .collect();
    for iface in import_methods.keys() {
        if host_by_name.contains_key(iface.as_str()) {
            continue;
        }
        // Type-only interfaces (WIT interfaces exporting only types,
        // no functions) don't need a caller-supplied handler — the
        // component uses the types structurally but never CALLS the
        // interface. wamr-cm's `walk_imported_interface_methods`
        // returns an empty Vec for these; wasmcm-runtime's
        // `validate_ref_imports` auto-skips a missing map entry for
        // these too (roadmap-post-second-adapter §A2, landed
        // alongside this simplification) — so the map may omit the
        // interface entirely and no stub HostCallback is needed.
        //
        // Surfaced 2026-09-26 by the vtpm-wasm smoke on wamr-cm:
        // libtpms's `tpm-ephemeral.component.wasm` imports
        // `tegmentum:tpm/types@0.1.0` (a type-only interface) which
        // wasmtime auto-satisfies. Pre-A2, wamr-cm compensated by
        // synthesizing a stub HostCallback with `num_funcs = 0`;
        // post-A2, the omission is legal at the runtime layer.
        if import_methods.get(iface).is_none_or(Vec::is_empty) {
            continue;
        }
        return Err(SdkError::UnsatisfiedImport(iface.clone()));
    }

    let mut map: std::collections::BTreeMap<String, WrImportedInstance<'static>> =
        std::collections::BTreeMap::new();

    // First pass: register real callbacks for interfaces the caller
    // supplied a HostCall for.
    for (idx, (iface_name, host_call)) in host_imports.iter().enumerate() {
        let Some(method_names) = import_methods.get(iface_name).cloned() else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation)]
        let num_funcs = method_names.len() as u32;
        let provider_id = WrHostProviderId(idx as u32);
        let dispatch = build_wasmcm_dispatch(
            iface_name.clone(),
            method_names,
            host_call.clone(),
            tokio_handle.clone(),
            minter_slot.clone(),
        );
        map.insert(
            iface_name.clone(),
            WrImportedInstance::HostCallback {
                provider_id,
                num_funcs,
                dispatch,
                memory: None,
            },
        );
    }

    // NOTE: pre-A2, a second pass here synthesized stub HostCallbacks
    // (`num_funcs = 0`) for type-only interfaces so wasmcm-runtime's
    // import-validation gate would accept them. Post-A2
    // (roadmap-post-second-adapter §A2), the runtime auto-skips a
    // missing map entry for `ExternType::Instance(idx)` whose
    // instance-type declares zero function exports — same shape as
    // the pre-existing `ExternType::Type(_)` auto-skip. The stub
    // loop is no longer needed, so type-only interfaces simply
    // fall through the first pass and remain absent from `map`.
    Ok(map)
}

/// Build a `wasmcm_runtime::HostCallbackDispatch` closure. Same
/// shape as `build_host_callback_dispatch` below (which targets
/// the API layer's shape) but returns wasmcm-runtime's
/// `RuntimeError` directly.
fn build_wasmcm_dispatch(
    iface_name: String,
    method_names: Vec<String>,
    host_call: Arc<dyn HostCall>,
    tokio_handle: tokio::runtime::Handle,
    minter_slot: MinterSlot,
) -> WrHostCallbackDispatch {
    // The closure signature uses wasmcm_canonical::ComponentValue
    // (that's the type wasmcm_runtime::HostCallbackDispatch expects
    // at call sites like `RuntimeInstance::call_export_core`). Our
    // wasmos-side HostCall uses wasmos Value; we translate through
    // wasmcm-runtime-api's ComponentValue (via wamr-cm's own
    // marshal module) plus the api↔canonical translator.
    use wasmcm_canonical::ComponentValue as CanonicalValue;
    Arc::new(
        move |func_idx: u32, args: &[CanonicalValue]| -> Result<Vec<CanonicalValue>, WasmcmRuntimeError> {
            let method = method_names.get(func_idx as usize).ok_or_else(|| {
                WasmcmRuntimeError::Unsupported(format!(
                    "wamr-cm dispatch: func_idx {func_idx} out of range \
                     for interface {iface_name:?} (has {} methods)",
                    method_names.len()
                ))
            })?;

            // canonical → api → wasmos Value
            let mut wasmos_args: Vec<Value> = Vec::with_capacity(args.len());
            for (i, arg) in args.iter().enumerate() {
                let api_val = canonical_to_api(arg).map_err(|e| {
                    WasmcmRuntimeError::Unsupported(format!(
                        "wamr-cm dispatch: arg #{i} canonical→api for \
                         {iface_name}.{method}: {e}"
                    ))
                })?;
                let wasmos_val = component_to_value(&api_val).map_err(|e| {
                    WasmcmRuntimeError::Unsupported(format!(
                        "wamr-cm dispatch: arg #{i} api→wasmos for \
                         {iface_name}.{method}: {e}"
                    ))
                })?;
                wasmos_args.push(wasmos_val);
            }

            // Roadmap-post-second-adapter §A1b Slice 1b (2026-09-26):
            // snapshot the current minter (if any) at call time.
            // The SDK's Cmd::Instantiate handler installs the minter
            // into this slot AFTER `instantiate_with_imports` returns
            // — closures fire only after that, so the slot is always
            // populated at guest-call time.
            let minter_snapshot = minter_slot.lock().unwrap().clone();

            // block_on the async HostCall::call — sync-in-async-out
            // hop the recon §"HostImports plumbing answer" prescribes.
            let host_call_ref = host_call.clone();
            let iface_for_call = iface_name.clone();
            let method_for_call = method.clone();
            let handle_ref = tokio_handle.clone();
            let call_result: RuntimeResult<Vec<Value>> = handle_ref.block_on(async move {
                let mut ctx_impl = match minter_snapshot {
                    Some(rc) => WamrCmHostCallCtx::with_resources(rc),
                    None => WamrCmHostCallCtx::stateless(),
                };
                let mut ctx = HostCallContext::new(&mut ctx_impl);
                host_call_ref
                    .call(&mut ctx, &method_for_call, wasmos_args)
                    .await
            });
            let results = call_result.map_err(|e| {
                WasmcmRuntimeError::Unsupported(format!(
                    "wamr-cm dispatch: {iface_for_call}.{method} \
                     handler failed: {e}"
                ))
            })?;

            // wasmos Value → api → canonical
            let mut out: Vec<CanonicalValue> = Vec::with_capacity(results.len());
            for (i, v) in results.iter().enumerate() {
                let api_val = value_to_component(v).map_err(|e| {
                    WasmcmRuntimeError::Unsupported(format!(
                        "wamr-cm dispatch: result #{i} wasmos→api for \
                         {iface_name}.{method}: {e}"
                    ))
                })?;
                let canon_val = api_to_canonical(&api_val).map_err(|e| {
                    WasmcmRuntimeError::Unsupported(format!(
                        "wamr-cm dispatch: result #{i} api→canonical for \
                         {iface_name}.{method}: {e}"
                    ))
                })?;
                out.push(canon_val);
            }
            Ok(out)
        },
    )
}

/// Resolve an instance-typed `TypeIdx` to its exported method-name
/// list (in wire order). Mirrors the `pub(crate)`
/// `wasmcm_runtime::interface_slot::extract_iface_func_names`
/// helper — reimplemented here because that helper isn't
/// accessible to downstream crates.
///
/// Only the `Origin::Definition` case is walked: the type was
/// introduced by an inline `type` declaration in this component
/// (the common case for wasi-style / example-fixture imports).
/// Alias / re-import chains resolve to an empty vec — a Slice-4
/// follow-on when a workload hits them.
fn resolve_instance_type_methods(
    ir: &wasmcm_ir::Component,
    type_idx: wasmcm_ir::TypeIdx,
) -> Vec<String> {
    // `TypeIdx` is a producer-order index into `types_by_idx`
    // (introducing-space), which for `Origin::Definition(N)`
    // points at `types[N]` (the raw TypeDef). Other origins
    // (Import / Alias) are Slice-4 follow-ons.
    // Synthetic TypeIdx entries live in `synthetic_type_store`, not
    // the wire-parsed types_by_idx — Slice-4 follow-on. Slice-3
    // wamr-cm import fixtures use plain wire-parsed types.
    if type_idx.is_synthetic() {
        return Vec::new();
    }
    let raw = type_idx.0;
    let resolved = ir.types_by_idx.get(raw as usize).copied();
    let type_def_idx = match resolved.map(|r| r.origin) {
        Some(wasmcm_ir::Origin::Definition(n)) => n as usize,
        _ => return Vec::new(),
    };
    let Some(td) = ir.types.get(type_def_idx) else {
        return Vec::new();
    };
    let wasmcm_ir::TypeDef::Instance(body) = td else {
        return Vec::new();
    };
    let mut methods: Vec<String> = Vec::new();
    for decl in body.decls.iter() {
        let wasmcm_ir::InstanceTypeDecl::Export { name, ty } = decl else {
            continue;
        };
        let wasmcm_ir::ComponentTypeExtern::Func(_) = ty else {
            continue;
        };
        // `name` is a StringId — resolve via the component's
        // string table. Missing entries would be a parser bug;
        // skip defensively rather than panic.
        let Some(method_name) = ir.strings.get(*name) else {
            continue;
        };
        methods.push(method_name.to_string());
    }
    methods
}

// ── wasmos-runtime-api CompiledComponent impl ────────────────────

/// `CompiledComponentImpl` for a wamr-cm-compiled component.
///
/// Carries the worker-side id plus a `WorkerHandle` clone so it can
/// send `DropComponent` on drop. Passed through `Runtime::instantiate`
/// as a `&CompiledComponent`; adapters recover their concrete type via
/// `.as_any().downcast_ref()`.
pub(crate) struct WamrCmCompiledComponent {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) imported_instance_names: Vec<String>,
    pub(crate) worker: WorkerHandle,
}

impl CompiledComponentImpl for WamrCmCompiledComponent {
    fn name(&self) -> &str {
        &self.name
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn imported_instance_names(&self) -> Vec<String> {
        // Slice 4 friction-ledger entry #3 closed: worker walks the
        // parsed `wasmcm_ir::Component`'s imports at compile time
        // and caches the WIT-canonical names here.
        self.imported_instance_names.clone()
    }
}

impl Drop for WamrCmCompiledComponent {
    fn drop(&mut self) {
        let _ = self.worker.send(Cmd::DropComponent(self.id));
    }
}

// ── wasmos-runtime-api Instance impl ─────────────────────────────

/// `InstanceImpl` for a wamr-cm-instantiated component.
pub(crate) struct WamrCmInstance {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) worker: WorkerHandle,
    /// Consumer-supplied per-instance state, per
    /// `ExecutionContext::consumer_state`. Stored here so
    /// `InstanceImpl::consumer_state_mut` can hand it back to
    /// consumers who reach for it between call_export
    /// invocations (parity with wasmtime v48's `HostState`-side
    /// storage). Currently only surfaced through the outer
    /// `Instance::consumer_state_mut` accessor — the worker-side
    /// host-callback bridge does NOT thread it into
    /// `HostCallContext::consumer_state` yet (that's the
    /// wasmcm-runtime host-callback dispatch model's own
    /// `HostCallbackDispatch` signature question; deferred until
    /// a workload needs it inside a host callback specifically).
    pub(crate) consumer_state:
        Option<Box<dyn std::any::Any + Send + 'static>>,
}

#[async_trait]
impl InstanceImpl for WamrCmInstance {
    fn name(&self) -> &str {
        &self.name
    }

    fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        // Deref the Box so the returned reference targets the
        // consumer's actual T (post-downcast in
        // Instance::consumer_state_mut's typed wrapper), not the
        // outer Box container.
        self.consumer_state.as_mut().map(|b| &mut **b)
    }

    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        // WASI isn't wired on the wamr-cm path (wasmcm-runtime doesn't
        // ship a WASI implementation). Consumer that needs
        // wasi:cli/run should guard on adapter capability set.
        //
        // Slice 4 friction-ledger entry #5: the conformance suite
        // expects `MissingImport` on WASI-less guests, so this arm
        // was accepted as a semantic difference (adapter honestly
        // reports capability unavailability rather than
        // per-call MissingImport). The suite-side fix accepts either
        // shape; this arm stays as-is (`CapabilityUnavailable` is
        // the architecturally-honest choice per the redesign
        // proposal §3.1).
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            wasmos_runtime_api::CapabilityId::from("wasi:p2"),
            Vec::new(),
        )))
    }

    async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        // Lower on the caller side (no thread hop needed for lowering).
        let mut cvs = Vec::with_capacity(args.len());
        for a in args {
            cvs.push(value_to_component(a)?);
        }
        let (tx, rx) = oneshot::channel();
        self.worker.send(Cmd::CallExport {
            instance_id: self.id,
            export: name.to_string(),
            args: cvs,
            resp: tx,
        })?;
        let raw = rx
            .await
            .map_err(|_| RuntimeError::msg("wamr-cm worker dropped call_export response"))?
            .map_err(SdkError::into_runtime_error)?;
        // Lift on the caller side too.
        let mut out = Vec::with_capacity(raw.len());
        for cv in &raw {
            out.push(component_to_value(cv)?);
        }
        Ok(out)
    }
}

impl Drop for WamrCmInstance {
    fn drop(&mut self) {
        let _ = self.worker.send(Cmd::DropInstance(self.id));
    }
}

// ── Async entry points (called from the Runtime trait impl) ───────

/// SDK-side `compile_component`: read source, send `Cmd::Compile`,
/// wrap the returned id in a `WamrCmCompiledComponent`.
pub(crate) async fn compile_component(
    worker: &WorkerHandle,
    source: ComponentSource,
) -> RuntimeResult<CompiledComponent> {
    let (bytes, name) = match source {
        ComponentSource::Bytes { bytes, name } => (
            bytes.to_vec(),
            name.unwrap_or_else(|| "<unnamed>".to_string()),
        ),
        ComponentSource::Path { path, name } => {
            let name = name.unwrap_or_else(|| {
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("<unnamed>")
                    .to_string()
            });
            let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
                .await
                .map_err(|e| RuntimeError::msg(format!("wamr-cm compile_component join: {e}")))?
                .map_err(|e| RuntimeError::msg(format!("wamr-cm compile_component read: {e}")))?;
            (bytes, name)
        }
        ComponentSource::Precompiled { .. } => {
            // Slice 4 friction-ledger entry #2 closed: consumers
            // pattern-match on the Compilation variant to distinguish
            // "these bytes can't compile" from "runtime crashed". The
            // pre-fix `Internal` shape mismatched wasmtime's
            // Compilation return for the same input.
            return Err(RuntimeError::Compilation(CompilationError::new(
                "wamr-cm adapter does not support Precompiled sources",
            )));
        }
    };
    let (tx, rx) = oneshot::channel();
    worker.send(Cmd::Compile { bytes, resp: tx })?;
    let entry = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr-cm worker dropped compile response"))?
        .map_err(SdkError::into_runtime_error)?;
    let inner: Arc<dyn CompiledComponentImpl> = Arc::new(WamrCmCompiledComponent {
        id: entry.id,
        name,
        imported_instance_names: entry.imported_instance_names,
        worker: worker.clone(),
    });
    Ok(CompiledComponent::from_impl(inner))
}

/// SDK-side `instantiate`: recover the wamr-cm component id, send
/// `Cmd::Instantiate` with an `ImportBag` built from
/// `context.host_imports` (2026-09-26 HostImports-plumbing
/// follow-on to Slice 3's original empty-bag punt).
///
/// Host_imports flow:
/// - Empty `context.host_imports` → empty `ImportBag` (Slice 3
///   fixture path — behavior unchanged).
/// - Non-empty → worker walks the component's declared
///   instance-typed imports, matches each to a HostCall by
///   interface name, builds a `HostCallback` per match with a
///   dispatch closure routing func-idx → method-name → wasmos
///   `HostCall::call(...)`. See `build_import_bag` in this file
///   for the wiring.
pub(crate) async fn instantiate(
    worker: &WorkerHandle,
    component: &CompiledComponent,
    context: ExecutionContext,
) -> RuntimeResult<Instance> {
    let component_impl = component.as_any().downcast_ref::<WamrCmCompiledComponent>();
    let wc = match component_impl {
        Some(wc) => wc,
        None => {
            return Err(RuntimeError::msg(
                "wamr-cm instantiate: CompiledComponent did not come from wamr-cm",
            ));
        }
    };
    // Flatten HostImports to a Vec<(String, Arc<dyn HostCall>)>
    // that survives the mpsc hop. Vec is convenient because we
    // don't require map-lookup on the worker side — the worker
    // iterates for provider-id assignment + method-list matching.
    let mut host_imports: Vec<(String, Arc<dyn HostCall>)> = context
        .host_imports
        .iter()
        .map(|(iface, handler)| (iface.to_string(), handler.clone()))
        .collect();
    // Extract consumer_state now (mutable move out of context);
    // stashed on the returned `WamrCmInstance` for
    // `Instance::consumer_state_mut` access. See the field docs
    // on `WamrCmInstance::consumer_state` for the current
    // Instance-side surface vs the deferred host-callback thread.
    let consumer_state = context.consumer_state;
    // Roadmap-post-second-adapter §A1a Slice 1: extract the caller's
    // WasiEnvironment (if any) and thread it through the mpsc so
    // Slice 2's `Module::set_wasi_context` call has the data. `None`
    // means the caller did not opt into WASI wiring — same effect
    // as the pre-Slice-1 behaviour where `context.wasi` was silently
    // dropped.
    let wasi_env = context.wasi.clone();
    // Roadmap-post-second-adapter §A1a Slice 3: when the caller
    // provides a WasiEnvironment via `.with_wasi(...)`, auto-inject
    // wasmos-native preview2 WASI HostCallbacks for any WASI
    // interface the guest imports that the caller has NOT already
    // registered. Mirrors wasmtime-wasi's `add_to_linker_async`
    // posture: preview1 core imports come from wamrx's own
    // `set_wasi_context` (already wired in Slice 2), preview2
    // component imports come from this adapter's `wasi_native`
    // handlers. Matching is version-agnostic so a handler defined
    // at `@0.2.0` also services a `@0.2.6` guest — the WIT surface
    // stays additive across preview2 point releases.
    if let Some(ref env_ref) = wasi_env {
        let already_registered: std::collections::HashSet<String> = host_imports
            .iter()
            .map(|(iface, _)| iface.clone())
            .collect();
        // Slice 17 (2026-09-27): build ONE FsTable per instantiate
        // so wasi:filesystem/preopens + wasi:filesystem/types
        // handlers share a consistent descriptor table.
        let fs_table = crate::wasi_native::FsTable::from_wasi_env(env_ref);
        // Slice 21 (2026-09-27): build ONE SocketTable per
        // instantiate so the four sockets handlers share state.
        let socket_table = crate::wasi_native::SocketTable::default();
        // Slice 22 (2026-09-27): build ONE HttpTable so
        // wasi:http/types fields/outgoing-request state persists
        // across method calls on the same instance.
        let http_table = crate::wasi_native::HttpTable::default();
        for guest_iface in &wc.imported_instance_names {
            if already_registered.contains(guest_iface) {
                continue;
            }
            // Real native handler wins where we have one.
            if let Some(handler) =
                crate::wasi_native::default_wasi_import_for_with_all_tables(
                    guest_iface,
                    env_ref,
                    Some(&fs_table),
                    Some(&socket_table),
                    Some(&http_table),
                )
            {
                host_imports.push((guest_iface.clone(), handler));
                continue;
            }
            // Trap-on-invocation stub for every OTHER wasi:* interface
            // the guest imports. Lets the guest instantiate today; if
            // the guest actually calls a stubbed method the trap
            // surfaces the gap loudly (see `wasi_stub_for`). Non-WASI
            // interfaces are the caller's responsibility — no stub.
            if crate::wasi_native::is_wasi_interface(guest_iface) {
                host_imports.push((
                    guest_iface.clone(),
                    crate::wasi_native::wasi_stub_for(guest_iface),
                ));
            }
        }
    }
    // Capture the tokio runtime handle NOW (caller side, still in
    // async context) so the worker's dispatch closures can enter
    // it later. If the caller isn't inside a tokio runtime, this
    // returns an error — surface it as a wamr-cm-side setup
    // failure rather than crash the worker.
    let tokio_handle = if host_imports.is_empty() {
        // Placeholder handle — worker won't call .block_on when the
        // bag is empty. Reach for current handle only when needed;
        // fabricate a dummy that never gets used.
        match tokio::runtime::Handle::try_current() {
            Ok(h) => h,
            Err(_) => {
                // No tokio context AND empty host_imports = fine;
                // give the worker something valid (a fresh
                // single-thread runtime handle it never uses).
                // Building a Runtime just to grab its handle is
                // wasteful; instead pass the current handle if
                // present or synthesize one on-demand — for the
                // no-imports fast path we skip this branch (worker
                // never touches the handle).
                fabricate_never_used_handle()?
            }
        }
    } else {
        tokio::runtime::Handle::try_current().map_err(|e| {
            RuntimeError::msg(format!(
                "wamr-cm instantiate: host_imports present but no \
                 tokio runtime in scope: {e}. Wrap the caller in \
                 `#[tokio::main]` or spawn on a Runtime handle."
            ))
        })?
    };
    let (tx, rx) = oneshot::channel();
    worker.send(Cmd::Instantiate {
        component_id: wc.id,
        host_imports,
        wasi_env,
        tokio_handle,
        resp: tx,
    })?;
    let id = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr-cm worker dropped instantiate response"))?
        .map_err(SdkError::into_runtime_error)?;
    let inner: Box<dyn InstanceImpl> = Box::new(WamrCmInstance {
        id,
        name: wc.name.clone(),
        worker: worker.clone(),
        consumer_state,
    });
    Ok(Instance::from_impl(inner))
}

/// Fabricate a tokio runtime handle when the caller isn't in a
/// tokio context AND the worker won't actually use it (empty
/// host_imports case).
///
/// Creates a fresh single-thread runtime, keeps it alive via a
/// leaked `Box` (justified: this path is exceedingly rare — a
/// caller with no host_imports NOT in a tokio context — and the
/// runtime is process-lifetime OK; the leak amounts to one
/// idle runtime per unusual caller which is bounded in practice).
///
/// A cleaner design would restructure `Cmd::Instantiate` to make
/// `tokio_handle` `Option<Handle>` and thread the None through to
/// the worker's dispatch site. Deferred to a follow-on because
/// this path isn't reached by any current consumer (every wamr-cm
/// caller today is a tokio test).
fn fabricate_never_used_handle() -> RuntimeResult<tokio::runtime::Handle> {
    use std::sync::OnceLock;
    static FALLBACK: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = FALLBACK.get_or_init(|| {
        // If this fails, panicking is the right call — we're in a
        // process-startup path with no way to recover.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("wamr-cm fallback tokio runtime init")
    });
    Ok(rt.handle().clone())
}

#[cfg(test)]
mod translate_wasi_env_tests {
    //! Roadmap-post-second-adapter §A1a Slice 2 — direct unit tests
    //! for the wasmos WasiEnvironment → wamrx WasiCtx translation.
    //! Isolated from the mpsc plumbing test in `lib.rs::sdk_tests` so
    //! failures here surface as translation bugs rather than
    //! plumbing bugs.
    //!
    //! These tests do NOT need `#[cfg(feature = "wamr-cm-sdk")]`
    //! because the translate helper is available in every sdk build
    //! and the wamrx WasiCtx is a pure Rust struct with getters.
    //! The tests DO need the wamr-cm-sdk feature transitively
    //! because they name `wamr_rust_sdk` types re-exported through
    //! wasmcm-cm-host-wamr.

    use super::*;
    use wasmos_runtime_api::wasi::WasiEnvironment;

    #[test]
    fn translate_empty_env_yields_empty_ctx() {
        let env = WasiEnvironment::sandboxed();
        let ctx = translate_wasi_env(&env);
        assert!(ctx.get_arguments().is_empty(), "sandboxed has no args");
        assert!(ctx.get_env_vars().is_empty(), "sandboxed has no env");
        assert!(
            ctx.get_preopen_real_paths().is_empty(),
            "sandboxed has no preopens"
        );
    }

    #[test]
    fn translate_args_preserves_order_and_content() {
        let env = WasiEnvironment::sandboxed().with_args(vec![
            "prog".to_string(),
            "--flag".to_string(),
            "value".to_string(),
        ]);
        let ctx = translate_wasi_env(&env);
        let args = ctx.get_arguments();
        assert_eq!(args.len(), 3, "3 args in; 3 args in the WasiCtx");
        assert_eq!(args[0].to_str().unwrap(), "prog");
        assert_eq!(args[1].to_str().unwrap(), "--flag");
        assert_eq!(args[2].to_str().unwrap(), "value");
    }

    #[test]
    fn translate_env_pairs_flatten_to_key_equals_value() {
        let env = WasiEnvironment::sandboxed()
            .with_env("KEY_A", "val-a")
            .with_env("KEY_B", "val-b");
        let ctx = translate_wasi_env(&env);
        let env_vars = ctx.get_env_vars();
        assert_eq!(env_vars.len(), 2);
        assert_eq!(env_vars[0].to_str().unwrap(), "KEY_A=val-a");
        assert_eq!(env_vars[1].to_str().unwrap(), "KEY_B=val-b");
    }

    #[test]
    fn translate_preopens_pair_host_and_guest_paths() {
        // Cross-platform-safe paths (WAMR's preopen validator can
        // reject non-existent paths at set_wasi_context time, but
        // the translation helper itself just marshals the strings).
        let env = WasiEnvironment::sandboxed()
            .with_preopen(wasmos_runtime_api::wasi::Preopen::read_only(
                "/host/one", "/guest/one",
            ))
            .with_preopen(wasmos_runtime_api::wasi::Preopen::read_write(
                "/host/two", "/guest/two",
            ));
        let ctx = translate_wasi_env(&env);
        let hosts = ctx.get_preopen_real_paths();
        let guests = ctx.get_preopen_mapped_paths();
        assert_eq!(hosts.len(), 2);
        assert_eq!(guests.len(), 2);
        assert_eq!(hosts[0].to_str().unwrap(), "/host/one");
        assert_eq!(hosts[1].to_str().unwrap(), "/host/two");
        assert_eq!(guests[0].to_str().unwrap(), "/guest/one");
        assert_eq!(guests[1].to_str().unwrap(), "/guest/two");
    }

    #[test]
    fn translate_drops_unsupported_wamrx_preview1_fields() {
        // The helper's contract: fields with no wamrx preview1 hook
        // are dropped silently. This test locks in that contract
        // (WASMOS_WAMR_WASI_TRACE=1 emits a diagnostic but the
        // returned WasiCtx is unaffected). Guards against a future
        // Slice-3 change that surfaces these as errors without
        // updating the contract.
        let (env, _stdout) = WasiEnvironment::sandboxed()
            .with_network()
            .with_ip_name_lookup()
            .with_stdout_capture();
        let (env, _stderr) = env.with_stderr_capture();
        let ctx = translate_wasi_env(&env);
        // Args/env/preopens are unaffected by network toggles or
        // capture buffers — they should still round-trip empty.
        assert!(ctx.get_arguments().is_empty());
        assert!(ctx.get_env_vars().is_empty());
        assert!(ctx.get_preopen_real_paths().is_empty());
    }

    // ---- SdkError::into_runtime_error WasiExit tag decoding
    // (Slice-9-extension, 2026-09-27) ----

    #[test]
    fn sdk_error_decodes_wasi_exit_zero_tag() {
        let e = SdkError::Other("wasmos-wamr-cm:wasi-exit:0".to_string());
        match e.into_runtime_error() {
            RuntimeError::WasiExit(0) => {}
            other => panic!("expected WasiExit(0), got {other:?}"),
        }
    }

    #[test]
    fn sdk_error_decodes_wasi_exit_nonzero_tag() {
        let e = SdkError::Other("wasmos-wamr-cm:wasi-exit:42".to_string());
        match e.into_runtime_error() {
            RuntimeError::WasiExit(42) => {}
            other => panic!("expected WasiExit(42), got {other:?}"),
        }
    }

    #[test]
    fn sdk_error_decodes_wasi_exit_tag_when_wrapped_in_trap_prefix() {
        // wamr-cm-host formats the trap as
        // "wasm_runtime_call_wasm: <message>". Ensure the SDK's
        // rsplit_once finds the tag even when nested inside a wider
        // trap message.
        let e = SdkError::Other(
            "trap: wasm_runtime_call_wasm: wasmos-wamr-cm:wasi-exit:7"
                .to_string(),
        );
        match e.into_runtime_error() {
            RuntimeError::WasiExit(7) => {}
            other => panic!("expected WasiExit(7), got {other:?}"),
        }
    }

    #[test]
    fn sdk_error_falls_back_to_msg_when_not_wasi_exit_tag() {
        let e = SdkError::Other("some other trap".to_string());
        match e.into_runtime_error() {
            RuntimeError::WasiExit(_) => {
                panic!("non-tag message must not decode to WasiExit")
            }
            _ => {}
        }
    }
}
