//! `wamr-sdk` feature module — Session 2 real wiring against
//! [`wamrx`](https://crates.io/crates/wamrx).
//!
//! ## Architectural note (Gap 2 correction to the recon)
//!
//! `wamrx::Engine` / `Module` / `Instance` are all `!Send` and
//! `!Sync` — WAMR is single-threaded per runtime, and wamrx
//! enforces it structurally via `Rc<...>`. The Phase 6.11 recon
//! proposed wrapping sync WAMR calls in
//! `tokio::task::spawn_blocking` at the async trait boundary, but
//! `spawn_blocking` needs a `Send` closure so that pattern won't
//! compile.
//!
//! Execution architecture: each [`super::WamrRuntime`] spawns a
//! **dedicated OS worker thread** that owns the `wamrx::Engine`
//! plus every derived Module / Instance. Async trait methods
//! forward a [`Command`] to the worker via a `std::sync::mpsc`
//! channel and receive the response over a
//! `tokio::sync::oneshot::channel`. The wasmos-side handles
//! (`WamrCompiledModule` / `WamrModuleInstance`) are opaque `Send
//! + Sync` id-carrying stubs — the real WAMR state lives only on
//! the worker thread.
//!
//! Same net effect as `spawn_blocking` (one thread hop per call)
//! but honours wamrx's `!Send` types.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use std::collections::HashMap;

use async_trait::async_trait;
use tokio::sync::oneshot;
use wamrx::{Engine, FuncType, Linker, Module, Val, ValType};

use wasmos_runtime_api::component::{CompiledModuleImpl, ComponentSource};
use wasmos_runtime_api::core_imports::{CoreImportFn, CoreImports};
use wasmos_runtime_api::runtime::ModuleInstanceImpl;
use wasmos_runtime_api::{CoreValue, RuntimeError, RuntimeResult};

/// Monotonic id space shared between Modules and Instances.
type Id = u64;

/// Requests the async trait bodies send to the worker thread.
///
/// Each variant carries a `oneshot::Sender` for the worker's reply.
/// A closed channel (worker gone) surfaces as
/// [`RuntimeError::Internal`] to the caller.
enum Command {
    Compile {
        bytes: Vec<u8>,
        resp: oneshot::Sender<Result<Id, wamrx::Error>>,
    },
    Instantiate {
        module_id: Id,
        /// Session-3: caller-supplied host-import handlers. The
        /// worker walks the module's imports section, matches each
        /// declared `(module, name)` against this map, and calls
        /// `Linker::define_func` for every hit. Unmatched
        /// registrations are silently unused (matches
        /// `HostImports`/wasmtime-adapter semantics).
        core_imports: CoreImports,
        /// tokio runtime handle the async caller was running on.
        /// Captured at instantiate_module time (before the
        /// command hops threads) so the worker's import
        /// trampolines can drive async `CoreImportFn::call`
        /// futures via `handle.block_on(fut)`. Multi-threaded
        /// runtime required to avoid the ADAPTER_GUIDE
        /// current-thread deadlock.
        handle: tokio::runtime::Handle,
        resp: oneshot::Sender<Result<Id, wamrx::Error>>,
    },
    Call {
        instance_id: Id,
        name: String,
        args: Vec<CoreValue>,
        resp: oneshot::Sender<Result<Vec<CoreValue>, wamrx::Error>>,
    },
    DropModule(Id),
    DropInstance(Id),
    /// Explicit shutdown — the worker exits cleanly on receipt.
    /// Sent by `WorkerHandle::Drop`.
    Shutdown,
}

/// The worker-thread handle. Cheap to clone (`Arc`); Send + Sync.
///
/// One handle lives inside [`super::WamrRuntime`]; further clones
/// live inside each [`WamrCompiledModule`] and [`WamrModuleInstance`]
/// so they can send drop-requests to the worker on their own Drop.
#[derive(Clone)]
pub(crate) struct WorkerHandle {
    inner: Arc<WorkerHandleInner>,
}

impl std::fmt::Debug for WorkerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Don't leak channel-state details — a WorkerHandle is
        // architecturally opaque.
        f.debug_struct("WorkerHandle").finish_non_exhaustive()
    }
}

struct WorkerHandleInner {
    tx: mpsc::Sender<Command>,
}

