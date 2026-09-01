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

use std::any::Any;
use std::collections::HashMap;

use async_trait::async_trait;
use tokio::sync::oneshot;
use wamrx::{Engine, FuncType, Linker, Module, Val, ValType};

use wasmos_runtime_api::component::{CompiledModuleImpl, ComponentSource};
use wasmos_runtime_api::core_imports::{CoreImportCtxImpl, CoreImportFn, CoreImports};

// ─── CoreImportContext wiring (Phase 6.13 Session 4) ─────────────
//
// wamrx 0.3's `Linker::define_func` callback signature is
// `impl Fn(&[Val], &mut [Val])` — no caller / instance access.
// Reaching the calling instance's memory from inside the callback
// body needs a way to smuggle the `wamrx::Instance` in.
//
// Session 2's approach was to stub with `RuntimeError::msg`.
// Session 4 replaces the stub with a real impl using a
// thread-local `Cell<Option<NonNull<wamrx::Instance>>>` guarded
// by `CurrentInstanceGuard`. The runtime worker sets the TLS
// before `call_impl` (which invokes `Instance::call_function`)
// and clears it after — the guard's `Drop` ensures cleanup even
// on panic. Since WAMR is single-threaded per runtime (wamrx
// enforces via `!Send` types + the wasmos worker-thread
// architecture), the callback body runs on the same OS thread
// as the code that set the TLS, so the pointer deref is safe.
//
// Once the callback body has an `Instance` reference, wamrx's
// safe `Instance::get_memory(name) -> Memory<'_>` API gives us
// slice access without any FFI. Bounds checks happen inside the
// wasmos-side ctx impl.

use std::cell::Cell;
use std::ptr::NonNull;

thread_local! {
    static CURRENT_INSTANCE: Cell<Option<NonNull<wamrx::Instance>>> = const { Cell::new(None) };
}

/// RAII guard that stashes a raw pointer to the currently-
/// executing `wamrx::Instance` in TLS and clears it on drop.
///
/// # Safety contract
///
/// The pointer must remain valid for the guard's lifetime — the
/// caller passes `&Instance` (not a raw ptr) so the borrow
/// checker enforces that the Instance outlives the guard. Since
/// the guard drops before the borrow ends (guaranteed by RAII),
/// TLS never holds a dangling pointer.
///
/// TLS access is single-threaded by construction: the wasmos
/// WAMR worker thread is the only one that sets AND reads. The
/// callback body runs on the same thread (invoked synchronously
/// from `Instance::call_function`).
struct CurrentInstanceGuard {
    // Marker so we can't accidentally construct without going
    // through `set`.
    _priv: (),
}

impl CurrentInstanceGuard {
    fn set(inst: &wamrx::Instance) -> Self {
        let ptr = NonNull::from(inst);
        CURRENT_INSTANCE.with(|c| c.set(Some(ptr)));
        Self { _priv: () }
    }
}

impl Drop for CurrentInstanceGuard {
    fn drop(&mut self) {
        CURRENT_INSTANCE.with(|c| c.set(None));
    }
}

/// Session 4 — real `CoreImportCtxImpl` for the WAMR SDK backend.
/// Reaches the currently-executing `wamrx::Instance` via
/// `CURRENT_INSTANCE` TLS, then uses wamrx's safe
/// `Instance::get_memory(name)` API to reach the guest's
/// exported memory. No unsafe FFI required.
#[derive(Default)]
struct WamrCoreImportCtx;

impl WamrCoreImportCtx {
    /// Fetch the current instance from TLS, error if not set.
    ///
    /// # Safety
    ///
    /// Deref is safe because the [`CurrentInstanceGuard`] on the
    /// worker thread ensures the pointer is either valid or
    /// `None`. See the guard's docstring. Workspace-level
    /// `unsafe_code = deny` is opted-out here for this single
    /// deref — the safety invariant is enforced by the
    /// [`CurrentInstanceGuard`] RAII shape.
    #[allow(unsafe_code)]
    fn instance(&self) -> RuntimeResult<&wamrx::Instance> {
        let ptr = CURRENT_INSTANCE
            .with(|c| c.get())
            .ok_or_else(|| RuntimeError::msg(
                "WAMR CoreImportContext: no current instance in TLS — \
                 CoreImportFn called outside of a WAMR runtime worker context",
            ))?;
        // SAFETY: See fn docstring + CurrentInstanceGuard.
        Ok(unsafe { ptr.as_ref() })
    }

