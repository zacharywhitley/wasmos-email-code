//! [`MockEngine`] — the deterministic in-Rust engine that implements
//! [`wasmcm_host_api::HostEngine`].
//!
//! `MockEngine` is thread-safe by construction: every mutable field is
//! behind a [`Mutex`] so the trait's `&self` methods can proceed
//! without exterior locking. Individual [`crate::storage::MemoryStore`]
//! / [`crate::storage::TableStore`] / [`crate::storage::GlobalStore`]
//! instances live inside `Arc<Mutex<_>>` so that a body can lock a
//! memory without also holding the engine-wide state lock.
//!
//! # Registration API
//!
//! Tests call:
//!
//! - [`MockEngine::register_module`] before invoking `compile` on the
//!   same byte slice — the mock keys its module registry off the
//!   exact byte contents.
//! - [`MockEngine::register_dispatcher`] to install the closure that
//!   satisfies function imports; the same closure receives every
//!   `callback_id` supplied via `ExternBinding::Func`.
//! - Alternatively, [`MockEngine::register_callback`] to bind a
//!   single closure to a specific callback id (per-id dispatch).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmcm_host_api::capabilities::EngineCapabilities;
use wasmcm_host_api::engine::{HostEngine, HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::error::{Error, TrapCode};
use wasmcm_host_api::extern_import::{ExternBinding, ExternImport};
use wasmcm_host_api::handle::{
    FuncHandle, FuncKind, GlobalHandle, GlobalKind, HandleTable, InstanceHandle, InstanceKind,
    MemoryHandle, MemoryKind, ModuleHandle, ModuleKind, TableHandle, TableKind,
};
use wasmcm_host_api::value::{
    ExternalType, FuncType, GlobalType, ImportKey, MemoryType, TableType, Value,
};

use crate::instance::{
    FuncEntry, InstanceState, ResolvedImport, SharedGlobal, SharedMemory, SharedTable,
};
use crate::module::{ExportSpec, ModuleDescriptor};
use crate::storage::{GlobalStore, MemoryStore, TableStore};

/// Callback closure signature used by [`MockEngine::register_dispatcher`].
///
/// Receives the callback id declared at bind time, the argument list,
/// and returns either the results or a canonical trap.
pub type DispatcherFn =
    Arc<dyn Fn(u64, &[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static>;

/// Per-callback closure signature used by [`MockEngine::register_callback`].
pub type CallbackFn = Arc<dyn Fn(&[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static>;

/// Context handed to a mock function body when it runs.
///
/// Gives the body access to the owning [`MockEngine`] and the
/// [`InstanceHandle`] it belongs to. Bodies use it to call other
/// exports, resolve imports, and touch the instance's memories.
pub struct MockCallCtx<'a> {
    /// The engine that dispatched this call.
    pub engine: &'a MockEngine,
    /// The instance whose export is currently running.
    pub instance: InstanceHandle,
}

impl MockCallCtx<'_> {
    /// Resolve an export by name to its function handle.
    ///
    /// # Errors
    ///
    /// Adapter-defined; propagates from `instance_export_func`.
    pub fn export_func(&self, name: &str) -> Result<Option<FuncHandle>, Error> {
        self.engine.instance_export_func(self.instance, name)
    }

    /// Resolve an import by `(module, name)` to its func handle.
    /// Convenience for bodies that need to call an imported function.
    ///
    /// # Panics
    ///
    /// Panics if the engine's state mutex is poisoned.
    #[must_use]
    pub fn import_func(&self, module: &str, name: &str) -> Option<FuncHandle> {
        let state = self.engine.state.lock().unwrap();
        let inst = state.instances.get(self.instance).ok()?;
        let key = ImportKey {
            module: module.into(),
            name: name.into(),
        };
        match inst.imports.get(&key)? {
            ResolvedImport::Func { handle, .. } => Some(*handle),
            _ => None,
        }
    }

    /// Resolve an exported memory by name.
    ///
    /// # Errors
    ///
    /// Adapter-defined; propagates from `instance_export_memory`.
    pub fn export_memory(&self, name: &str) -> Result<Option<MemoryHandle>, Error> {
        self.engine.instance_export_memory(self.instance, name)
    }
}

/// Internal state, guarded behind [`MockEngine`]'s single [`Mutex`].
struct State {
    /// Compiled modules, keyed by the exact bytes passed to `compile`.
    modules: HandleTable<Arc<ModuleDescriptor>, ModuleKind>,
    /// Live instances.
    instances: HandleTable<InstanceState, InstanceKind>,
    /// Function table. Slots contain per-instance function entries.
    funcs: HandleTable<InstanceFunc, FuncKind>,
    /// Shared memory backends.
    memories: HandleTable<SharedMemory, MemoryKind>,
    /// Shared table backends.
    tables: HandleTable<SharedTable, TableKind>,
    /// Shared global backends.
    globals: HandleTable<SharedGlobal, GlobalKind>,
}

/// A function handle-table entry — carries the owning instance so
/// bodies can look back up at the mock state.
struct InstanceFunc {
    /// The instance the function belongs to.
    instance: InstanceHandle,
    /// The entry itself (host body or dispatched import).
    entry: FuncEntry,
}

/// The deterministic in-Rust engine.
///
/// See the crate-level docs for what it can and cannot do.
pub struct MockEngine {
    /// Bytes → descriptor registry, populated by `register_module`.
    registry: Mutex<HashMap<Vec<u8>, Arc<ModuleDescriptor>>>,
    /// All handle tables, guarded together so cross-table operations
    /// (e.g. instantiate) can maintain invariants without deadlocking.
    state: Mutex<State>,
    /// Optional catch-all dispatcher.
    dispatcher: Mutex<Option<DispatcherFn>>,
    /// Optional per-id dispatcher table.
    callbacks: Mutex<HashMap<u64, CallbackFn>>,
    /// Capabilities the mock claims to support.
    capabilities: Mutex<EngineCapabilities>,
}

impl std::fmt::Debug for MockEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockEngine").finish_non_exhaustive()
    }
}

impl Default for MockEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MockEngine {
    /// Fresh engine with no registered modules or dispatchers.
    ///
    /// The default capability profile advertises every core-Wasm
    /// proposal as available — the mock's semantics are not affected
    /// by the underlying real engine's feature gates. Tests that need
    /// a narrower profile can override via [`Self::set_capabilities`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            registry: Mutex::new(HashMap::new()),
            state: Mutex::new(State {
                modules: HandleTable::new(),
                instances: HandleTable::new(),
                funcs: HandleTable::new(),
                memories: HandleTable::new(),
                tables: HandleTable::new(),
                globals: HandleTable::new(),
            }),
            dispatcher: Mutex::new(None),
            callbacks: Mutex::new(HashMap::new()),
            // Default capabilities reflect what the mock actually
            // implements — not the "advertise every proposal as
            // available" record the initial cut used. The mock has no
            // GC value types, no exception values, no shared-memory
            // semantics, no memory64 page-count enforcement (32-bit
            // memories are capped at 65536 pages by MemoryStore, which
            // is what a memory64=false engine would enforce anyway),
            // no typed-funcref subtyping, and no tail-call semantics —
            // so all six of those are `false` here. Callers that need
            // to model a specific engine's feature set explicitly
            // override via `set_capabilities`. See M2 mock-review
            // finding #7.
            capabilities: Mutex::new(EngineCapabilities {
                multi_value: true,
                reference_types: true,
                bulk_memory: true,
                multi_memory: true,
                memory64: false,
                function_references: false,
                gc: false,
                exceptions: false,
                threads: false,
                simd: true,
                tail_call: false,
                // ADR-015 D-3: the mock is physically permissive but
                // has no per-invocation caller-mediated surface, so it
                // MUST advertise `false` — the runtime's
                // async-callback trampoline refuses to bind against
                // engines that report this as `false`, preventing a
                // silent trap at the eventual callback fire. Tests that
                // need to bind an async trampoline flip this via
                // `set_capabilities` after wiring a suitable stand-in.
                caller_mediated_call: false,
                // Mock adapter's table state is fully in-memory Rust;
                // no wasm engine gap forces us onto ADR-016 proxies.
                host_side_table_mutation: true,
            }),
        }
    }

    /// Override the capability record returned by `engine_capabilities`.
    ///
    /// # Panics
    ///
    /// Panics if the internal capability mutex is poisoned — that
    /// only happens if another mock method previously panicked
    /// while holding it, in which case the mock is already unusable.
    pub fn set_capabilities(&self, caps: EngineCapabilities) {
        *self.capabilities.lock().unwrap() = caps;
    }

    /// Bind `bytes` (verbatim) to `descriptor`. A subsequent
    /// `compile(bytes)` will resolve the descriptor.
    ///
    /// If `bytes` was previously registered the old descriptor is
    /// replaced. Descriptors are cloned into an [`Arc`] internally so
    /// tests can reuse the same descriptor across multiple compiles.
    ///
    /// # Panics
    ///
    /// Panics if the registry mutex is poisoned — see
    /// [`Self::set_capabilities`] for the same rationale.
    pub fn register_module<B: Into<Vec<u8>>>(&self, bytes: B, descriptor: ModuleDescriptor) {
        self.registry
            .lock()
            .unwrap()
            .insert(bytes.into(), Arc::new(descriptor));
    }

    /// Install a catch-all closure invoked whenever a `Dispatched`
    /// function entry is called. The closure receives the callback
    /// id + args and returns the results.
    ///
    /// Overrides any previously registered dispatcher; the
    /// per-callback table is checked first, so per-id registrations
    /// via [`Self::register_callback`] take priority.
    ///
    /// # Panics
    ///
    /// Panics if the dispatcher mutex is poisoned.
    pub fn register_dispatcher<F>(&self, f: F)
    where
        F: Fn(u64, &[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static,
    {
        *self.dispatcher.lock().unwrap() = Some(Arc::new(f));
    }

    /// Bind a specific callback id to its own closure. Takes priority
    /// over the catch-all dispatcher.
    ///
    /// # Panics
    ///
    /// Panics if the callback-table mutex is poisoned.
    pub fn register_callback<F>(&self, callback_id: u64, f: F)
    where
        F: Fn(&[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static,
    {
        self.callbacks
            .lock()
            .unwrap()
            .insert(callback_id, Arc::new(f));
    }

    // Small helpers used inside the trait impl. Each takes the state
    // guard as `&mut` so callers can chain allocations under one lock.

    fn install_func(state: &mut State, instance: InstanceHandle, entry: FuncEntry) -> FuncHandle {
        state.funcs.insert(InstanceFunc { instance, entry })
    }

    fn resolve_func_entry(&self, h: FuncHandle) -> Result<(InstanceHandle, FuncEntry), Error> {
        let state = self.state.lock().unwrap();
        let f = state.funcs.get(h)?;
        Ok((f.instance, f.entry.clone()))
    }

    fn lookup_memory(&self, h: MemoryHandle) -> Result<SharedMemory, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.memories.get(h)?.clone())
    }

    fn lookup_table(&self, h: TableHandle) -> Result<SharedTable, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.tables.get(h)?.clone())
    }

    fn lookup_global(&self, h: GlobalHandle) -> Result<SharedGlobal, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.globals.get(h)?.clone())
    }

    fn dispatch_callback(&self, callback_id: u64, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Prefer per-id registrations. Clone the Arc under the lock,
        // then drop the guard so the closure can call back into the
        // engine without deadlocking.
        let per_id = self.callbacks.lock().unwrap().get(&callback_id).cloned();
        if let Some(cb) = per_id {
            return cb(args).map_err(Error::Trap);
        }
        let d = self.dispatcher.lock().unwrap().clone();
        match d {
            Some(cb) => cb(callback_id, args).map_err(Error::Trap),
            // This is a *runtime* dispatch failure — the instance
            // linked cleanly, but no host handler was installed for
            // this callback id. `Error::Unlinkable` is reserved for
            // instantiation-time link failures; a call-time miss
            // should surface as a canonical trap so downstream match
            // arms preserve that invariant.
            None => Err(Error::Trap(TrapCode::Other(format!(
                "mock dispatcher: no callback registered for id {callback_id}",
            )))),
        }
    }

    fn typecheck_call(f_ty: &FuncType, args: &[Value]) -> Result<(), Error> {
        if args.len() != f_ty.params.len() {
            return Err(Error::Invalid(format!(
                "mock call: expected {} args, got {}",
                f_ty.params.len(),
                args.len(),
            )));
        }
        for (i, (t, v)) in f_ty.params.iter().zip(args.iter()).enumerate() {
            if v.ty() != *t {
                return Err(Error::Invalid(format!(
                    "mock call: arg {i} has type {:?}, expected {t:?}",
                    v.ty(),
                )));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// HostEngine impl.
// ---------------------------------------------------------------------

impl HostEngine for MockEngine {
    fn engine_capabilities(&self) -> EngineCapabilities {
        *self.capabilities.lock().unwrap()
    }

    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        let descriptor = self
            .registry
            .lock()
            .unwrap()
            .get(bytes)
            .cloned()
            .ok_or_else(|| Error::Compile("mock: module not registered".into()))?;
        let mut state = self.state.lock().unwrap();
        Ok(state.modules.insert(descriptor))
    }

    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        let state = self.state.lock().unwrap();
        state
            .modules
            .get(m)
            .map(|d| d.imports.clone())
            .unwrap_or_default()
    }

    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        let state = self.state.lock().unwrap();
        state
            .modules
            .get(m)
            .map(|d| {
                d.exports
                    .iter()
                    .map(|e| (e.name.clone(), e.spec.external_type()))
                    .collect()
            })
            .unwrap_or_default()
    }

    // instantiate is one logical operation and splitting it would spread
    // the reserve→resolve→materialise→start sequence across helpers that
    // must all re-acquire the state mutex.
    #[allow(clippy::too_many_lines)]
    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        // Pull the descriptor out of the module table before we start
        // mutating other tables so we do not hold two borrows.
        let descriptor: Arc<ModuleDescriptor> = {
            let state = self.state.lock().unwrap();
            state.modules.get(m)?.clone()
        };

        // Index the caller-supplied imports by key for cheap lookup.
        let mut supplied: HashMap<ImportKey, &ExternBinding> = HashMap::new();
        for imp in imports {
            if supplied.insert(imp.key.clone(), &imp.binding).is_some() {
                return Err(Error::Unlinkable(format!(
                    "mock: duplicate import for ({} :: {})",
                    imp.key.module, imp.key.name,
                )));
            }
        }

        // Reserve the instance handle up front so import-func entries
        // can point back at it. We insert a placeholder InstanceState
        // and then patch its export tables once we've built them.
        let placeholder = InstanceState {
            descriptor_hash: Vec::new(),
            func_exports: HashMap::new(),
            memory_exports: HashMap::new(),
            table_exports: HashMap::new(),
            global_exports: HashMap::new(),
            imports: HashMap::new(),
        };
        let instance_handle = {
            let mut state = self.state.lock().unwrap();
            state.instances.insert(placeholder)
        };

        // Resolve imports.
        let mut resolved: HashMap<ImportKey, ResolvedImport> = HashMap::new();
        for (key, ext_ty) in &descriptor.imports {
            let binding = supplied.get(key).ok_or_else(|| {
                Error::Unlinkable(format!(
                    "mock: missing import ({} :: {})",
                    key.module, key.name,
                ))
            })?;
            let entry = match (ext_ty, *binding) {
                (ExternalType::Func(expected_ty), ExternBinding::Func(fb)) => {
                    if fb.ty != *expected_ty {
                        return Err(Error::Unlinkable(format!(
                            "mock: import ({} :: {}) func-type mismatch",
                            key.module, key.name,
                        )));
                    }
                    let mut state = self.state.lock().unwrap();
                    let handle = Self::install_func(
                        &mut state,
                        instance_handle,
                        FuncEntry::Dispatched {
                            ty: fb.ty.clone(),
                            callback_id: fb.callback_id,
                        },
                    );
                    ResolvedImport::Func {
                        callback_id: fb.callback_id,
                        handle,
                    }
                }
                (ExternalType::Func(expected_ty), ExternBinding::CoreFunc(h)) => {
                    // Cross-instance direct func binding (M10 generated-adapter
                    // path). The mock resolves this by aliasing the target
                    // entry into this instance's func table.
                    let mut state = self.state.lock().unwrap();
                    let entry = state
                        .funcs
                        .get(*h)
                        .map_err(|_| {
                            Error::Unlinkable(format!(
                                "mock: import ({} :: {}) references unknown func handle",
                                key.module, key.name,
                            ))
                        })?
                        .entry
                        .clone();
                    let actual_ty = entry.ty().clone();
                    if actual_ty != *expected_ty {
                        return Err(Error::Unlinkable(format!(
                            "mock: import ({} :: {}) core-func-type mismatch",
                            key.module, key.name,
                        )));
                    }
                    let handle = Self::install_func(&mut state, instance_handle, entry);
                    ResolvedImport::Func {
                        callback_id: 0,
                        handle,
                    }
                }
                (ExternalType::Memory(_), ExternBinding::Memory(h)) => ResolvedImport::Memory(*h),
                (ExternalType::Table(_), ExternBinding::Table(h)) => ResolvedImport::Table(*h),
                (ExternalType::Global(_), ExternBinding::Global(h)) => ResolvedImport::Global(*h),
                _ => {
                    return Err(Error::Unlinkable(format!(
                        "mock: import ({} :: {}) kind mismatch",
                        key.module, key.name,
                    )));
                }
            };
            resolved.insert(key.clone(), entry);
        }

        // Materialize exports.
        let mut func_exports: HashMap<String, FuncHandle> = HashMap::new();
        let mut memory_exports: HashMap<String, MemoryHandle> = HashMap::new();
        let mut table_exports: HashMap<String, TableHandle> = HashMap::new();
        let mut global_exports: HashMap<String, GlobalHandle> = HashMap::new();

        {
            let mut state = self.state.lock().unwrap();
            for ex in &descriptor.exports {
                match &ex.spec {
                    ExportSpec::Func(f) => {
                        let handle = Self::install_func(
                            &mut state,
                            instance_handle,
                            FuncEntry::Host {
                                ty: f.ty.clone(),
                                body: f.body.clone(),
                            },
                        );
                        func_exports.insert(ex.name.clone(), handle);
                    }
                    ExportSpec::Memory(ty) => {
                        // Propagate the memory-type validation error
                        // (e.g. is64=false min_pages > 65 536) up to
                        // the instantiate caller — it is a static
                        // declaration mismatch, not a runtime trap.
                        let store = Arc::new(Mutex::new(MemoryStore::new(*ty)?));
                        let h = state.memories.insert(store);
                        memory_exports.insert(ex.name.clone(), h);
                    }
                    ExportSpec::Table { ty, init } => {
                        let store = Arc::new(Mutex::new(TableStore::new(*ty, *init)));
                        let h = state.tables.insert(store);
                        table_exports.insert(ex.name.clone(), h);
                    }
                    ExportSpec::Global { ty, init } => {
                        let store = Arc::new(Mutex::new(GlobalStore::new(*ty, *init)));
                        let h = state.globals.insert(store);
                        global_exports.insert(ex.name.clone(), h);
                    }
                }
            }
            // Patch the reserved instance slot with the populated tables.
            let inst = state.instances.get_mut(instance_handle)?;
            inst.func_exports.clone_from(&func_exports);
            inst.memory_exports = memory_exports;
            inst.table_exports = table_exports;
            inst.global_exports = global_exports;
            inst.imports = resolved;
        }

        // Run the start function, if any. The start must be an
        // exported `() -> ()` function.
        if let Some(start_name) = &descriptor.start {
            let start_handle = func_exports.get(start_name).copied().ok_or_else(|| {
                Error::Uninstantiable(format!(
                    "mock: start function {start_name:?} not among exports",
                ))
            })?;
            self.call(start_handle, &[]).map_err(|e| match e {
                Error::Trap(t) => Error::Uninstantiable(format!("start trapped: {t}")),
                other => other,
            })?;
        }

        Ok(instance_handle)
    }

    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.instances.get(i)?.func_exports.get(name).copied())
    }

    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.instances.get(i)?.memory_exports.get(name).copied())
    }

    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.instances.get(i)?.table_exports.get(name).copied())
    }

    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        let state = self.state.lock().unwrap();
        Ok(state.instances.get(i)?.global_exports.get(name).copied())
    }

    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // WIT declares this infallible. A stale handle here means the
        // caller violated the borrow — panic loudly rather than fabricate
        // a signature, matching the ADR-002 "adapter bug" contract.
        let state = self.state.lock().unwrap();
        state
            .funcs
            .get(f)
            .expect("func_type_of: stale handle (adapter bug)")
            .entry
            .ty()
            .clone()
    }

    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        let (instance, entry) = self.resolve_func_entry(f)?;
        Self::typecheck_call(entry.ty(), args)?;
        let results = match entry {
            FuncEntry::Host { ty, body } => {
                let ctx = MockCallCtx {
                    engine: self,
                    instance,
                };
                // A body that panics (unwrap on None, index OOB,
                // debug_assert, arithmetic overflow, etc.) must be
                // classified as a trap so callers can rely on
                // `HostEngine::call` being total-with-`Result`.
                // ADR-002 mandates `TrapCode::Other` for anything a
                // mock cannot classify further.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    body(&ctx, args)
                }));
                let out = match outcome {
                    Ok(res) => res.map_err(Error::Trap)?,
                    Err(payload) => {
                        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                            (*s).to_string()
                        } else if let Some(s) = payload.downcast_ref::<String>() {
                            s.clone()
                        } else {
                            "unknown panic".to_string()
                        };
                        return Err(Error::Trap(TrapCode::Other(format!(
                            "mock function body panicked: {msg}",
                        ))));
                    }
                };
                // Return-type check: mirrors what a real engine would enforce
                // by construction. Catching mismatches here saves a lot of
                // "phantom trap" debugging in tests.
                if out.len() != ty.results.len() {
                    return Err(Error::Invalid(format!(
                        "mock call: body returned {} results, signature declares {}",
                        out.len(),
                        ty.results.len(),
                    )));
                }
                for (i, (t, v)) in ty.results.iter().zip(out.iter()).enumerate() {
                    if v.ty() != *t {
                        return Err(Error::Invalid(format!(
                            "mock call: result {i} has type {:?}, expected {t:?}",
                            v.ty(),
                        )));
                    }
                }
                out
            }
            FuncEntry::Dispatched { callback_id, .. } => {
                self.dispatch_callback(callback_id, args)?
            }
            FuncEntry::HostCallback { ty, callback } => {
                // The callback owns its own dispatch — fire it directly.
                // Panic-safety: like the `Host` arm, a panic inside the
                // closure must classify as a trap so `HostEngine::call`
                // stays total-with-`Result`.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(args)
                }));
                let out = match outcome {
                    Ok(res) => res?,
                    Err(payload) => {
                        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                            (*s).to_string()
                        } else if let Some(s) = payload.downcast_ref::<String>() {
                            s.clone()
                        } else {
                            "unknown panic".to_string()
                        };
                        return Err(Error::Trap(TrapCode::Other(format!(
                            "mock host-callback panicked: {msg}",
                        ))));
                    }
                };
                // Result-type check — the callback's Vec<Value> must
                // match the declared signature. Mirrors the `Host` arm.
                if out.len() != ty.results.len() {
                    return Err(Error::Invalid(format!(
                        "mock call: host-callback returned {} results, signature \
                         declares {}",
                        out.len(),
                        ty.results.len(),
                    )));
                }
                for (i, (t, v)) in ty.results.iter().zip(out.iter()).enumerate() {
                    if v.ty() != *t {
                        return Err(Error::Invalid(format!(
                            "mock call: host-callback result {i} has type {:?}, \
                             expected {t:?}",
                            v.ty(),
                        )));
                    }
                }
                out
            }
            FuncEntry::HostCallbackExt { ty, callback } => {
                // Widened variant: hand `&self as &dyn HostEngine`
                // into the callback so the closure body can read /
                // write guest memory and drive `cabi_realloc` — the
                // machinery memory-mode aggregate signatures need
                // (holdout-3 memory-mode follow-up). Reentrancy is
                // safe on the mock: `call` clones the func entry
                // above under a scoped lock so no state guard is
                // held while the closure runs; subsequent
                // `memory_read` / `memory_write` / `call` invocations
                // acquire and release their own scoped locks.
                let cb = callback.clone();
                let engine_ref: &dyn HostEngine = self;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    cb(engine_ref, args)
                }));
                let out = match outcome {
                    Ok(res) => res?,
                    Err(payload) => {
                        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                            (*s).to_string()
                        } else if let Some(s) = payload.downcast_ref::<String>() {
                            s.clone()
                        } else {
                            "unknown panic".to_string()
                        };
                        return Err(Error::Trap(TrapCode::Other(format!(
                            "mock host-callback (ext) panicked: {msg}",
                        ))));
                    }
                };
                if out.len() != ty.results.len() {
                    return Err(Error::Invalid(format!(
                        "mock call: host-callback (ext) returned {} results, \
                         signature declares {}",
                        out.len(),
                        ty.results.len(),
                    )));
                }
                for (i, (t, v)) in ty.results.iter().zip(out.iter()).enumerate() {
                    if v.ty() != *t {
                        return Err(Error::Invalid(format!(
                            "mock call: host-callback (ext) result {i} has type \
                             {:?}, expected {t:?}",
                            v.ty(),
                        )));
                    }
                }
                out
            }
            FuncEntry::HostCallbackAsync { ty, callback } => {
                // Async variant (M12e-beta.3): engine-side dispatch is
                // identical to `HostCallbackExt` — the closure body is
                // the one that (a) runs the underlying async host
                // dispatch and (b) fires the resolved `opts.callback`
                // FuncHandle via `engine.call` before returning. From
                // the engine's perspective, all it does is hand
                // `&self as &dyn HostEngine` in so the closure can
                // reach `call`.
                let cb = callback.clone();
                let engine_ref: &dyn HostEngine = self;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    cb(engine_ref, args)
                }));
                let out = match outcome {
                    Ok(res) => res?,
                    Err(payload) => {
                        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                            (*s).to_string()
                        } else if let Some(s) = payload.downcast_ref::<String>() {
                            s.clone()
                        } else {
                            "unknown panic".to_string()
                        };
                        return Err(Error::Trap(TrapCode::Other(format!(
                            "mock host-callback (async) panicked: {msg}",
                        ))));
                    }
                };
                if out.len() != ty.results.len() {
                    return Err(Error::Invalid(format!(
                        "mock call: host-callback (async) returned {} results, \
                         signature declares {}",
                        out.len(),
                        ty.results.len(),
                    )));
                }
                for (i, (t, v)) in ty.results.iter().zip(out.iter()).enumerate() {
                    if v.ty() != *t {
                        return Err(Error::Invalid(format!(
                            "mock call: host-callback (async) result {i} has type \
                             {:?}, expected {t:?}",
                            v.ty(),
                        )));
                    }
                }
                out
            }
        };
        Ok(results)
    }

    // ---- Memory -----------------------------------------------------

    fn memory_type_of(&self, m: MemoryHandle) -> MemoryType {
        let mem = self
            .lookup_memory(m)
            .expect("memory_type_of: stale handle (adapter bug)");
        let mg = mem.lock().unwrap();
        mg.ty()
    }

    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        let mem = self
            .lookup_memory(m)
            .expect("memory_size_pages: stale handle (adapter bug)");
        let mg = mem.lock().unwrap();
        mg.size_pages()
    }

    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.grow(delta_pages)
    }

    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read(offset, length)
    }

    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write(offset, bytes)
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_u8(offset)
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_u16(offset)
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_u32(offset)
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_u64(offset)
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_f32(offset)
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        let mem = self.lookup_memory(m)?;
        let mg = mem.lock().unwrap();
        mg.read_f64(offset)
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_u8(offset, v)
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_u16(offset, v)
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_u32(offset, v)
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_u64(offset, v)
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_f32(offset, v)
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        let mem = self.lookup_memory(m)?;
        let mut mg = mem.lock().unwrap();
        mg.write_f64(offset, v)
    }

    // ---- Tables -----------------------------------------------------

    fn table_type_of(&self, t: TableHandle) -> TableType {
        let tb = self
            .lookup_table(t)
            .expect("table_type_of: stale handle (adapter bug)");
        let g = tb.lock().unwrap();
        g.ty()
    }

    fn table_size(&self, t: TableHandle) -> u32 {
        let tb = self
            .lookup_table(t)
            .expect("table_size: stale handle (adapter bug)");
        let g = tb.lock().unwrap();
        g.size()
    }

    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        let tb = self.lookup_table(t)?;
        let mut g = tb.lock().unwrap();
        g.grow(delta, init)
    }

    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        let tb = self.lookup_table(t)?;
        let g = tb.lock().unwrap();
        g.get(index)
    }

    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        let tb = self.lookup_table(t)?;
        let mut g = tb.lock().unwrap();
        g.set(index, v)
    }

    // ---- Globals ----------------------------------------------------

    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        let gb = self
            .lookup_global(g)
            .expect("global_type_of: stale handle (adapter bug)");
        let gg = gb.lock().unwrap();
        gg.ty()
    }

    fn global_get(&self, g: GlobalHandle) -> Value {
        let gb = self
            .lookup_global(g)
            .expect("global_get: stale handle (adapter bug)");
        let gg = gb.lock().unwrap();
        gg.get()
    }

    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        let gb = self.lookup_global(g)?;
        let mut gg = gb.lock().unwrap();
        gg.set(v)
    }

    // ---- Handle release (WIT `resource-drop` semantics) -------------
    //
    // Each override removes the slot from the corresponding handle
    // table and propagates the table's own [`Error::InvalidHandle`]
    // on a stale / unknown handle. The generation counter in
    // `HandleTable` guarantees a subsequent use of the same
    // `Handle<K>` fails the generation check.

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.modules.remove(m).map(|_| ())
    }

    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.instances.remove(i).map(|_| ())
    }

    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.funcs.remove(f).map(|_| ())
    }

    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.memories.remove(m).map(|_| ())
    }

    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.tables.remove(t).map(|_| ())
    }

    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.globals.remove(g).map(|_| ())
    }

    fn create_host_func(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // Host-callback funcs are *free-standing* — they don't belong
        // to any live instance. The mock's per-instance identity on
        // `InstanceFunc` is diagnostic-only; the call path (see the
        // `FuncEntry::HostCallback` arm inside `call`) never
        // dereferences `f.instance`. We stash the null-sentinel handle
        // here so any future reader can see the intent — nothing to
        // chase back to.
        let placeholder_instance: InstanceHandle = wasmcm_host_api::handle::Handle::new(0, 0);
        let mut state = self.state.lock().unwrap();
        let handle = state.funcs.insert(InstanceFunc {
            instance: placeholder_instance,
            entry: FuncEntry::HostCallback { ty, callback },
        });
        Ok(handle)
    }

    fn create_host_func_ext(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        // Same free-standing shape as `create_host_func` — the
        // widened callback is stashed in the paired
        // `FuncEntry::HostCallbackExt` variant. The dispatch arm in
        // `call` above passes `&self as &dyn HostEngine` at fire
        // time.
        let placeholder_instance: InstanceHandle = wasmcm_host_api::handle::Handle::new(0, 0);
        let mut state = self.state.lock().unwrap();
        let handle = state.funcs.insert(InstanceFunc {
            instance: placeholder_instance,
            entry: FuncEntry::HostCallbackExt { ty, callback },
        });
        Ok(handle)
    }

    fn create_host_func_async(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        // Async variant (M12e-beta.3): engine-side surface is
        // identical to `create_host_func_ext`; the closure body is
        // the one that fires the resolved `opts.callback`
        // FuncHandle via `engine.call` before returning. The mock
        // stashes it in the paired `FuncEntry::HostCallbackAsync`
        // variant; the `call` dispatch arm hands
        // `&self as &dyn HostEngine` in at fire time.
        let placeholder_instance: InstanceHandle = wasmcm_host_api::handle::Handle::new(0, 0);
        let mut state = self.state.lock().unwrap();
        let handle = state.funcs.insert(InstanceFunc {
            instance: placeholder_instance,
            entry: FuncEntry::HostCallbackAsync { ty, callback },
        });
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::ModuleDescriptor;
    use wasmcm_host_api::value::ValType;

    /// Building a fresh engine and querying capabilities must not
    /// require any registration; capabilities are configuration, not
    /// state. The default record reflects what the mock actually
    /// implements (see M2 mock-review finding #7): the CM-adjacent
    /// core proposals it genuinely handles are on, everything the
    /// mock has no plumbing for is off.
    #[test]
    fn fresh_engine_reports_capabilities() {
        let e = MockEngine::new();
        let caps = e.engine_capabilities();

        // Actually supported.
        assert!(caps.multi_value);
        assert!(caps.reference_types);
        assert!(caps.bulk_memory);
        assert!(caps.multi_memory);
        assert!(caps.simd);

        // Not implemented; the mock must not lie about these.
        assert!(!caps.memory64);
        assert!(!caps.function_references);
        assert!(!caps.gc);
        assert!(!caps.exceptions);
        assert!(!caps.threads);
        assert!(!caps.tail_call);

        // `EngineCapabilities::none()` remains a usable override for
        // tests that want to model a minimal-capability engine.
        e.set_capabilities(EngineCapabilities::none());
        let caps = e.engine_capabilities();
        assert_eq!(caps, EngineCapabilities::none());
    }

    /// A `compile` with no prior `register_module` must fail with the
    /// documented error, not panic.
    #[test]
    fn unregistered_compile_returns_error() {
        let e = MockEngine::new();
        let err = e.compile(b"not registered").unwrap_err();
        match err {
            Error::Compile(msg) => assert!(msg.contains("not registered"), "{msg}"),
            other => panic!("expected Compile error, got {other:?}"),
        }
    }

    /// Function type-checking rejects wrong argument counts before
    /// invoking the body. This is how tests catch shape drift early.
    #[test]
    fn call_typechecks_arity() {
        let e = MockEngine::new();
        let d = ModuleDescriptor::builder()
            .export_func(
                "add",
                FuncType {
                    params: vec![ValType::I32, ValType::I32],
                    results: vec![ValType::I32],
                },
                |_ctx, args| {
                    let Value::I32(a) = args[0] else {
                        unreachable!()
                    };
                    let Value::I32(b) = args[1] else {
                        unreachable!()
                    };
                    Ok(vec![Value::I32(a.wrapping_add(b))])
                },
            )
            .build();
        e.register_module(b"add.wasm".to_vec(), d);
        let m = e.compile(b"add.wasm").unwrap();
        let inst = e.instantiate(m, &[]).unwrap();
        let f = e.instance_export_func(inst, "add").unwrap().unwrap();

        let err = e.call(f, &[Value::I32(1)]).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)));
    }

    /// A per-id callback registration takes precedence over the
    /// catch-all dispatcher, and both surface trap codes cleanly.
    #[test]
    fn per_id_callback_precedes_catch_all() {
        let e = MockEngine::new();
        e.register_dispatcher(|_id, _args| Err(TrapCode::Unreachable));
        e.register_callback(7, |args| {
            assert_eq!(args.len(), 1);
            Ok(vec![args[0]])
        });

        // Import descriptor exposing "env::echo" with callback_id 7,
        // plus an exported wrapper that calls it.
        let d = ModuleDescriptor::builder()
            .import(
                "env",
                "echo",
                ExternalType::Func(FuncType {
                    params: vec![ValType::I32],
                    results: vec![ValType::I32],
                }),
            )
            .export_func(
                "call_echo",
                FuncType {
                    params: vec![ValType::I32],
                    results: vec![ValType::I32],
                },
                |ctx, args| {
                    let handle = ctx
                        .import_func("env", "echo")
                        .expect("mock: env::echo import handle");
                    let out = ctx
                        .engine
                        .call(handle, args)
                        .map_err(|_| TrapCode::Other("mock: import call failed".into()))?;
                    Ok(out)
                },
            )
            .build();
        e.register_module(b"echo.wasm".to_vec(), d);
        let m = e.compile(b"echo.wasm").unwrap();
        let inst = e
            .instantiate(
                m,
                &[ExternImport {
                    key: ImportKey {
                        module: "env".into(),
                        name: "echo".into(),
                    },
                    binding: ExternBinding::Func(wasmcm_host_api::extern_import::FuncBinding {
                        ty: FuncType {
                            params: vec![ValType::I32],
                            results: vec![ValType::I32],
                        },
                        callback_id: 7,
                    }),
                }],
            )
            .unwrap();
        let f = e.instance_export_func(inst, "call_echo").unwrap().unwrap();
        let out = e.call(f, &[Value::I32(42)]).unwrap();
        assert_eq!(out, vec![Value::I32(42)]);
    }

    /// Missing an import that the descriptor declared must surface as
    /// `Error::Unlinkable`, matching real engines' contract.
    #[test]
    fn missing_import_is_unlinkable() {
        let e = MockEngine::new();
        let d = ModuleDescriptor::builder()
            .import(
                "env",
                "log",
                ExternalType::Func(FuncType {
                    params: vec![],
                    results: vec![],
                }),
            )
            .build();
        e.register_module(b"nolog.wasm".to_vec(), d);
        let m = e.compile(b"nolog.wasm").unwrap();
        let err = e.instantiate(m, &[]).unwrap_err();
        assert!(matches!(err, Error::Unlinkable(_)), "got {err:?}");
    }

    /// Regression test for mock-review finding #4. A `call()` on a
    /// dispatched import for which *no* dispatcher was registered is
    /// a runtime failure, not a link failure. It must surface as
    /// `Error::Trap(TrapCode::Other(_))`, never `Error::Unlinkable`.
    #[test]
    fn dispatched_import_with_no_dispatcher_traps() {
        let e = MockEngine::new();
        let d = ModuleDescriptor::builder()
            .import(
                "env",
                "echo",
                ExternalType::Func(FuncType {
                    params: vec![ValType::I32],
                    results: vec![ValType::I32],
                }),
            )
            .build();
        e.register_module(b"echo-nodisp.wasm".to_vec(), d);
        let m = e.compile(b"echo-nodisp.wasm").unwrap();
        let inst = e
            .instantiate(
                m,
                &[ExternImport {
                    key: ImportKey {
                        module: "env".into(),
                        name: "echo".into(),
                    },
                    binding: ExternBinding::Func(wasmcm_host_api::extern_import::FuncBinding {
                        ty: FuncType {
                            params: vec![ValType::I32],
                            results: vec![ValType::I32],
                        },
                        callback_id: 42,
                    }),
                }],
            )
            .expect("instantiate must succeed: linking has nothing to do with dispatch");
        // Get the func handle for the import via the instance's
        // resolved-import table.
        let handle = {
            let state = e.state.lock().unwrap();
            let inst = state.instances.get(inst).unwrap();
            let key = ImportKey {
                module: "env".into(),
                name: "echo".into(),
            };
            match inst.imports.get(&key).expect("import resolved") {
                ResolvedImport::Func { handle, .. } => *handle,
                other => panic!("unexpected resolved import: {other:?}"),
            }
        };
        let err = e.call(handle, &[Value::I32(0)]).unwrap_err();
        match err {
            Error::Trap(TrapCode::Other(msg)) => {
                assert!(msg.contains("no callback registered"), "got {msg}");
                assert!(msg.contains("42"), "must include callback_id: {msg}");
            }
            other => panic!("expected Trap(Other), got {other:?}"),
        }
    }

    /// Regression test for mock-review finding #5. A body that panics
    /// must be caught and reported as `Error::Trap(TrapCode::Other)`
    /// carrying the panic message — no bare Rust panic escapes.
    #[test]
    fn function_body_panic_becomes_trap() {
        let e = MockEngine::new();
        let d = ModuleDescriptor::builder()
            .export_func(
                "boom",
                FuncType {
                    params: vec![],
                    results: vec![],
                },
                |_ctx, _args| panic!("mock body sentinel panic"),
            )
            .build();
        e.register_module(b"boom.wasm".to_vec(), d);
        let m = e.compile(b"boom.wasm").unwrap();
        let inst = e.instantiate(m, &[]).unwrap();
        let f = e.instance_export_func(inst, "boom").unwrap().unwrap();
        let err = e.call(f, &[]).unwrap_err();
        match err {
            Error::Trap(TrapCode::Other(msg)) => {
                assert!(msg.contains("panicked"), "got {msg}");
                assert!(msg.contains("mock body sentinel panic"), "got {msg}");
            }
            other => panic!("expected Trap(Other), got {other:?}"),
        }
    }

    /// Regression test for the newly-implemented release_* overrides.
    /// After `release_module`, subsequent uses of the handle must
    /// fail with `Error::InvalidHandle` (via the underlying
    /// `HandleTable`'s generation check).
    #[test]
    fn release_module_invalidates_subsequent_uses() {
        let e = MockEngine::new();
        let d = ModuleDescriptor::builder()
            .export_func(
                "noop",
                FuncType {
                    params: vec![],
                    results: vec![],
                },
                |_ctx, _args| Ok(vec![]),
            )
            .build();
        e.register_module(b"noop.wasm".to_vec(), d);
        let m = e.compile(b"noop.wasm").unwrap();

        // First release succeeds.
        e.release_module(m).expect("release_module succeeds");

        // Second release, and any other use of the same handle, must
        // fail generation-check.
        assert!(matches!(e.release_module(m), Err(Error::InvalidHandle)));
        assert!(matches!(e.instantiate(m, &[]), Err(Error::InvalidHandle)));
    }
}