impl WorkerHandle {
    /// Spawn a fresh worker thread. Returns a handle; the thread
    /// runs until the handle (and every clone) drops.
    pub(crate) fn spawn() -> Result<Self, RuntimeError> {
        let (tx, rx) = mpsc::channel::<Command>();
        // Init the engine on the worker thread — wamrx::Engine is
        // `!Send`, so it cannot cross a thread boundary.
        //
        // Use a rendezvous channel for the init result so `spawn`
        // reports engine-init failure synchronously rather than
        // silently having the worker die.
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), wamrx::Error>>(0);
        thread::Builder::new()
            .name("wasmos-runtime-wamr".to_string())
            .spawn(move || {
                let engine = match Engine::new() {
                    Ok(e) => {
                        // Init succeeded — tell the spawner.
                        // Ignore send failure (spawner dropped the
                        // rx while we were initing).
                        let _ = init_tx.send(Ok(()));
                        e
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                worker_loop(engine, rx);
            })
            .map_err(|e| RuntimeError::msg(format!("wamr worker thread spawn: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self { inner: Arc::new(WorkerHandleInner { tx }) }),
            Ok(Err(e)) => Err(RuntimeError::msg(format!("wamr engine init: {e}"))),
            Err(_) => Err(RuntimeError::msg(
                "wamr worker thread died before reporting engine init",
            )),
        }
    }

    fn send(&self, cmd: Command) -> RuntimeResult<()> {
        self.inner
            .tx
            .send(cmd)
            .map_err(|_| RuntimeError::msg("wamr worker thread has exited"))
    }
}

impl Drop for WorkerHandleInner {
    fn drop(&mut self) {
        // Last-handle drop — tell the worker to exit cleanly. If
        // it has already exited, this send fails silently; that's
        // fine.
        let _ = self.tx.send(Command::Shutdown);
    }
}

/// The worker's event loop. Runs on the dedicated thread; owns
/// every `wamrx` handle for this runtime.
///
/// `modules` stores the compiled-and-validated module BYTES rather
/// than a live `wamrx::Module` — the latter is not `Clone`, and
/// `Linker::instantiate` takes it by value. Storing bytes and
/// re-loading on each instantiate matches wasmtime's
/// fresh-instance-per-instantiate semantics anyway; the compile
/// step's job is to *validate* the bytes (via a throwaway
/// `Module::new`) so a subsequent instantiate is guaranteed to
/// succeed at load-time.
fn worker_loop(engine: Engine, rx: mpsc::Receiver<Command>) {
    let mut modules: BTreeMap<Id, Vec<u8>> = BTreeMap::new();
    let mut instances: BTreeMap<Id, wamrx::Instance> = BTreeMap::new();
    // Worker-side id counter for both maps. The caller-side
    // `WorkerHandle::next_id` is used to name the returned
    // wasmos-side handle so it doesn't need a round-trip;
    // internally the worker doesn't rely on that value.
    let mut next_module_id: Id = 1;
    let mut next_instance_id: Id = 1;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::Compile { bytes, resp } => {
                // Load once to validate. Then discard the live
                // Module — instantiation will re-load from
                // `bytes`.
                let out = match Module::new(&engine, &bytes) {
                    Ok(_module) => {
                        let id = next_module_id;
                        next_module_id += 1;
                        modules.insert(id, bytes);
                        Ok(id)
                    }
                    Err(e) => Err(e),
                };
                let _ = resp.send(out);
            }
            Command::Instantiate { module_id, core_imports, handle, resp } => {
                let out = match modules.get(&module_id) {
                    Some(bytes) => instantiate_with_imports(
                        &engine,
                        bytes,
                        core_imports,
                        handle,
                    ),
                    None => Err(wamrx::Error::ModuleLoad(format!(
                        "no such module id: {module_id}"
                    ))),
                };
                let inst_id = out.map(|inst| {
                    let id = next_instance_id;
                    next_instance_id += 1;
                    instances.insert(id, inst);
                    id
                });
                let _ = resp.send(inst_id);
            }
            Command::Call { instance_id, name, args, resp } => {
                let out = match instances.get(&instance_id) {
                    Some(inst) => call_impl(inst, &name, args),
                    None => Err(wamrx::Error::FuncNotFound(format!(
                        "no such instance id: {instance_id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Command::DropModule(id) => {
                modules.remove(&id);
            }
            Command::DropInstance(id) => {
                instances.remove(&id);
            }
            Command::Shutdown => return,
        }
    }
}

/// Session-3: build a `wamrx::Linker` populated with every
/// caller-registered import that matches an import the module
/// declares, then instantiate.
///
/// Signature discovery: `wamrx::Linker::define_func` requires a
/// `FuncType` per import; wasmos's `CoreImportFn` registrations
/// don't carry signatures (they marshal a `Vec<CoreValue>` at
/// call time). The module itself is the source of truth — we
/// parse its imports+types sections via `wasmparser` and match
/// each `(module, name)` registration to the declared type.
/// Unmatched registrations are silently unused (matches
/// `HostImports`/wasmtime-adapter semantics).
///
/// Async-to-sync bridge: WAMR invokes the trampoline
/// synchronously on this worker thread; `CoreImportFn::call` is
/// async. Each trampoline captures a `tokio::runtime::Handle`
/// (from the caller's task, passed in on the Command) and drives
/// the handler via `handle.block_on(fut)`. This works from an
/// external thread on a multi-threaded runtime; on a
/// current-thread runtime it deadlocks (the ADAPTER_GUIDE
/// warning). Session 3 documents but does not attempt to
/// escape-hatch the current-thread case — that would need a
/// second reverse channel + a tokio task on the async side.
fn instantiate_with_imports(
    engine: &Engine,
    bytes: &[u8],
    core_imports: CoreImports,
    handle: tokio::runtime::Handle,
) -> Result<wamrx::Instance, wamrx::Error> {
    // WAMR resolves imported host functions at Module::new time
    // (see wamrx::linker module docs: "Imports are resolved at
    // module load time, not at instantiation"). Every
    // define_func must therefore precede Module::new for THIS
    // instantiation — the parser has to run before the module
    // loads.
    let mut linker = Linker::new(engine);

    if !core_imports.is_empty() {
        // Parse the module's imports section — needed to know
        // each import's FuncType. wamrx doesn't expose module
        // imports enumeration; wasmparser does.
        let signatures = parse_module_import_signatures(bytes)?;

        for ((mod_name, fn_name), handler) in core_imports.iter() {
            let key = (mod_name.clone(), fn_name.clone());
            let Some(ft) = signatures.get(&key) else {
                // Registered but the module doesn't import it —
                // same silent-unused semantics as the wasmtime
                // adapter's core-imports wiring.
                continue;
            };
            let ty = ft.clone();
            let handler = std::sync::Arc::clone(handler);
            let handle_cloned = handle.clone();
            linker.define_func(
                mod_name,
                fn_name,
                ty.clone(),
                move |params: &[Val], results: &mut [Val]| {
                    // Trampoline: marshal params → call async
                    // handler on the tokio runtime via
                    // `block_on` → marshal results back.
                    let args: Vec<CoreValue> =
                        params.iter().copied().map(wamr_to_core).collect();
                    let call_out = handle_cloned
                        .block_on(async { handler.call(args).await });
                    match call_out {
                        Ok(vals) => {
                            // Validate the handler's return
                            // arity + types match the module's
                            // declaration; a mismatch is a
                            // runtime bug on the caller's side
                            // we surface as a trap (WAMR treats
                            // Rust host-fn panics as traps).
                            let expected = ty.results().len();
                            if vals.len() != expected {
                                panic!(
                                    "core-import handler for {}::{} returned {} results, \
                                     module declared {}",
                                    mod_name_for_panic(&handler),
                                    "<name>",
                                    vals.len(),
                                    expected,
                                );
                            }
                            for (dst, src) in results.iter_mut().zip(vals) {
                                *dst = core_to_wamr(src);
                            }
                        }
                        Err(e) => {
                            // WAMR imports have no error return
                            // path — a panic in the Rust
                            // closure surfaces to the guest as
                            // a trap.
                            panic!(
                                "core-import handler returned error: {e}"
                            );
                        }
                    }
                },
            )?;
        }
    }

    // Load the module NOW — after every host import is
    // registered (see WAMR-load-time-resolution note above).
    let module = Module::new(engine, bytes)?;
    linker.instantiate(module)
}

/// Tiny helper so the panic-formatting compile-check doesn't
/// need the whole handler in scope; wasmos-side handlers don't
/// have a name accessor we can call.
fn mod_name_for_panic(_handler: &std::sync::Arc<dyn CoreImportFn>) -> &'static str {
    "<import>"
}

/// Parse the imports + types sections from a wasm module and
/// return a `(module, name) → FuncType` map for every function
/// import. Non-function imports (memories/tables/globals) are
/// skipped — the wamrx adapter doesn't wire them.
///
/// Uses `wasmparser` for the section walk; wamrx doesn't expose
/// module imports enumeration.
fn parse_module_import_signatures(
    bytes: &[u8],
) -> Result<HashMap<(String, String), FuncType>, wamrx::Error> {
    use wasmparser::{Parser, Payload};

    let mut types: Vec<FuncType> = Vec::new();
    let mut imports: HashMap<(String, String), FuncType> = HashMap::new();

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| {
            wamrx::Error::ModuleLoad(format!("wasmparser: {e}"))
        })?;
        match payload {
            Payload::TypeSection(reader) => {
                types = collect_func_types(reader)?;
            }
            Payload::ImportSection(reader) => {
                collect_func_imports(reader, &types, &mut imports)?;
            }
            _ => {}
        }
    }
    Ok(imports)
}

fn collect_func_types(
    reader: wasmparser::TypeSectionReader<'_>,
) -> Result<Vec<FuncType>, wamrx::Error> {
    let mut out = Vec::new();
    for rec in reader {
        let rec = rec.map_err(|e| {
            wamrx::Error::ModuleLoad(format!("type section: {e}"))
        })?;
        // Every type in this section is a `RecGroup` of one or
        // more sub-types; for the core-Wasm subset wamrx
        // supports, each rec-group contains exactly one function
        // sub-type. Explode into the flat vec used by
        // ImportDesc::Func's TypeIdx.
        for sub in rec.types() {
            let comp = &sub.composite_type;
            use wasmparser::CompositeInnerType;
            match &comp.inner {
                CompositeInnerType::Func(ft) => {
                    let params: Vec<ValType> = ft
                        .params()
                        .iter()
                        .copied()
                        .map(wasmparser_to_wamrx_valtype)
                        .collect::<Result<Vec<_>, _>>()?;
                    let results: Vec<ValType> = ft
                        .results()
                        .iter()
                        .copied()
                        .map(wasmparser_to_wamrx_valtype)
                        .collect::<Result<Vec<_>, _>>()?;
                    out.push(FuncType::new(params, results));
                }
                other => {
                    // Non-function composite types (Array/Struct
                    // from wasm-gc) are not wired here — but we
                    // still push a placeholder so TypeIdx
                    // indexing stays correct for later imports.
                    let _ = other;
                    out.push(FuncType::new([], []));
                }
            }
        }
    }
    Ok(out)
}

fn collect_func_imports(
    reader: wasmparser::ImportSectionReader<'_>,
    types: &[FuncType],
    out: &mut HashMap<(String, String), FuncType>,
) -> Result<(), wamrx::Error> {
    use wasmparser::{Imports, TypeRef};

    let resolve = |mod_name: &str, name: &str, tref: TypeRef,
                   out: &mut HashMap<(String, String), FuncType>|
     -> Result<(), wamrx::Error> {
        // Only function imports (TypeRef::Func / TypeRef::FuncExact).
        // The other variants are memories / tables / globals /
        // tags — this adapter doesn't wire non-function imports
        // in Session 3.
        let idx = match tref {
            TypeRef::Func(i) | TypeRef::FuncExact(i) => i as usize,
            _ => return Ok(()),
        };
        let ft = types.get(idx).cloned().ok_or_else(|| {
            wamrx::Error::ModuleLoad(format!(
                "import {mod_name}::{name} references type index {idx}, only {} declared",
                types.len(),
            ))
        })?;
        out.insert((mod_name.to_string(), name.to_string()), ft);
        Ok(())
    };

    for group in reader {
        let group = group.map_err(|e| {
            wamrx::Error::ModuleLoad(format!("import section: {e}"))
        })?;
        match group {
            Imports::Single(_, imp) => {
                resolve(imp.module, imp.name, imp.ty, out)?;
            }
            Imports::Compact1 { module, items } => {
                for item in items {
                    let item = item.map_err(|e| {
                        wamrx::Error::ModuleLoad(format!("compact1 import: {e}"))
                    })?;
                    resolve(module, item.name, item.ty, out)?;
                }
            }
            Imports::Compact2 { module, ty, names } => {
                for name in names {
                    let name = name.map_err(|e| {
                        wamrx::Error::ModuleLoad(format!("compact2 import: {e}"))
                    })?;
                    resolve(module, name, ty, out)?;
                }
            }
        }
    }
    Ok(())
}

fn wasmparser_to_wamrx_valtype(
    v: wasmparser::ValType,
) -> Result<ValType, wamrx::Error> {
    use wasmparser::ValType as W;
    match v {
        W::I32 => Ok(ValType::I32),
        W::I64 => Ok(ValType::I64),
        W::F32 => Ok(ValType::F32),
        W::F64 => Ok(ValType::F64),
        other => Err(wamrx::Error::ModuleLoad(format!(
            "wamr adapter only supports the four numeric core-Wasm types; \
             module declares {other:?}"
        ))),
    }
}

/// Execute a call on a live [`wamrx::Instance`], translating
/// `CoreValue` ↔ `wamrx::Val` on the way in and out.
fn call_impl(
    inst: &wamrx::Instance,
    name: &str,
    args: Vec<CoreValue>,
) -> Result<Vec<CoreValue>, wamrx::Error> {
    let func = inst.get_func(name)?;
    let ty = func.ty();
    if ty.params().len() != args.len() {
        return Err(wamrx::Error::SignatureMismatch {
            expected: ty.params().len(),
            provided: args.len(),
        });
    }
    let wamr_args: Vec<Val> = args.into_iter().map(core_to_wamr).collect();
    let mut results: Vec<Val> = ty.results().iter().map(|t| t.default_value()).collect();
    func.call(&wamr_args, &mut results)?;
    Ok(results.into_iter().map(wamr_to_core).collect())
}

fn core_to_wamr(v: CoreValue) -> Val {
    match v {
        CoreValue::I32(x) => Val::I32(x),
        CoreValue::I64(x) => Val::I64(x),
        CoreValue::F32(x) => Val::F32(x),
        CoreValue::F64(x) => Val::F64(x),
    }
}

fn wamr_to_core(v: Val) -> CoreValue {
    match v {
        Val::I32(x) => CoreValue::I32(x),
        Val::I64(x) => CoreValue::I64(x),
        Val::F32(x) => CoreValue::F32(x),
        Val::F64(x) => CoreValue::F64(x),
    }
}

// ---------------------------------------------------------------------------
// wasmos-facing handles + async entry points
// ---------------------------------------------------------------------------

/// Public entry point invoked from [`super::WamrRuntime::compile_module`]
/// when the `wamr-sdk` feature is on.
pub(crate) async fn wamr_compile_module(
    worker: &WorkerHandle,
    source: ComponentSource,
) -> RuntimeResult<wasmos_runtime_api::CompiledModule> {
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
            let bytes = tokio_read_bytes(&path).await?;
            (bytes, name)
        }
        ComponentSource::Precompiled { .. } => {
            return Err(RuntimeError::msg(
                "wamr adapter does not support Precompiled sources \
                 (WAMR AOT artefacts have their own format; not yet wired)",
            ));
        }
    };
    let (tx, rx) = oneshot::channel();
    worker.send(Command::Compile { bytes, resp: tx })?;
    let out_id = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr worker dropped the compile-response channel"))?
        .map_err(map_wamrx_err)?;
    // Worker's id is the source of truth for both maps.
    let handle: Arc<dyn CompiledModuleImpl> =
        Arc::new(WamrCompiledModule { id: out_id, name, worker: worker.clone() });
    Ok(wasmos_runtime_api::CompiledModule::from_impl(handle))
}