    /// Look up the guest-exported memory by name.
    fn memory<'a>(&self, inst: &'a wamrx::Instance, name: &str) -> RuntimeResult<wamrx::Memory<'a>> {
        inst.get_memory(name).map_err(|e| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: guest does not export a memory named {name:?}: {e}"
            ))
        })
    }
}

impl CoreImportCtxImpl for WamrCoreImportCtx {
    fn guest_memory_read(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        let inst = self.instance()?;
        let mem = self.memory(inst, name)?;
        let src = mem.data();
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(dest.len()).ok_or_else(|| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} + len {} overflows",
                dest.len(),
            ))
        })?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "WAMR CoreImportContext: read of {} bytes at offset {offset} exceeds \
                 guest memory {name:?} size {}",
                dest.len(),
                src.len(),
            )));
        }
        dest.copy_from_slice(&src[start..end]);
        Ok(())
    }

    fn guest_memory_write(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
        let inst = self.instance()?;
        let mut mem = self.memory(inst, name)?;
        let dest = mem.data_mut();
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(src.len()).ok_or_else(|| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} + len {} overflows",
                src.len(),
            ))
        })?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "WAMR CoreImportContext: write of {} bytes at offset {offset} exceeds \
                 guest memory {name:?} size {}",
                src.len(),
                dest.len(),
            )));
        }
        dest[start..end].copy_from_slice(src);
        Ok(())
    }

    fn guest_memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        let inst = self.instance()?;
        let mem = self.memory(inst, name)?;
        Ok(mem.data().len() as u64)
    }

    fn guest_memory_grow(
        &mut self,
        _name: &str,
        _delta_pages: u64,
    ) -> RuntimeResult<u64> {
        // wamrx 0.3's public `Memory` type doesn't expose a
        // `grow()` method. WAMR itself supports memory.grow at
        // the guest level; there's no host-side grow API on the
        // safe surface. Session 4 leaves this unwired; a real
        // implementation would need wamrx-sys FFI or a wamrx
        // upstream extension. Non-blocking for the common
        // guest-exports-memory-and-host-reaches-in pattern
        // (tvm-wasm's raw_linker doesn't grow guest memory).
        Err(RuntimeError::msg(
            "WAMR CoreImportContext: guest_memory_grow is not exposed by wamrx 0.3's \
             safe Memory API. If your workload needs host-driven guest memory growth, \
             file an upstream request against wamrx or use SharedMemoryImports.",
        ))
    }

    fn with_guest_memory(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        let inst = self.instance()?;
        let mem = self.memory(inst, name)?;
        let src = mem.data();
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end_len = usize::try_from(len).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: len {len} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(end_len).ok_or_else(|| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} + len {len} overflows"
            ))
        })?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "WAMR CoreImportContext: with_guest_memory range {offset}..{end} exceeds \
                 guest memory {name:?} size {}",
                src.len(),
            )));
        }
        f(&src[start..end])
    }

    fn with_guest_memory_mut(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        let inst = self.instance()?;
        let mut mem = self.memory(inst, name)?;
        let dest = mem.data_mut();
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end_len = usize::try_from(len).map_err(|_| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: len {len} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(end_len).ok_or_else(|| {
            RuntimeError::msg(format!(
                "WAMR CoreImportContext: offset {offset} + len {len} overflows"
            ))
        })?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "WAMR CoreImportContext: with_guest_memory_mut range {offset}..{end} exceeds \
                 guest memory {name:?} size {}",
                dest.len(),
            )));
        }
        f(&mut dest[start..end])
    }

    // ADR-0029 Phase 6.9.d Session 4 added
    // `CoreImportCtxImpl::consumer_state()` for adapters that bridge
    // a wasmtime-style `Store<T>` — the v48 + edge adapters populate
    // the slot with `caller.data_mut()` per call so consumer
    // handlers can pull `&mut T` via
    // `ctx.consumer_state::<T>()` (the tvm-wasm per-actor
    // raw_linker_wasmos pattern relies on this).
    //
    // WAMR has no wasmtime Store<T> equivalent — Instance state
    // lives on the wasmos worker thread behind a TLS guard, and the
    // `wamrx::Linker::define_func` callback signature is `impl
    // Fn(&[Val], &mut [Val])` with no caller/data access. The
    // wasmos-side abstraction has no place to inject per-actor
    // consumer state here, so we inherit the default `None` from
    // the trait definition — but do so INTENTIONALLY, not by
    // omission. This override exists solely as an anchor for the
    // documentation.
    //
    // Consumer impact: WAMR-backed hosts can't use the wasmos
    // per-actor raw-tvm entry (`add_raw_imports_per_actor_projected`).
    // The shared (`SharedTvmHost`) path works identically to the
    // wasmtime adapters — it doesn't need consumer_state.
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        None
    }
}
use wasmos_runtime_api::runtime::ModuleInstanceImpl;
use wasmos_runtime_api::shared_memory::{
    SharedMemory, SharedMemoryDescriptor, SharedMemoryImpl,
};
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
    /// Session 4: allocate a shared memory of the given descriptor.
    /// WAMR has no host-side `create_memory` API — the adapter
    /// instantiates a tiny bootstrap module
    /// `(module (memory (export "mem") <min> <max> shared))`
    /// so WAMR allocates the memory during instantiate; the worker
    /// keeps that instance alive as long as the wasmos-side
    /// `SharedMemory` handle lives, and reads/writes reach the raw
    /// bytes via wamrx-sys FFI on the container's default memory.
    CreateSharedMemory {
        descriptor: SharedMemoryDescriptor,
        /// Response carries both the container id AND the initial
        /// (min-pages-worth-of) byte size, so the wasmos-side
        /// handle can answer `size_pages` / `data_size_bytes`
        /// without a thread hop.
        resp: oneshot::Sender<Result<(Id, u64, usize), wamrx::Error>>,
    },
    /// Session 4: copy `len` bytes from `offset` inside the shared-
    /// memory container's default memory into a fresh Vec. Uses
    /// `sync_channel(0)` for the response because the wasmos
    /// `SharedMemoryImpl::read` is sync (no await point).
    ReadSharedMemory {
        id: Id,
        offset: usize,
        len: usize,
        resp: std::sync::mpsc::SyncSender<Result<Vec<u8>, RuntimeError>>,
    },
    /// Session 4: copy `bytes` into the shared-memory container's
    /// default memory at `offset`. Same sync-channel rationale as
    /// ReadSharedMemory.
    WriteSharedMemory {
        id: Id,
        offset: usize,
        bytes: Vec<u8>,
        resp: std::sync::mpsc::SyncSender<Result<(), RuntimeError>>,
    },
    /// Session 4: drop the container instance backing a shared
    /// memory. Fire-and-forget — sent by `WamrSharedMemory::drop`.
    DropSharedMemory(Id),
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
    // Session 4: shared-memory container instances live in their own
    // map (distinct id space from `instances` — semantically these
    // aren't user-callable modules, they're host-side allocations
    // dressed up as instances because that's the only way WAMR
    // allocates memory).
    let mut shared_memories: BTreeMap<Id, wamrx::Instance> = BTreeMap::new();
    // Worker-side id counter for both maps. The caller-side
    // `WorkerHandle::next_id` is used to name the returned
    // wasmos-side handle so it doesn't need a round-trip;
    // internally the worker doesn't rely on that value.
    let mut next_module_id: Id = 1;
    let mut next_instance_id: Id = 1;
    let mut next_shared_memory_id: Id = 1;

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
                    Some(inst) => {
                        // Phase 6.13 Session 4 — stash the
                        // current instance pointer in TLS so any
                        // CoreImportFn callback fired during
                        // call_impl can reach it via
                        // WamrCoreImportCtx. Guard clears TLS on
                        // drop (RAII — safe on panic too).
                        let _tls_guard = CurrentInstanceGuard::set(inst);
                        call_impl(inst, &name, args)
                    }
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
            Command::CreateSharedMemory { descriptor, resp } => {
                let out = create_shared_memory_container(&engine, &descriptor).map(
                    |inst| {
                        // Read the initial byte size (min pages *
                        // WASM_PAGE_SIZE) via wamrx's safe Memory
                        // API so the wasmos-side handle can
                        // answer `data_size_bytes` cheaply.
                        let byte_size = shared_memory_byte_size(&inst);
                        let id = next_shared_memory_id;
                        next_shared_memory_id += 1;
                        shared_memories.insert(id, inst);
                        (id, descriptor.min_pages as u64, byte_size)
                    },
                );
                let _ = resp.send(out);
            }
            Command::ReadSharedMemory { id, offset, len, resp } => {
                let out = match shared_memories.get(&id) {
                    Some(inst) => shared_memory_read(inst, offset, len),
                    None => Err(RuntimeError::msg(format!(
                        "wamr shared memory read: no such shared-memory id: {id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Command::WriteSharedMemory { id, offset, bytes, resp } => {
                let out = match shared_memories.get(&id) {
                    Some(inst) => shared_memory_write(inst, offset, &bytes),
                    None => Err(RuntimeError::msg(format!(
                        "wamr shared memory write: no such shared-memory id: {id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Command::DropSharedMemory(id) => {
                shared_memories.remove(&id);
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
                    // Phase 6.13 Session 4 — real CoreImportContext.
                    // WamrCoreImportCtx reaches the current
                    // instance via CURRENT_INSTANCE TLS (set by
                    // the Command::Call handler via
                    // CurrentInstanceGuard) and uses wamrx's safe
                    // Instance::get_memory API for guest-exported
                    // memory access. No unsafe FFI needed — see
                    // WamrCoreImportCtx docs.
                    let call_out = handle_cloned.block_on(async {
                        let mut ctx_impl = WamrCoreImportCtx::default();
                        let mut ctx =
                            ::wasmos_runtime_api::CoreImportContext::new(
                                &mut ctx_impl,
                            );
                        handler.call(&mut ctx, args).await
                    });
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

        // Phase 6.13 Session 3 — monomorphized-dispatch
        // registrations. Same wiring pattern; only the inner
        // dispatch call differs (StaticCoreImport::call fn-ptr
        // instead of trait-object).
        for ((mod_name, fn_name), static_import) in core_imports.iter_static() {
            let key = (mod_name.clone(), fn_name.clone());
            let Some(ft) = signatures.get(&key) else {
                continue;
            };
            let ty = ft.clone();
            let static_import = static_import.clone();
            let handle_cloned = handle.clone();
            linker.define_func(
                mod_name,
                fn_name,
                ty.clone(),
                move |params: &[Val], results: &mut [Val]| {
                    let args: Vec<CoreValue> =
                        params.iter().copied().map(wamr_to_core).collect();
                    let call_out = handle_cloned.block_on(async {
                        let mut ctx_impl = WamrCoreImportCtx::default();
                        let mut ctx =
                            ::wasmos_runtime_api::CoreImportContext::new(
                                &mut ctx_impl,
                            );
                        static_import.call(&mut ctx, args).await
                    });
                    match call_out {
                        Ok(vals) => {
                            let expected = ty.results().len();
                            if vals.len() != expected {
                                panic!(
                                    "static core-import handler returned {} results, \
                                     module declared {}",
                                    vals.len(),
                                    expected,
                                );
                            }
                            for (dst, src) in results.iter_mut().zip(vals) {
                                *dst = core_to_wamr(src);
                            }
                        }
                        Err(e) => {
                            panic!(
                                "static core-import handler returned error: {e}"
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

// ---------------------------------------------------------------------------
// Session 4 — shared memory via wamrx bootstrap module
// ---------------------------------------------------------------------------
//
// WAMR has no host-side `wasm_runtime_create_memory` API. The
// recon assumed reaching this required dropping to wamrx-sys FFI
// (path b from the Session-4 blocker discussion). Execution
// found that wamrx already exposes what we need for the
// read/write half — `Instance::get_memory(name)` returns a
// `wamrx::Memory<'_>` with safe `data()` / `data_mut()`
// slice accessors. So Session 4 needs zero unsafe code; the
// only gap is the allocate half, which we bridge with:
//
//   1. A tiny bootstrap module the adapter builds itself:
//        (module (memory (export "mem") <min> <max> shared))
//      During instantiate WAMR allocates the shared memory
//      backing the declared export. This is the only workable
//      pattern through WAMR's C API given its guest-declares
//      semantics.
//
//   2. `Instance::get_memory("mem")` on the container — wamrx's
//      safe Memory handle — every subsequent `SharedMemoryImpl::
//      read` / `write` obtains a fresh handle, checks bounds
//      against the reported byte length, and copies bytes.
//
// This does NOT support `SharedMemoryImports` (Phase 6.5.b's
// pattern of passing a host-allocated shared memory to a guest at
// instantiate time). WAMR's C API has no `register_memory`
// equivalent to `wasm_runtime_register_natives_raw`; a guest that
// wants to share memory with the host must DECLARE its own
// (memory ... shared) export, and the host inspects afterwards.
// The adapter's `Runtime::instantiate_module` therefore ignores
// any registered `SharedMemoryImports` on the context — a real
// limitation this adapter documents in `WamrRuntime::instantiate_module`.

/// Bootstrap module bytes: `(module (memory (export "mem")
/// <min> <max> shared))`. Constructed via `wat::parse_str` — wat
/// is small and already a workspace dep transitively via
/// wasmtime.
fn shared_memory_bootstrap_bytes(
    descriptor: &SharedMemoryDescriptor,
) -> Result<Vec<u8>, wamrx::Error> {
    let src = format!(
        "(module (memory (export \"mem\") {min} {max} shared))",
        min = descriptor.min_pages,
        max = descriptor.max_pages,
    );
    wat::parse_str(&src).map_err(|e| {
        wamrx::Error::ModuleLoad(format!(
            "wamr shared-memory bootstrap module (min={}, max={}) failed to compile from WAT: {e}",
            descriptor.min_pages, descriptor.max_pages,
        ))
    })
}

/// Compile + instantiate the bootstrap module so WAMR allocates
/// the shared memory. Returns the container instance whose default
/// memory IS the shared-memory allocation.
fn create_shared_memory_container(
    engine: &Engine,
    descriptor: &SharedMemoryDescriptor,
) -> Result<wamrx::Instance, wamrx::Error> {
    if descriptor.max_pages < descriptor.min_pages {
        return Err(wamrx::Error::ModuleLoad(format!(
            "wamr shared memory: max_pages ({}) < min_pages ({})",
            descriptor.max_pages, descriptor.min_pages,
        )));
    }
    let bytes = shared_memory_bootstrap_bytes(descriptor)?;
    let linker = Linker::new(engine);
    let module = Module::new(engine, &bytes)?;
    linker.instantiate(module)
}

/// Read the container's shared-memory byte size via wamrx's safe
/// `Memory` API. Cached on the wasmos-side handle at creation time
/// — this value only grows when a guest calls `memory.grow`, and
/// Session 4's containers have no guest code so it never grows.
fn shared_memory_byte_size(inst: &wamrx::Instance) -> usize {
    match inst.get_memory("mem") {
        Ok(mem) => mem.data().len(),
        // Genuinely unreachable in practice: we just instantiated
        // a container whose export we control. If WAMR returns an
        // error here, something has gone very wrong upstream —
        // the size query yields 0 so the caller's bounds checks
        // reject all read/writes.
        Err(_) => 0,
    }
}

/// Copy `len` bytes at `offset` out of the container's shared
/// memory. Bounds-checked against the memory's current size;
/// out-of-range returns `RuntimeError::msg` per the
/// `SharedMemoryImpl::read` contract.
fn shared_memory_read(
    inst: &wamrx::Instance,
    offset: usize,
    len: usize,
) -> Result<Vec<u8>, RuntimeError> {
    let mem = inst.get_memory("mem").map_err(|e| {
        RuntimeError::msg(format!(
            "wamr shared memory read: container has no \"mem\" export: {e}"
        ))
    })?;
    let bytes = mem.data();
    let end = offset.checked_add(len).ok_or_else(|| {
        RuntimeError::msg(format!(
            "wamr shared memory read: offset+len overflows: offset={offset} len={len}"
        ))
    })?;
    if end > bytes.len() {
        return Err(RuntimeError::msg(format!(
            "wamr shared memory read out of bounds: offset={offset} len={len} size={}",
            bytes.len()
        )));
    }
    // Byte-level torn-read semantics per the
    // `SharedMemory::read` docstring — no atomicity beyond
    // individual byte copies; consumers layer a higher-level
    // protocol if they need consistency.
    Ok(bytes[offset..end].to_vec())
}

/// Copy `bytes` into the container's shared memory at `offset`.
/// Same bounds-check + concurrency semantics as
/// `shared_memory_read`.
fn shared_memory_write(
    inst: &wamrx::Instance,
    offset: usize,
    bytes: &[u8],
) -> Result<(), RuntimeError> {
    // `data_mut` needs `&mut Memory`, which needs a fresh `get_memory`
    // (Memory is a per-call handle). wamrx's Memory<'_> borrows the
    // instance mutably only for data_mut — we can't just re-borrow
    // `inst` mutably from an `&wamrx::Instance` param. wamrx exposes
    // `get_memory` as `&self`, so obtaining a fresh handle, then
    // calling `data_mut` on it needs the handle itself to be `mut`.
    let mut mem = inst.get_memory("mem").map_err(|e| {
        RuntimeError::msg(format!(
            "wamr shared memory write: container has no \"mem\" export: {e}"
        ))
    })?;
    let end = offset.checked_add(bytes.len()).ok_or_else(|| {
        RuntimeError::msg(format!(
            "wamr shared memory write: offset+len overflows: offset={offset} len={}",
            bytes.len()
        ))
    })?;
    let backing = mem.data_mut();
    if end > backing.len() {
        return Err(RuntimeError::msg(format!(
            "wamr shared memory write out of bounds: offset={offset} len={} size={}",
            bytes.len(),
            backing.len()
        )));
    }
    backing[offset..end].copy_from_slice(bytes);
    Ok(())
}

/// Session-4 wasmos-side handle for a WAMR shared memory.
///
/// Send + Sync — carries an id + cached size fields + a
/// `WorkerHandle` for read/write routing. The real
/// `wamrx::Instance` container lives on the worker thread; this
/// handle sends `DropSharedMemory` on its own Drop so the
/// container is released when the last wasmos handle goes.
///
/// Reads/writes are synchronous by trait contract; they hop the
/// worker via `std::sync::mpsc::sync_channel(0)` so
/// `SharedMemoryImpl::read` / `write` remain sync-callable from
/// callers that aren't on a tokio runtime.
struct WamrSharedMemory {
    id: Id,
    size_pages: u64,
    size_bytes: usize,
    worker: WorkerHandle,
}

impl SharedMemoryImpl for WamrSharedMemory {
    fn size_pages(&self) -> u64 {
        // Cached — the bootstrap container has no guest code so
        // `memory.grow` cannot fire. If a future refactor makes
        // this dynamic, replace with a sync-channel query hop.
        self.size_pages
    }

    fn data_size_bytes(&self) -> usize {
        self.size_bytes
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn read(&self, offset: usize, len: usize) -> RuntimeResult<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Vec<u8>, RuntimeError>>(1);
        self.worker
            .send(Command::ReadSharedMemory { id: self.id, offset, len, resp: tx })?;
        match rx.recv() {
            Ok(res) => res,
            Err(_) => Err(RuntimeError::msg(
                "wamr shared memory read: worker dropped the response channel",
            )),
        }
    }

    fn write(&self, offset: usize, bytes: &[u8]) -> RuntimeResult<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), RuntimeError>>(1);
        self.worker.send(Command::WriteSharedMemory {
            id: self.id,
            offset,
            bytes: bytes.to_vec(),
            resp: tx,
        })?;
        match rx.recv() {
            Ok(res) => res,
            Err(_) => Err(RuntimeError::msg(
                "wamr shared memory write: worker dropped the response channel",
            )),
        }
    }
}

impl Drop for WamrSharedMemory {
    fn drop(&mut self) {
        let _ = self
            .worker
            .inner
            .tx
            .send(Command::DropSharedMemory(self.id));
    }
}

/// Public entry point invoked from
/// [`super::WamrRuntime::create_shared_memory`] when the
/// `wamr-sdk` feature is on.
pub(crate) async fn wamr_create_shared_memory(
    worker: &WorkerHandle,
    descriptor: SharedMemoryDescriptor,
) -> RuntimeResult<SharedMemory> {
    let (tx, rx) = oneshot::channel();
    worker.send(Command::CreateSharedMemory { descriptor, resp: tx })?;
    let (id, pages, bytes) = rx
        .await
        .map_err(|_| {
            RuntimeError::msg("wamr worker dropped the create-shared-memory response channel")
        })?
        .map_err(map_wamrx_err)?;
    let inner: std::sync::Arc<dyn SharedMemoryImpl> = std::sync::Arc::new(WamrSharedMemory {
        id,
        size_pages: pages,
        size_bytes: bytes,
        worker: worker.clone(),
    });
    Ok(SharedMemory::from_impl(inner))
}
