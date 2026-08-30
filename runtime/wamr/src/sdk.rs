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

use async_trait::async_trait;
use tokio::sync::oneshot;
use wamrx::{Engine, Linker, Module, Val};

use wasmos_runtime_api::component::{CompiledModuleImpl, ComponentSource};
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
            Command::Instantiate { module_id, resp } => {
                let out = match modules.get(&module_id) {
                    Some(bytes) => match Module::new(&engine, bytes) {
                        Ok(module) => {
                            // Session 2 scope: no host imports
                            // yet (that's Session 3). An empty
                            // Linker instantiates modules whose
                            // imports are all satisfied — i.e.
                            // import-free modules, matching the
                            // Phase 6.5 first-slice semantics on
                            // the wasmtime side.
                            let linker = Linker::new(&engine);
                            match linker.instantiate(module) {
                                Ok(inst) => {
                                    let id = next_instance_id;
                                    next_instance_id += 1;
                                    instances.insert(id, inst);
                                    Ok(id)
                                }
                                Err(e) => Err(e),
                            }
                        }
                        Err(e) => Err(e),
                    },
                    None => Err(wamrx::Error::ModuleLoad(format!(
                        "no such module id: {module_id}"
                    ))),
                };
                let _ = resp.send(out);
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
pub(crate) async fn wamr_instantiate_module(
    worker: &WorkerHandle,
    module: &wasmos_runtime_api::CompiledModule,
) -> RuntimeResult<wasmos_runtime_api::ModuleInstance> {
    let wm = module
        .as_any()
        .downcast_ref::<WamrCompiledModule>()
        .ok_or_else(|| {
            RuntimeError::msg("wamr instantiate_module: CompiledModule did not come from wamr")
        })?;
    let (tx, rx) = oneshot::channel();
    worker.send(Command::Instantiate { module_id: wm.id, resp: tx })?;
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
/// still see it.
fn map_wamrx_err(e: wamrx::Error) -> RuntimeError {
    match e {
        wamrx::Error::FuncNotFound(name) => RuntimeError::msg(format!(
            "wamr export not found: {name}"
        )),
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