/// Public entry point invoked from
/// [`super::WamrRuntime::instantiate_module`] when the `wamr-sdk`
/// feature is on.
///
/// `core_imports` are threaded to the worker so it can wire each
/// caller-registered import into a `wamrx::Linker` before
/// instantiating (Session 3). The `tokio::runtime::Handle` is
/// captured on the async caller's task (we're inside an async
/// fn — `Handle::current()` returns the enclosing runtime) and
/// used by the worker's import trampolines to drive async
/// `CoreImportFn::call` futures.
pub(crate) async fn wamr_instantiate_module(
    worker: &WorkerHandle,
    module: &wasmos_runtime_api::CompiledModule,
    core_imports: CoreImports,
) -> RuntimeResult<wasmos_runtime_api::ModuleInstance> {
    let wm = module
        .as_any()
        .downcast_ref::<WamrCompiledModule>()
        .ok_or_else(|| {
            RuntimeError::msg("wamr instantiate_module: CompiledModule did not come from wamr")
        })?;
    // The current async runtime — will drive host-import
    // trampolines via `block_on`. Multi-threaded runtime
    // required to avoid deadlock on host-import reentrancy;
    // see the ADAPTER_GUIDE "sync adapter behind async trait"
    // section.
    let handle = tokio::runtime::Handle::try_current().map_err(|_| {
        RuntimeError::msg(
            "wamr instantiate_module must be called from within a tokio runtime — \
             the worker uses Handle::block_on to drive async host-import handlers",
        )
    })?;
    let (tx, rx) = oneshot::channel();
    worker.send(Command::Instantiate {
        module_id: wm.id,
        core_imports,
        handle,
        resp: tx,
    })?;
    let inst_id = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr worker dropped the instantiate-response channel"))?
        .map_err(map_wamrx_err)?;
    let inner: Box<dyn ModuleInstanceImpl> = Box::new(WamrModuleInstance {
        id: inst_id,
        name: wm.name.clone(),
        worker: worker.clone(),
    });
    Ok(wasmos_runtime_api::ModuleInstance::from_impl(inner))
}

async fn tokio_read_bytes(path: &std::path::Path) -> RuntimeResult<Vec<u8>> {
    // We already pull tokio for oneshot; add fs on demand only
    // when a Path source arrives. Session 2 tests don't exercise
    // Path — this arm exists so the adapter matches the
    // Runtime trait's contract.
    match std::fs::read(path) {
        Ok(b) => Ok(b),
        Err(e) => Err(RuntimeError::msg(format!(
            "wamr compile_module: read {}: {e}",
            path.display()
        ))),
    }
}

/// Map a wamrx error into a wasmos [`RuntimeError`]. Preserves the
/// WAMR-side diagnostic string so consumers debugging a WAMR issue
/// still see it, but maps common errors to the canonical wasmos
/// taxonomy so the conformance suite's error-taxonomy checks pass.
fn map_wamrx_err(e: wamrx::Error) -> RuntimeError {
    use wasmos_runtime_api::error::MissingImportError;
    match e {
        // WAMR's export-not-found maps to the same taxonomy as
        // wasmtime's export lookup miss — both name-resolution
        // failures at the "wire-time cannot resolve a name" level
        // (see the docstring on `Instance::call_export` +
        // conformance check
        // `invocation.call_function_missing_name_yields_missing_import`).
        wamrx::Error::FuncNotFound(name) => {
            RuntimeError::MissingImport(MissingImportError::interface(name))
        }
        wamrx::Error::Trap(msg) => RuntimeError::msg(format!("wamr trap: {msg}")),
        wamrx::Error::SignatureMismatch { expected, provided } => RuntimeError::msg(format!(
            "wamr call signature mismatch: expected {expected}, provided {provided}"
        )),
        other => RuntimeError::msg(format!("wamr error: {other}")),
    }
}

/// wasmos-side opaque handle for a compiled WAMR module.
///
/// Send + Sync — carries only an id + name + a channel handle to
/// the worker. The real `wamrx::Module` lives on the worker
/// thread; this handle sends a `DropModule` on its own Drop so
/// state cleans up when the last handle goes.
struct WamrCompiledModule {
    id: Id,
    name: String,
    worker: WorkerHandle,
}

impl CompiledModuleImpl for WamrCompiledModule {
    fn name(&self) -> &str {
        &self.name
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Drop for WamrCompiledModule {
    fn drop(&mut self) {
        // Fire-and-forget. If the worker is gone, we're shutting
        // down anyway.
        let _ = self.worker.inner.tx.send(Command::DropModule(self.id));
    }
}

/// wasmos-side opaque handle for an instantiated WAMR module.
///
/// Same shape as [`WamrCompiledModule`] — Send-safe id carrier;
/// real state on the worker.
struct WamrModuleInstance {
    id: Id,
    name: String,
    worker: WorkerHandle,
}

#[async_trait]
impl ModuleInstanceImpl for WamrModuleInstance {
    fn name(&self) -> &str {
        &self.name
    }

    async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let (tx, rx) = oneshot::channel();
        self.worker.send(Command::Call {
            instance_id: self.id,
            name: name.to_string(),
            args: args.to_vec(),
            resp: tx,
        })?;
        rx.await
            .map_err(|_| RuntimeError::msg("wamr worker dropped the call-response channel"))?
            .map_err(map_wamrx_err)
    }
}

impl Drop for WamrModuleInstance {
    fn drop(&mut self) {
        let _ = self.worker.inner.tx.send(Command::DropInstance(self.id));
    }
}
