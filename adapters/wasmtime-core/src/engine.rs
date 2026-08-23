//! [`WasmtimeCoreEngine`] — the [`HostEngine`] impl on top of wasmtime's
//! core `Module` / `Instance` / `Store` API.
//!
//! # Interior mutability
//!
//! Every [`HostEngine`] method takes `&self`, but wasmtime's `Store`
//! demands `&mut` for anything that touches guest state (calls,
//! memory writes, table grows, etc.). We resolve this with **two**
//! independent [`RefCell`]s:
//!
//! - [`WasmtimeCoreEngine::store`]  — the wasmtime `Store`. Borrowed
//!   mutably by `call`, `instantiate`, and all memory/table/global
//!   mutators. Any HostEngine method that ultimately touches wasmtime
//!   state goes through this cell.
//! - [`WasmtimeCoreEngine::tables`] — the six generation-checked
//!   handle tables. Borrowed briefly for lookups; the wasmtime
//!   [`wasmtime::Module`] / [`wasmtime::Instance`] / [`wasmtime::Func`]
//!   / ... entries are `Copy` (or `Arc`-backed), so callers extract a
//!   copy and drop the tables borrow before doing anything that could
//!   re-enter.
//!
//! ## Why a split, not a single cell
//!
//! `Func::call` takes `&mut Store` for the entire duration of a guest
//! call. Any host-import trampoline the guest invokes will land in
//! a wasmtime `Caller` callback while the outer `borrow_mut()` on the
//! store is still live. If the tables lived inside the *same*
//! `RefCell` as the store, that trampoline could not look up any
//! resource handle — every `state.borrow(_mut)()` on the shared cell
//! would `BorrowMutError`-panic. Splitting the cells means the
//! trampoline can freely call HostEngine methods that only traffic
//! handles (module/instance introspection, `release_*`, ...) without
//! deadlocking on the store borrow. See the M2 wasmtime-core review
//! finding #1 in `docs/milestones/m2-artifacts/wasmtime-review.md`
//! and the `trampoline_can_reenter_tables_only_hostengine_methods`
//! regression test at the bottom of this file.
//!
//! HostEngine methods that need the wasmtime `Store` still can't be
//! re-entered from within a trampoline — that would require aliasing
//! `&mut Store`, which Rust forbids. In practice the M3 dispatcher
//! reaches wasmtime state through the `Caller` handle wasmtime hands
//! the trampoline, not through the engine's stored `Store` field.

use core::cell::RefCell;
use core::ptr::NonNull;

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{
    EngineCapabilities, Error, ExternBinding, ExternImport, ExternalType, FuncBinding, FuncHandle,
    FuncType, GlobalHandle, GlobalType, HostEngine, ImportKey, InstanceHandle, MemoryHandle,
    MemoryType, ModuleHandle, TableHandle, TableType, TrapCode, ValType, Value,
};
use wasmtime::{
    AsContext, AsContextMut, Config, Engine, ExternRef, ExternType, HeapType, Linker, Ref, RefType,
    Rooted, Store, Trap, Val, ValType as WtValType, V128,
};

use crate::dispatcher::{import_trampoline, GuestDispatch, StoreData};
use crate::handle::Tables;

/// A single-threaded [`HostEngine`] implementation backed by wasmtime's
/// core execution API.
///
/// The adapter deliberately does not touch wasmtime's Component Model
/// support — see the crate root and ADR-002 for the rationale.
pub struct WasmtimeCoreEngine {
    engine: Engine,
    // See the module-level comment for why store and tables live in
    // separate `RefCell`s.
    pub(crate) store: RefCell<Store<StoreData>>,
    // The `RefCell<Tables>` is `Box`ed so its address does not change
    // when the outer `WasmtimeCoreEngine` (or a container it lives
    // inside, e.g. `Runtime<WasmtimeCoreEngine>`) is moved on the stack
    // AFTER a trampoline captured a raw pointer to it via
    // [`TablesPtr`]. Without the indirection, a return-by-value or
    // destructuring move (`let (rt, inst) = make(); …`) after
    // `create_host_func_ext` invalidates the captured pointer and the
    // memory-mode canon-lower / stream.write / task.return trampolines
    // see garbage instead of the live handle tables. See the
    // [`TablesPtr`] safety commentary for the drop-order half of the
    // invariant.
    pub(crate) tables: Box<RefCell<Tables>>,
}

impl WasmtimeCoreEngine {
    /// Build a fresh engine with the default wasmtime `Config`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Compile`] if wasmtime rejects the config (this
    /// should not happen in practice, but the API is fallible so we
    /// surface it faithfully).
    pub fn new() -> Result<Self, Error> {
        let mut config = Config::new();
        // Explicit opt-in for the proposals we advertise in
        // [`engine_capabilities`]. Defaults are typically already
        // permissive but we set them here so the capability report and
        // the actual runtime behaviour cannot drift apart.
        config.wasm_multi_value(true);
        config.wasm_reference_types(true);
        config.wasm_bulk_memory(true);
        config.wasm_multi_memory(true);
        config.wasm_simd(true);
        config.wasm_tail_call(true);
        let engine = Engine::new(&config).map_err(|e| Error::Compile(e.to_string()))?;
        let store = Store::new(&engine, StoreData::default());
        Ok(Self {
            engine,
            store: RefCell::new(store),
            tables: Box::new(RefCell::new(Tables::new())),
        })
    }

    /// Install (or replace) the guest dispatcher used for function-import
    /// trampolines. Call once per adapter session, before invoking any
    /// module that declares function imports.
    ///
    /// # Errors
    ///
    /// Currently infallible, but kept `Result`-typed so a future revision
    /// can validate the export exists / has the right signature.
    pub fn install_guest_dispatch(&self, dispatch: GuestDispatch) -> Result<(), Error> {
        self.store.borrow_mut().data_mut().dispatch = Some(dispatch);
        Ok(())
    }
}

impl HostEngine for WasmtimeCoreEngine {
    // -------------------- Introspection --------------------

    fn engine_capabilities(&self) -> EngineCapabilities {
        // Reflect the `Config` we set in `new`, plus the features that
        // are inherent to wasmtime's cranelift backend but that we do
        // NOT enable via the crate's Cargo features (threads, gc,
        // exceptions, memory64, function-references).
        EngineCapabilities {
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
            tail_call: true,
            // ADR-015 D-3: wasmtime exposes a caller-mediated surface
            // through the [`WasmtimeCallerEngine`] view (see the module
            // docs and adapters/wasmtime-core/src/engine.rs:1048). That
            // is exactly the "per-invocation caller-mediated" wire the
            // async trampoline needs, so the outer engine advertises the
            // capability as available.
            caller_mediated_call: true,
            // wasmtime's Table::grow / Table::set are native embedder
            // APIs — no need for the ADR-016 proxy-export fallback.
            host_side_table_mutation: true,
        }
    }

    // -------------------- Modules --------------------

    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        let module =
            wasmtime::Module::new(&self.engine, bytes).map_err(|e| compile_error(&e))?;
        Ok(self.tables.borrow_mut().modules.insert(module))
    }

    // NOTE (stale-handle drift, review finding #3): the trait declares
    // `module_imports` / `module_exports` infallibly (`-> Vec<...>`),
    // so a stale handle has no `Err` channel to escape through. We
    // return an empty `Vec` — indistinguishable from a genuinely
    // import-less module — rather than panicking. Callers who need
    // to distinguish should validate the handle via `module.func_type_of`
    // (which cannot mistake an unknown handle for anything real) before
    // calling the introspection accessors, or use `release_module` and
    // observe the returned `InvalidHandle`.
    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.module(m) else {
            return Vec::new();
        };
        module
            .imports()
            .map(|i| {
                (
                    ImportKey {
                        module: i.module().into(),
                        name: i.name().into(),
                    },
                    external_type_from_wasmtime(i.ty()),
                )
            })
            .collect()
    }

    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.module(m) else {
            return Vec::new();
        };
        module
            .exports()
            .map(|e| (e.name().into(), external_type_from_wasmtime(e.ty())))
            .collect()
    }

    // -------------------- Resource release --------------------
    //
    // Override the trait's default `Err(InvalidHandle)` impls so
    // handles are actually reclaimed (review finding #2). Each is a
    // one-liner over the corresponding `HandleTable::remove`.

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        self.tables.borrow_mut().modules.remove(m).map(|_| ())
    }

    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        self.tables.borrow_mut().instances.remove(i).map(|_| ())
    }

    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        self.tables.borrow_mut().funcs.remove(f).map(|_| ())
    }

    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        self.tables.borrow_mut().memories.remove(m).map(|_| ())
    }

    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        self.tables.borrow_mut().tables.remove(t).map(|_| ())
    }

    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        self.tables.borrow_mut().globals.remove(g).map(|_| ())
    }

    // -------------------- Instances --------------------

    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        let module = self.tables.borrow().module(m)?;
        let mut store = self.store.borrow_mut();

        // Build a linker; define each import. We use `define` (as
        // opposed to `Linker::instantiate` with a name-based lookup)
        // so we can support unusual (module, name) pairs that the
        // guest may fabricate for its own linking scheme.
        let mut linker: Linker<StoreData> = Linker::new(&self.engine);
        for import in imports {
            let extern_ = {
                let tables = self.tables.borrow();
                build_extern(&mut store, &tables, import)?
            };
            linker
                .define(&*store, &import.key.module, &import.key.name, extern_)
                .map_err(|e| Error::Unlinkable(e.to_string()))?;
        }

        let instance = linker
            .instantiate(&mut *store, &module)
            .map_err(|e| instantiate_error(&e))?;
        // Release the store borrow before touching tables so nothing
        // holds both cells at once past this point.
        drop(store);
        Ok(self.tables.borrow_mut().instances.insert(instance))
    }

    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        let instance = self.tables.borrow().instance(i)?;
        let mut store = self.store.borrow_mut();
        let Some(func) = instance.get_func(&mut *store, name) else {
            return Ok(None);
        };
        drop(store);
        Ok(Some(self.tables.borrow_mut().funcs.insert(func)))
    }

    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        let instance = self.tables.borrow().instance(i)?;
        let mut store = self.store.borrow_mut();
        let Some(mem) = instance.get_memory(&mut *store, name) else {
            return Ok(None);
        };
        drop(store);
        Ok(Some(self.tables.borrow_mut().memories.insert(mem)))
    }

    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        let instance = self.tables.borrow().instance(i)?;
        let mut store = self.store.borrow_mut();
        let Some(t) = instance.get_table(&mut *store, name) else {
            return Ok(None);
        };
        drop(store);
        Ok(Some(self.tables.borrow_mut().tables.insert(t)))
    }

    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        let instance = self.tables.borrow().instance(i)?;
        let mut store = self.store.borrow_mut();
        let Some(g) = instance.get_global(&mut *store, name) else {
            return Ok(None);
        };
        drop(store);
        Ok(Some(self.tables.borrow_mut().globals.insert(g)))
    }

    // -------------------- Functions --------------------

    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Infallible in the trait. On a stale handle we return an
        // empty `FuncType` rather than panic (review finding #3);
        // downstream callers that check the type before calling will
        // fail on the empty signature and route through a real error
        // path instead of aborting the host.
        let Ok(func) = self.tables.borrow().func(f) else {
            return FuncType {
                params: Vec::new(),
                results: Vec::new(),
            };
        };
        let store = self.store.borrow();
        let ty = func.ty(&*store);
        func_type_from_wasmtime(&ty)
    }

    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        let func = self.tables.borrow().func(f)?;
        let mut store = self.store.borrow_mut();

        // Resolve FuncRef handles and allocate ExternRef host data for
        // the argument list before we hand it to wasmtime. Doing this
        // up front lets `call` return a clean `InvalidHandle` for
        // stale funcref args and avoids partial-argument state on
        // ExternRef allocation failure.
        let mut wt_args = Vec::with_capacity(args.len());
        {
            let tables = self.tables.borrow();
            for a in args {
                wt_args.push(value_to_wasmtime(&mut store, &tables, *a)?);
            }
        }

        // Seed the results buffer with a `Val` whose type matches each
        // declared result (review finding #9). Prior to this fix we
        // seeded every slot with `Val::I32(0)`, which made wasmtime
        // reject any function whose return type wasn't i32 before the
        // guest ever ran.
        let ty = func.ty(&*store);
        let mut wt_results: Vec<Val> = ty
            .results()
            .map(|t| Val::default_for_ty(&t).unwrap_or(Val::I32(0)))
            .collect();

        match func.call(&mut *store, &wt_args, &mut wt_results) {
            Ok(()) => {
                let mut tables = self.tables.borrow_mut();
                wt_results
                    .into_iter()
                    .map(|v| value_from_wasmtime(&store, &mut tables, v))
                    .collect()
            }
            Err(e) => Err(runtime_error(&e)),
        }
    }

    // -------------------- Memory --------------------

    fn memory_type_of(&self, m: MemoryHandle) -> MemoryType {
        // Infallible in the trait; return a zero-sized default on a
        // stale handle rather than panic (review finding #3).
        let Ok(mem) = self.tables.borrow().memory(m) else {
            return MemoryType {
                min_pages: 0,
                max_pages: None,
                shared: false,
                is64: false,
            };
        };
        let store = self.store.borrow();
        let ty = mem.ty(&*store);
        MemoryType {
            min_pages: ty.minimum(),
            max_pages: ty.maximum(),
            shared: ty.is_shared(),
            is64: ty.is_64(),
        }
    }

    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        // Infallible in the trait; return 0 on a stale handle (review
        // finding #3). A zero-page memory is impossible in practice
        // — every real memory has at least the module's declared
        // minimum — so callers can treat 0 as "unknown".
        let Ok(mem) = self.tables.borrow().memory(m) else {
            return 0;
        };
        let store = self.store.borrow();
        mem.size(&*store)
    }

    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        let mem = self.tables.borrow().memory(m)?;
        let mut store = self.store.borrow_mut();
        mem.grow(&mut *store, delta_pages)
            .map_err(|e| Error::Io(e.to_string()))
    }

    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let mem = self.tables.borrow().memory(m)?;
        let store = self.store.borrow();
        let data = mem.data(&*store);
        let (off, len) = usize_range(offset, length, data.len())?;
        Ok(data[off..off + len].to_vec())
    }

    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let mem = self.tables.borrow().memory(m)?;
        let mut store = self.store.borrow_mut();
        let data = mem.data_mut(&mut *store);
        let len = bytes.len();
        let (off, _) = usize_range(offset, len as u64, data.len())?;
        data[off..off + len].copy_from_slice(bytes);
        Ok(())
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        read_bytes::<1>(self, m, offset).map(|b| b[0])
    }

    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        read_bytes::<2>(self, m, offset).map(u16::from_le_bytes)
    }

    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        read_bytes::<4>(self, m, offset).map(u32::from_le_bytes)
    }

    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        read_bytes::<8>(self, m, offset).map(u64::from_le_bytes)
    }

    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        read_bytes::<4>(self, m, offset).map(f32::from_le_bytes)
    }

    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        read_bytes::<8>(self, m, offset).map(f64::from_le_bytes)
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        self.memory_write(m, offset, &[v])
    }

    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    // -------------------- Tables --------------------

    fn table_type_of(&self, t: TableHandle) -> TableType {
        // Infallible in the trait; return a degenerate default on a
        // stale handle rather than panic (review finding #3).
        let Ok(table) = self.tables.borrow().table(t) else {
            return TableType {
                element: ValType::FuncRef,
                min: 0,
                max: None,
            };
        };
        let store = self.store.borrow();
        let ty = table.ty(&*store);
        TableType {
            element: valtype_from_reftype(ty.element()),
            min: u32_saturating(ty.minimum()),
            max: ty.maximum().map(u32_saturating),
        }
    }

    fn table_size(&self, t: TableHandle) -> u32 {
        // Infallible in the trait; return 0 on a stale handle (review
        // finding #3).
        let Ok(table) = self.tables.borrow().table(t) else {
            return 0;
        };
        let store = self.store.borrow();
        u32_saturating(table.size(&*store))
    }

    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        let table = self.tables.borrow().table(t)?;
        let mut store = self.store.borrow_mut();
        let ref_ = {
            let tables = self.tables.borrow();
            value_to_ref(&mut store, &tables, init)?
        };
        let prev = table
            .grow(&mut *store, u64::from(delta), ref_)
            .map_err(|e| Error::Io(e.to_string()))?;
        Ok(u32_saturating(prev))
    }

    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        let table = self.tables.borrow().table(t)?;
        let mut store = self.store.borrow_mut();
        let ref_ = table
            .get(&mut *store, u64::from(index))
            .ok_or(Error::Trap(TrapCode::TableOutOfBounds))?;
        let mut tables = self.tables.borrow_mut();
        ref_from_wasmtime(&store, &mut tables, &ref_)
    }

    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        let table = self.tables.borrow().table(t)?;
        let mut store = self.store.borrow_mut();
        let ref_ = {
            let tables = self.tables.borrow();
            value_to_ref(&mut store, &tables, v)?
        };
        table
            .set(&mut *store, u64::from(index), ref_)
            .map_err(|_| Error::Trap(TrapCode::TableOutOfBounds))
    }

    // -------------------- Globals --------------------

    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        // Infallible in the trait; return an immutable-i32 default on
        // a stale handle rather than panic (review finding #3).
        let Ok(global) = self.tables.borrow().global(g) else {
            return GlobalType {
                content: ValType::I32,
                mutable: false,
            };
        };
        let store = self.store.borrow();
        let ty = global.ty(&*store);
        GlobalType {
            content: valtype_from_wasmtime(ty.content()),
            mutable: matches!(ty.mutability(), wasmtime::Mutability::Var),
        }
    }

    fn global_get(&self, g: GlobalHandle) -> Value {
        // Infallible in the trait; return `Value::I32(0)` on a stale
        // handle rather than panic (review finding #3). Value read
        // failures (e.g. an externref that lost its host-data
        // downcast) also collapse to `Value::I32(0)` since we cannot
        // return an `Err`.
        let Ok(global) = self.tables.borrow().global(g) else {
            return Value::I32(0);
        };
        let mut store = self.store.borrow_mut();
        let v = global.get(&mut *store);
        let mut tables = self.tables.borrow_mut();
        value_from_wasmtime(&store, &mut tables, v).unwrap_or(Value::I32(0))
    }

    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        let global = self.tables.borrow().global(g)?;
        let mut store = self.store.borrow_mut();
        let wv = {
            let tables = self.tables.borrow();
            value_to_wasmtime(&mut store, &tables, v)?
        };
        global
            .set(&mut *store, wv)
            .map_err(|e| Error::Invalid(e.to_string()))
    }

    fn create_host_func(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // Materialize a wasmtime::Func::new whose body is a trampoline
        // that lifts args to wasmcm `Value`, fires the callback, and
        // lowers results back. Every argument/result crosses through
        // the same `value_from_wasmtime` / `value_to_wasmtime` helpers
        // the reference `call` path uses; no fastpath is worth having
        // here — this func fires exactly once per import call and any
        // cost is dwarfed by the callback body itself.
        let mut store = self.store.borrow_mut();
        let wt_ty = func_type_to_wasmtime(store.engine(), &ty);
        let ty_owned = ty.clone();
        // wasmtime's Func::new closure needs 'static + Fn + Send + Sync.
        // The HostFuncCallback Arc is 'static + Send + Sync already; we
        // move a fresh Arc clone in. `Arc::clone` is a refcount bump —
        // no shared state contention on the hot path.
        let cb_captured = callback;
        let func = wasmtime::Func::new(
            &mut *store,
            wt_ty,
            move |caller, args, results| {
                host_callback_trampoline(caller, &ty_owned, &cb_captured, args, results)
            },
        );
        drop(store);
        Ok(self.tables.borrow_mut().funcs.insert(func))
    }

    fn create_host_func_ext(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        // Widened counterpart of `create_host_func`: the trampoline
        // builds a per-call `WasmtimeCallerEngine` that wraps the
        // wasmtime `Caller` + a raw pointer back to the outer engine's
        // handle tables, and hands it to the closure as
        // `&dyn HostEngine`. Only the memory read/write and `call`
        // arms are wired — the callback body only reaches for those
        // methods (holdout-3 memory-mode lift/lower + `cabi_realloc`).
        // Every other trait method surfaces `UnsupportedFeature` so a
        // stray call from a future callback fails cleanly rather than
        // silently mis-behaving.
        //
        // # Safety
        //
        // The closure captures `TablesPtr` — a raw pointer to the
        // `RefCell<Tables>` that lives on the HEAP inside
        // `self.tables` (a `Box<RefCell<Tables>>`). Soundness relies
        // on three invariants:
        //
        // 1. The closure only runs while the `wasmtime::Func` it
        //    powers is alive. That `Func` is stored inside
        //    `self.store` (as any host func is, in wasmtime); dropping
        //    the outer `WasmtimeCoreEngine` drops its fields in
        //    declaration order — `engine`, then `store`, then
        //    `tables`. So `tables` is still alive when `store` drops,
        //    which is when the last `Func` closure drops.
        // 2. The `Box` indirection keeps the pointed-at
        //    `RefCell<Tables>` at a stable heap address even when the
        //    outer struct (or an enclosing container such as
        //    `Runtime<WasmtimeCoreEngine>`) is later moved on the
        //    stack. Without the `Box`, a return-by-value that follows
        //    trampoline synthesis would leave the captured pointer
        //    dangling — the exact failure mode surfaced by the
        //    m12c async-lift yielding fixture and repaired by
        //    heap-allocating `tables`.
        // 3. `RefCell<Tables>` enforces aliasing dynamically; the
        //    trampoline only ever `.borrow()`s or `.borrow_mut()`s
        //    briefly, and the outer engine's tables cell is
        //    deliberately *separate* from its `store` cell (see the
        //    module-level "Interior mutability" doc) so wasmtime's
        //    outer `&mut Store` borrow does not block table access.
        let mut store = self.store.borrow_mut();
        let wt_ty = func_type_to_wasmtime(store.engine(), &ty);
        let ty_owned = ty.clone();
        let cb_captured = callback;
        // SAFETY: `NonNull::from(self.tables.as_ref())` names the
        // `RefCell<Tables>` LIVING ON THE HEAP inside `self.tables`
        // (a `Box<RefCell<Tables>>`) — so the pointer stays valid
        // even if `self` (or an enclosing `Runtime`) is later moved on
        // the stack. The pointer is non-null and well-aligned by the
        // Box invariant. See the doc comment above for the drop-order
        // half of the invariant.
        let tables_ptr = TablesPtr(NonNull::from(self.tables.as_ref()));
        let func = wasmtime::Func::new(
            &mut *store,
            wt_ty,
            move |caller, args, results| {
                host_callback_ext_trampoline(
                    caller,
                    tables_ptr,
                    &ty_owned,
                    &cb_captured,
                    args,
                    results,
                )
            },
        );
        drop(store);
        Ok(self.tables.borrow_mut().funcs.insert(func))
    }

    fn create_host_func_async(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        // Async variant (M12e-beta.3): engine-side dispatch is
        // identical to `create_host_func_ext` — same trampoline body
        // (`host_callback_ext_trampoline`) since the widened surface
        // is byte-identical (`Fn(&dyn HostEngine, &[Value]) -> ...`);
        // the async-vs-ext distinction lives on the runtime side,
        // which puts the callback-firing dispatch closure into the
        // async slot rather than the memory-mode-marshalling one.
        //
        // The same safety commentary as `create_host_func_ext`
        // applies to the captured `tables_ptr` — see there for the
        // invariants.
        let mut store = self.store.borrow_mut();
        let wt_ty = func_type_to_wasmtime(store.engine(), &ty);
        let ty_owned = ty.clone();
        let cb_captured: HostFuncCallbackExt = callback;
        // SAFETY: same as `create_host_func_ext` — Box-backed
        // `RefCell<Tables>` gives a stable heap address across moves.
        let tables_ptr = TablesPtr(NonNull::from(self.tables.as_ref()));
        let func = wasmtime::Func::new(
            &mut *store,
            wt_ty,
            move |caller, args, results| {
                host_callback_ext_trampoline(
                    caller,
                    tables_ptr,
                    &ty_owned,
                    &cb_captured,
                    args,
                    results,
                )
            },
        );
        drop(store);
        Ok(self.tables.borrow_mut().funcs.insert(func))
    }
}

/// `Send + Sync` wrapper around a raw pointer to the outer engine's
/// [`RefCell<Tables>`]. Captured by `create_host_func_ext` trampolines
/// so they can resolve `wasmcm` handles against the shared tables from
/// inside a `wasmtime::Func::new` closure (which requires
/// `Send + Sync + 'static`).
///
/// The pointee lives inside a [`Box`] on
/// [`WasmtimeCoreEngine::tables`], so its address is stable across
/// moves of the enclosing engine or `Runtime`. See
/// [`WasmtimeCoreEngine::create_host_func_ext`] for the full
/// soundness argument.
#[derive(Copy, Clone)]
struct TablesPtr(NonNull<RefCell<Tables>>);

// The workspace denies `unsafe_code`; this whole crate contains
// exactly one carefully-scoped exception — the raw-pointer smuggling
// that lets a `wasmtime::Func::new` closure (bound `Send + Sync +
// 'static`) reach the outer engine's `RefCell<Tables>` without a
// full `Arc<Mutex<...>>` refactor. See the safety commentary on
// [`TablesPtr`] and [`WasmtimeCoreEngine::create_host_func_ext`] for
// the reasoning.
#[allow(unsafe_code)]
mod tables_ptr_impls {
    use super::{RefCell, Tables, TablesPtr};

    // SAFETY: the pointee is never handed to another thread — the
    // outer engine is `!Send` — but wasmtime's `Func::new` closure
    // bound insists on `Send + Sync`.  The wrapper is only ever
    // dereferenced on the same thread that owns the engine (the
    // trampoline fires inside `Func::call`, which runs on the
    // caller's thread).
    unsafe impl Send for TablesPtr {}
    // SAFETY: same rationale as `Send`; the pointer is not truly
    // `Sync`, but the aliasing guarantee is preserved by the
    // `RefCell` it points to — every access goes through `.borrow()`
    // / `.borrow_mut()`.
    unsafe impl Sync for TablesPtr {}

    impl TablesPtr {
        /// # Safety
        ///
        /// The caller must only invoke this from a trampoline whose
        /// parent `WasmtimeCoreEngine` is still alive (see the
        /// invariants on
        /// [`super::WasmtimeCoreEngine::create_host_func_ext`]).
        pub(super) unsafe fn as_ref(&self) -> &RefCell<Tables> {
            // SAFETY: contract above.
            unsafe { self.0.as_ref() }
        }
    }
}

/// Trampoline body for a [`WasmtimeCoreEngine::create_host_func`]
/// synthesized func. Lifts wasmtime `Val` args into wasmcm `Value`s,
/// fires the closure, and lowers results back. Any error from the
/// closure or conversions surfaces as a wasmtime trap whose message
/// preserves the wasmcm error's `Display`.
fn host_callback_trampoline(
    mut caller: wasmtime::Caller<'_, StoreData>,
    ty: &FuncType,
    callback: &HostFuncCallback,
    args: &[Val],
    results: &mut [Val],
) -> Result<(), wasmtime::Error> {
    // Lift args. We don't have direct access to the engine's tables
    // cell here (Caller doesn't expose it), but for the numeric arms
    // (I32/I64/F32/F64/V128) the conversion is table-free. FuncRef /
    // ExternRef in a host-callback synthesized func would require
    // engine-wide tables access — surface a clean trap rather than
    // silently mishandle.
    let mut wasmcm_args: Vec<Value> = Vec::with_capacity(args.len());
    for a in args {
        wasmcm_args.push(match *a {
            Val::I32(x) => Value::I32(x),
            Val::I64(x) => Value::I64(x),
            Val::F32(bits) => Value::F32(f32::from_bits(bits)),
            Val::F64(bits) => Value::F64(f64::from_bits(bits)),
            Val::V128(x) => Value::V128(x.as_u128()),
            _ => {
                return Err(wasmtime::Error::msg(
                    "wasmcm host-callback: reference-typed args are not supported \
                     inside a synthesized func trampoline",
                ));
            }
        });
    }
    let outcome = callback(&wasmcm_args).map_err(|e| wasmtime::Error::msg(e.to_string()))?;
    if outcome.len() != ty.results.len() {
        return Err(wasmtime::Error::msg(format!(
            "wasmcm host-callback: expected {} results, got {}",
            ty.results.len(),
            outcome.len(),
        )));
    }
    for (i, (dst, v)) in results.iter_mut().zip(outcome).enumerate() {
        *dst = match v {
            Value::I32(x) => Val::I32(x),
            Value::I64(x) => Val::I64(x),
            Value::F32(x) => Val::F32(x.to_bits()),
            Value::F64(x) => Val::F64(x.to_bits()),
            Value::V128(x) => Val::V128(V128::from(x)),
            _ => {
                return Err(wasmtime::Error::msg(format!(
                    "wasmcm host-callback: reference-typed result at index {i} \
                     is not supported inside a synthesized func trampoline"
                )));
            }
        };
    }
    // `caller` unused today — future revisions that need to read guest
    // memory (e.g. for aggregate lifts inside the callback) will reach
    // through it. Suppress the unused warning explicitly.
    let _ = &mut caller;
    Ok(())
}

/// Trampoline body for [`WasmtimeCoreEngine::create_host_func_ext`].
///
/// Same lift-args / fire-callback / lower-results shape as
/// [`host_callback_trampoline`], but wraps the wasmtime [`Caller`] + a
/// pointer to the outer engine's tables in a per-call
/// [`WasmtimeCallerEngine`] and passes it as `&dyn HostEngine` to the
/// widened closure.  The engine view exposes the memory / call surface
/// the memory-mode canon-lower lift/lower helpers need — `memory_read`,
/// `memory_write`, `memory_read_u*` / `memory_write_u*`, `call` (for
/// `cabi_realloc`).  Trait methods outside that set surface a clean
/// `UnsupportedFeature` error rather than silently misbehaving.
fn host_callback_ext_trampoline(
    mut caller: wasmtime::Caller<'_, StoreData>,
    tables_ptr: TablesPtr,
    ty: &FuncType,
    callback: &HostFuncCallbackExt,
    args: &[Val],
    results: &mut [Val],
) -> Result<(), wasmtime::Error> {
    let mut wasmcm_args: Vec<Value> = Vec::with_capacity(args.len());
    for a in args {
        wasmcm_args.push(match *a {
            Val::I32(x) => Value::I32(x),
            Val::I64(x) => Value::I64(x),
            Val::F32(bits) => Value::F32(f32::from_bits(bits)),
            Val::F64(bits) => Value::F64(f64::from_bits(bits)),
            Val::V128(x) => Value::V128(x.as_u128()),
            _ => {
                return Err(wasmtime::Error::msg(
                    "wasmcm host-callback (ext): reference-typed args are not supported \
                     inside a synthesized func trampoline",
                ));
            }
        });
    }
    let outcome = {
        let mut wrapper = WasmtimeCallerEngine {
            caller: RefCell::new(&mut caller),
            tables: tables_ptr,
        };
        let engine_dyn: &dyn HostEngine = &mut wrapper;
        callback(engine_dyn, &wasmcm_args)
    };
    let outcome = outcome.map_err(|e| wasmtime::Error::msg(e.to_string()))?;
    if outcome.len() != ty.results.len() {
        return Err(wasmtime::Error::msg(format!(
            "wasmcm host-callback (ext): expected {} results, got {}",
            ty.results.len(),
            outcome.len(),
        )));
    }
    for (i, (dst, v)) in results.iter_mut().zip(outcome).enumerate() {
        *dst = match v {
            Value::I32(x) => Val::I32(x),
            Value::I64(x) => Val::I64(x),
            Value::F32(x) => Val::F32(x.to_bits()),
            Value::F64(x) => Val::F64(x.to_bits()),
            Value::V128(x) => Val::V128(V128::from(x)),
            _ => {
                return Err(wasmtime::Error::msg(format!(
                    "wasmcm host-callback (ext): reference-typed result at index {i} \
                     is not supported inside a synthesized func trampoline"
                )));
            }
        };
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Per-call [`HostEngine`] view for the widened `create_host_func_ext`
// trampoline. Lives on the trampoline's stack; the callback closure
// receives `&dyn HostEngine` and hands it down to the memory-mode
// canon-lower helpers (which call `memory_read` / `memory_write` /
// `call` on it).
// -----------------------------------------------------------------------------

/// A `HostEngine` view over an in-flight wasmtime [`Caller`].
///
/// Exposes exactly the surface the holdout-3 memory-mode canon-lower
/// callback body reaches for: memory read/write plus `call` (used to
/// drive `cabi_realloc`).  Every other trait method returns
/// [`Error::UnsupportedFeature`] with a diagnostic that names the
/// method — future callbacks that reach for a wider surface will fail
/// loudly against a specific missing arm rather than silently returning
/// a bogus value.
///
/// # Interior mutability
///
/// The wrapper stores the caller behind a [`RefCell`] because every
/// [`HostEngine`] method takes `&self`, and both `Memory::write` and
/// `Func::call` want `impl AsContextMut`.  The trampoline is the sole
/// borrower — no re-entrance path exists through this wrapper (the
/// callback body does not synthesize further ext-callbacks), so the
/// runtime borrow-check is strictly a defence-in-depth: any accidental
/// double-borrow surfaces as `BorrowMutError`, not undefined behaviour.
struct WasmtimeCallerEngine<'trampoline, 'caller> {
    caller: RefCell<&'trampoline mut wasmtime::Caller<'caller, StoreData>>,
    tables: TablesPtr,
}

impl WasmtimeCallerEngine<'_, '_> {
    /// Borrow the outer engine's tables via the raw pointer captured
    /// at trampoline construction.  See [`TablesPtr::as_ref`] for the
    /// soundness contract; the wrapper's lifetime is entirely
    /// contained inside a single `Func::new` closure invocation, which
    /// itself cannot outlive the tables (they are dropped after the
    /// store).
    #[allow(unsafe_code)]
    fn tables(&self) -> &RefCell<Tables> {
        // SAFETY: contract on `TablesPtr::as_ref` — the parent engine
        // is alive for the whole trampoline call.
        unsafe { self.tables.as_ref() }
    }

    /// Helper: format the "unsupported" diagnostic once so every
    /// stub method reads the same.
    fn unsupported(method: &'static str) -> Error {
        Error::UnsupportedFeature(format!(
            "wasmcm-adapter-wasmtime-core: HostEngine::{method} is not reachable through \
             the per-call ext-callback engine view (only memory read/write and `call` \
             are wired — see WasmtimeCallerEngine)"
        ))
    }
}

impl HostEngine for WasmtimeCallerEngine<'_, '_> {
    // ---- Introspection --------------------------------------------------

    fn engine_capabilities(&self) -> EngineCapabilities {
        // Mirror the outer engine's capability set; the caller is
        // executing inside the same wasmtime `Engine` config.
        EngineCapabilities {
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
            tail_call: true,
            // ADR-015 D-3: this view IS the caller-mediated surface
            // — its `call` method uses `caller.as_context_mut()` rather
            // than a fresh store borrow, so re-entering the engine from
            // inside a callback is exactly what the view exists for.
            caller_mediated_call: true,
            // Same rationale as the outer engine — wasmtime's native
            // Table::grow / Table::set satisfy ADR-014 directly.
            host_side_table_mutation: true,
        }
    }

    // ---- Modules (unreachable through this view) ------------------------

    fn compile(&self, _bytes: &[u8]) -> Result<ModuleHandle, Error> {
        Err(Self::unsupported("compile"))
    }
    fn module_imports(&self, _m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        Vec::new()
    }
    fn module_exports(&self, _m: ModuleHandle) -> Vec<(String, ExternalType)> {
        Vec::new()
    }

    // ---- Instances (unreachable through this view) ----------------------

    fn instantiate(
        &self,
        _m: ModuleHandle,
        _imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        Err(Self::unsupported("instantiate"))
    }

    fn instance_export_func(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        Err(Self::unsupported("instance_export_func"))
    }

    fn instance_export_memory(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        Err(Self::unsupported("instance_export_memory"))
    }

    fn instance_export_table(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        Err(Self::unsupported("instance_export_table"))
    }

    fn instance_export_global(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        Err(Self::unsupported("instance_export_global"))
    }

    // ---- Functions ------------------------------------------------------

    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Best-effort: if the handle resolves, hand back its real
        // signature; on a stale handle degrade the same way the outer
        // engine does (empty type, see the docs on `WasmtimeCoreEngine::func_type_of`).
        let Ok(func) = self.tables().borrow().func(f) else {
            return FuncType {
                params: Vec::new(),
                results: Vec::new(),
            };
        };
        let ctx = self.caller.borrow();
        let ty = func.ty(ctx.as_context());
        func_type_from_wasmtime(&ty)
    }

    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        let func = self.tables().borrow().func(f)?;
        // Convert wasmcm args -> wasmtime Val. Only numeric arms are
        // supported here; reference-typed args from inside an ext
        // callback aren't reachable through the runtime today (the
        // canon-lower helpers only invoke `cabi_realloc(i32,i32,i32,i32)
        // -> i32`).
        let mut wt_args: Vec<Val> = Vec::with_capacity(args.len());
        for a in args {
            wt_args.push(match *a {
                Value::I32(x) => Val::I32(x),
                Value::I64(x) => Val::I64(x),
                Value::F32(x) => Val::F32(x.to_bits()),
                Value::F64(x) => Val::F64(x.to_bits()),
                Value::V128(x) => Val::V128(V128::from(x)),
                Value::FuncRef(_) | Value::ExternRef(_) => {
                    return Err(Error::UnsupportedFeature(
                        "wasmcm-adapter-wasmtime-core: reference-typed args are not \
                         supported in ext-callback `call` (only numeric wire kinds)"
                            .into(),
                    ));
                }
            });
        }
        let mut caller = self.caller.borrow_mut();
        let ty = func.ty(caller.as_context());
        let mut wt_results: Vec<Val> = ty
            .results()
            .map(|t| Val::default_for_ty(&t).unwrap_or(Val::I32(0)))
            .collect();
        match func.call(caller.as_context_mut(), &wt_args, &mut wt_results) {
            Ok(()) => wt_results
                .into_iter()
                .map(|v| match v {
                    Val::I32(x) => Ok(Value::I32(x)),
                    Val::I64(x) => Ok(Value::I64(x)),
                    Val::F32(bits) => Ok(Value::F32(f32::from_bits(bits))),
                    Val::F64(bits) => Ok(Value::F64(f64::from_bits(bits))),
                    Val::V128(x) => Ok(Value::V128(x.as_u128())),
                    Val::FuncRef(_)
                    | Val::ExternRef(_)
                    | Val::AnyRef(_)
                    | Val::ExnRef(_)
                    | Val::ContRef(_) => Err(Error::UnsupportedFeature(
                        "wasmcm-adapter-wasmtime-core: reference-typed results are not \
                         supported in ext-callback `call` (only numeric wire kinds)"
                            .into(),
                    )),
                })
                .collect(),
            Err(e) => Err(runtime_error(&e)),
        }
    }

    fn create_host_func(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func"))
    }

    fn create_host_func_ext(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func_ext"))
    }

    fn create_host_func_async(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func_async"))
    }

    // ---- Memory ---------------------------------------------------------

    fn memory_type_of(&self, m: MemoryHandle) -> MemoryType {
        let Ok(mem) = self.tables().borrow().memory(m) else {
            return MemoryType {
                min_pages: 0,
                max_pages: None,
                shared: false,
                is64: false,
            };
        };
        let ctx = self.caller.borrow();
        let ty = mem.ty(ctx.as_context());
        MemoryType {
            min_pages: ty.minimum(),
            max_pages: ty.maximum(),
            shared: ty.is_shared(),
            is64: ty.is_64(),
        }
    }

    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        let Ok(mem) = self.tables().borrow().memory(m) else {
            return 0;
        };
        let ctx = self.caller.borrow();
        mem.size(ctx.as_context())
    }

    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        let mem = self.tables().borrow().memory(m)?;
        let mut caller = self.caller.borrow_mut();
        mem.grow(caller.as_context_mut(), delta_pages)
            .map_err(|e| Error::Io(e.to_string()))
    }

    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let mem = self.tables().borrow().memory(m)?;
        let ctx = self.caller.borrow();
        let off = usize::try_from(offset).map_err(|_| Error::Io("offset exceeds usize".into()))?;
        let len = usize::try_from(length).map_err(|_| Error::Io("length exceeds usize".into()))?;
        let mut buf = vec![0u8; len];
        mem.read(ctx.as_context(), off, &mut buf)
            .map_err(|e| Error::Io(e.to_string()))?;
        Ok(buf)
    }

    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let mem = self.tables().borrow().memory(m)?;
        let mut caller = self.caller.borrow_mut();
        let off = usize::try_from(offset).map_err(|_| Error::Io("offset exceeds usize".into()))?;
        mem.write(caller.as_context_mut(), off, bytes)
            .map_err(|e| Error::Io(e.to_string()))
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        let bytes = self.memory_read(m, offset, 1)?;
        Ok(bytes[0])
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let bytes = self.memory_read(m, offset, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let bytes = self.memory_read(m, offset, 4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let b = self.memory_read(m, offset, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        let bytes = self.memory_read(m, offset, 4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        let b = self.memory_read(m, offset, 8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        self.memory_write(m, offset, &[v])
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }

    // ---- Tables (unreachable through this view) -------------------------

    fn table_type_of(&self, _t: TableHandle) -> TableType {
        TableType {
            element: ValType::FuncRef,
            min: 0,
            max: None,
        }
    }
    fn table_size(&self, _t: TableHandle) -> u32 {
        0
    }
    fn table_grow(&self, _t: TableHandle, _delta: u32, _init: Value) -> Result<u32, Error> {
        Err(Self::unsupported("table_grow"))
    }
    fn table_get(&self, _t: TableHandle, _index: u32) -> Result<Value, Error> {
        Err(Self::unsupported("table_get"))
    }
    fn table_set(&self, _t: TableHandle, _index: u32, _v: Value) -> Result<(), Error> {
        Err(Self::unsupported("table_set"))
    }

    // ---- Globals (unreachable through this view) ------------------------

    fn global_type_of(&self, _g: GlobalHandle) -> GlobalType {
        GlobalType {
            content: ValType::I32,
            mutable: false,
        }
    }
    fn global_get(&self, _g: GlobalHandle) -> Value {
        Value::I32(0)
    }
    fn global_set(&self, _g: GlobalHandle, _v: Value) -> Result<(), Error> {
        Err(Self::unsupported("global_set"))
    }
}

// -----------------------------------------------------------------------------
// wasmtime <-> wasmcm-host-api conversions.
// -----------------------------------------------------------------------------

fn valtype_from_wasmtime(t: &WtValType) -> ValType {
    match t {
        WtValType::I32 => ValType::I32,
        WtValType::I64 => ValType::I64,
        WtValType::F32 => ValType::F32,
        WtValType::F64 => ValType::F64,
        WtValType::V128 => ValType::V128,
        WtValType::Ref(r) => valtype_from_reftype(r),
    }
}

fn valtype_from_reftype(r: &RefType) -> ValType {
    // The core WIT distinguishes only two reference kinds; downcast the
    // rich wasmtime heap-type hierarchy into that shape by walking the
    // funcref vs everything-else sides. GC-only heap types collapse to
    // externref: they are not part of the WIT surface and any
    // reference-typed value that reaches the boundary will already have
    // been checked by the guest CM runtime.
    match r.heap_type() {
        HeapType::Func | HeapType::NoFunc | HeapType::ConcreteFunc(_) => ValType::FuncRef,
        _ => ValType::ExternRef,
    }
}

fn valtype_to_wasmtime(t: ValType) -> WtValType {
    match t {
        ValType::I32 => WtValType::I32,
        ValType::I64 => WtValType::I64,
        ValType::F32 => WtValType::F32,
        ValType::F64 => WtValType::F64,
        ValType::V128 => WtValType::V128,
        ValType::FuncRef => WtValType::Ref(RefType::FUNCREF),
        ValType::ExternRef => WtValType::Ref(RefType::EXTERNREF),
    }
}

fn func_type_from_wasmtime(ty: &wasmtime::FuncType) -> FuncType {
    FuncType {
        params: ty.params().map(|t| valtype_from_wasmtime(&t)).collect(),
        results: ty.results().map(|t| valtype_from_wasmtime(&t)).collect(),
    }
}

fn func_type_to_wasmtime(engine: &Engine, ty: &FuncType) -> wasmtime::FuncType {
    wasmtime::FuncType::new(
        engine,
        ty.params.iter().copied().map(valtype_to_wasmtime),
        ty.results.iter().copied().map(valtype_to_wasmtime),
    )
}

fn external_type_from_wasmtime(ty: ExternType) -> ExternalType {
    match ty {
        ExternType::Func(f) => ExternalType::Func(func_type_from_wasmtime(&f)),
        ExternType::Memory(m) => ExternalType::Memory(MemoryType {
            min_pages: m.minimum(),
            max_pages: m.maximum(),
            shared: m.is_shared(),
            is64: m.is_64(),
        }),
        ExternType::Table(t) => ExternalType::Table(TableType {
            element: valtype_from_reftype(t.element()),
            min: u32_saturating(t.minimum()),
            max: t.maximum().map(u32_saturating),
        }),
        ExternType::Global(g) => ExternalType::Global(GlobalType {
            content: valtype_from_wasmtime(g.content()),
            mutable: matches!(g.mutability(), wasmtime::Mutability::Var),
        }),
        // TagType lands with the exceptions proposal, which is off. Any
        // module that carries a tag import would have failed to compile
        // above. Report as a synthetic func type to avoid panicking on
        // an off-by-default proposal.
        ExternType::Tag(_) => ExternalType::Func(FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }),
    }
}

/// Convert a wasmcm `Value` to the wasmtime `Val` representation.
///
/// Takes `&mut Store` because `ExternRef::new` allocates on the
/// wasmtime GC heap. Callers that only produce numeric / funcref
/// values still pay the cost of the store borrow, but that is the
/// price of a single conversion helper.
fn value_to_wasmtime(
    store: &mut Store<StoreData>,
    tables: &Tables,
    v: Value,
) -> Result<Val, Error> {
    match v {
        Value::I32(x) => Ok(Val::I32(x)),
        Value::I64(x) => Ok(Val::I64(x)),
        Value::F32(x) => Ok(Val::F32(x.to_bits())),
        Value::F64(x) => Ok(Val::F64(x.to_bits())),
        Value::V128(x) => Ok(Val::V128(V128::from(x))),
        Value::FuncRef(None) => Ok(Val::FuncRef(None)),
        Value::FuncRef(Some(h)) => Ok(Val::FuncRef(Some(tables.func(h)?))),
        Value::ExternRef(None) => Ok(Val::ExternRef(None)),
        // We wrap the guest-supplied `u64` id verbatim in wasmtime's
        // externref payload. On the way back out, `value_from_wasmtime`
        // downcasts to `u64` and returns the id unchanged. See M2
        // wasmtime-core review finding #5.
        Value::ExternRef(Some(id)) => {
            let ext = ExternRef::new(store, id)
                .map_err(|e| Error::Io(e.to_string()))?;
            Ok(Val::ExternRef(Some(ext)))
        }
    }
}

/// Convert a wasmtime `Val` to the wasmcm `Value` representation.
///
/// Takes `&Store` because `ExternRef::data` downcasting requires a
/// store context to resolve the GC pointer.
fn value_from_wasmtime(
    store: &Store<StoreData>,
    tables: &mut Tables,
    v: Val,
) -> Result<Value, Error> {
    match v {
        Val::I32(x) => Ok(Value::I32(x)),
        Val::I64(x) => Ok(Value::I64(x)),
        Val::F32(bits) => Ok(Value::F32(f32::from_bits(bits))),
        Val::F64(bits) => Ok(Value::F64(f64::from_bits(bits))),
        Val::V128(x) => Ok(Value::V128(x.as_u128())),
        Val::FuncRef(None) => Ok(Value::FuncRef(None)),
        Val::FuncRef(Some(f)) => {
            let h = tables.funcs.insert(f);
            Ok(Value::FuncRef(Some(h)))
        }
        Val::ExternRef(None) => Ok(Value::ExternRef(None)),
        Val::ExternRef(Some(ext)) => Ok(Value::ExternRef(externref_extract_id(&ext, store))),
        // AnyRef / ExnRef / ContRef are not part of the WIT `value`
        // variant. We surface them as UnsupportedFeature so a caller
        // sees a clean error rather than silently receiving a null
        // externref (which was the pre-fix behaviour).
        Val::AnyRef(_) | Val::ExnRef(_) | Val::ContRef(_) => Err(Error::UnsupportedFeature(
            "gc / exception / continuation reference values are not part of wasmcm's core value \
             surface"
                .into(),
        )),
    }
}

fn value_to_ref(
    store: &mut Store<StoreData>,
    tables: &Tables,
    v: Value,
) -> Result<Ref, Error> {
    match v {
        Value::FuncRef(None) => Ok(Ref::Func(None)),
        Value::FuncRef(Some(h)) => Ok(Ref::Func(Some(tables.func(h)?))),
        Value::ExternRef(None) => Ok(Ref::Extern(None)),
        Value::ExternRef(Some(id)) => {
            let ext = ExternRef::new(store, id)
                .map_err(|e| Error::Io(e.to_string()))?;
            Ok(Ref::Extern(Some(ext)))
        }
        _ => Err(Error::Invalid("expected reference-typed value".into())),
    }
}

fn ref_from_wasmtime(
    store: &Store<StoreData>,
    tables: &mut Tables,
    r: &Ref,
) -> Result<Value, Error> {
    match r {
        Ref::Func(None) => Ok(Value::FuncRef(None)),
        Ref::Func(Some(f)) => Ok(Value::FuncRef(Some(tables.funcs.insert(*f)))),
        Ref::Extern(None) => Ok(Value::ExternRef(None)),
        Ref::Extern(Some(ext)) => Ok(Value::ExternRef(externref_extract_id(ext, store))),
        // GC-hierarchy refs are outside the WIT surface (see the
        // matching arm in `value_from_wasmtime`).
        Ref::Any(_) | Ref::Exn(_) => Err(Error::UnsupportedFeature(
            "gc / exception reference values are not part of wasmcm's core value surface".into(),
        )),
    }
}

/// Extract the `u64` id we stashed in a wasmtime `ExternRef`. Returns
/// `None` when the payload is missing or of an unexpected shape — the
/// caller then surfaces `Value::ExternRef(None)`, which the guest can
/// distinguish from a genuine null via the `Some(id)` vs `None` split.
fn externref_extract_id(ext: &Rooted<ExternRef>, store: &Store<StoreData>) -> Option<u64> {
    match ext.data(store) {
        Ok(Some(any)) => any.downcast_ref::<u64>().copied(),
        Ok(None) | Err(_) => None,
    }
}

/// Saturating `u64` → `u32` conversion. The wasmcm-host-api WIT declares
/// table sizes as `u32`; wasmtime returns `u64` to accommodate a future
/// memory64-style table proposal. We saturate rather than panic: an
/// oversized table is not observable through a v0.1 host interface, so
/// clamping to `u32::MAX` preserves the API shape at the cost of the
/// unreachable "billions of table slots" case, which no wasmcm guest
/// will produce today.
fn u32_saturating(x: u64) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

// -----------------------------------------------------------------------------
// Import construction (dispatcher pattern).
// -----------------------------------------------------------------------------

fn build_extern(
    store: &mut Store<StoreData>,
    tables: &Tables,
    import: &ExternImport,
) -> Result<wasmtime::Extern, Error> {
    match &import.binding {
        ExternBinding::Func(FuncBinding { ty, callback_id }) => {
            let wt_ty = func_type_to_wasmtime(store.engine(), ty);
            let callback_id = *callback_id;
            let ty_owned = ty.clone();
            let func = wasmtime::Func::new(
                &mut *store,
                wt_ty,
                move |mut caller, args, results| {
                    import_trampoline(&mut caller, callback_id, &ty_owned, args, results)
                },
            );
            Ok(wasmtime::Extern::Func(func))
        }
        ExternBinding::CoreFunc(h) => Ok(wasmtime::Extern::Func(tables.func(*h)?)),
        ExternBinding::Memory(h) => Ok(wasmtime::Extern::Memory(tables.memory(*h)?)),
        ExternBinding::Table(h) => Ok(wasmtime::Extern::Table(tables.table(*h)?)),
        ExternBinding::Global(h) => Ok(wasmtime::Extern::Global(tables.global(*h)?)),
    }
}

// -----------------------------------------------------------------------------
// Error classification.
// -----------------------------------------------------------------------------

fn compile_error(err: &wasmtime::Error) -> Error {
    // wasmtime distinguishes parse / validation / codegen failures via
    // string sniffing today; we accept that cost rather than pattern-
    // match on the internal error hierarchy which is not part of the
    // public API. `Compile` is the safe superset.
    let msg = err.to_string();
    if msg.contains("failed to parse") || msg.contains("invalid magic") {
        Error::Malformed(msg)
    } else if msg.contains("failed to validate") || msg.contains("invalid module") {
        Error::Invalid(msg)
    } else {
        Error::Compile(msg)
    }
}

fn instantiate_error(err: &wasmtime::Error) -> Error {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        return Error::Trap(trap_from_wasmtime(*trap, &err.to_string()));
    }
    let msg = err.to_string();
    if msg.contains("linking") || msg.contains("unknown import") || msg.contains("incompatible") {
        Error::Unlinkable(msg)
    } else {
        Error::Uninstantiable(msg)
    }
}

fn runtime_error(err: &wasmtime::Error) -> Error {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        return Error::Trap(trap_from_wasmtime(*trap, &err.to_string()));
    }
    // A host-side trap (raised by a trampoline via `Error::msg`) surfaces
    // here wrapped in wasmtime's "error while executing at wasm backtrace"
    // outer message. Prefer the ROOT cause message so callers see the
    // string the host trampoline actually raised, not the wrapper.
    Error::Trap(TrapCode::Other(err.root_cause().to_string()))
}

fn trap_from_wasmtime(trap: Trap, fallback_msg: &str) -> TrapCode {
    match trap {
        Trap::StackOverflow => TrapCode::StackOverflow,
        Trap::MemoryOutOfBounds | Trap::HeapMisaligned => TrapCode::MemoryOutOfBounds,
        Trap::TableOutOfBounds => TrapCode::TableOutOfBounds,
        Trap::IndirectCallToNull | Trap::NullReference => TrapCode::NullReference,
        Trap::BadSignature => TrapCode::IndirectCallTypeMismatch,
        Trap::IntegerOverflow => TrapCode::IntegerOverflow,
        Trap::IntegerDivisionByZero => TrapCode::IntegerDivideByZero,
        Trap::BadConversionToInteger => TrapCode::InvalidConversionToInteger,
        Trap::UnreachableCodeReached => TrapCode::Unreachable,
        Trap::Interrupt => TrapCode::Interrupted,
        Trap::CastFailure => TrapCode::CastFailure,
        _ => TrapCode::Other(fallback_msg.into()),
    }
}

// -----------------------------------------------------------------------------
// Small helpers.
// -----------------------------------------------------------------------------

/// Bounds-check `(offset, length)` against a buffer of `total` bytes,
/// widening to `usize` if the platform can represent them. Returns
/// [`Error::Io`] on any failure (matching the WIT `memory-read`
/// contract).
fn usize_range(offset: u64, length: u64, total: usize) -> Result<(usize, usize), Error> {
    let off = usize::try_from(offset).map_err(|_| Error::Io("offset exceeds usize".into()))?;
    let len = usize::try_from(length).map_err(|_| Error::Io("length exceeds usize".into()))?;
    let end = off
        .checked_add(len)
        .ok_or_else(|| Error::Io("offset+length overflow".into()))?;
    if end > total {
        return Err(Error::Io("out of bounds memory access".into()));
    }
    Ok((off, len))
}

fn read_bytes<const N: usize>(
    engine: &WasmtimeCoreEngine,
    m: MemoryHandle,
    offset: u64,
) -> Result<[u8; N], Error> {
    let mem = engine.tables.borrow().memory(m)?;
    let store = engine.store.borrow();
    let data = mem.data(&*store);
    let (off, _) = usize_range(offset, N as u64, data.len())?;
    let mut buf = [0u8; N];
    buf.copy_from_slice(&data[off..off + N]);
    Ok(buf)
}

// -----------------------------------------------------------------------------
// Unit tests (see `tests/smoke.rs` for the integration surface).
//
// These live inside the crate so they can reach the `pub(crate)` cell
// fields — the reentrance test in particular needs to simulate the
// "outer call holds `store.borrow_mut()`" state and prove that a
// tables-only HostEngine method still resolves cleanly.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal module `(module (func (export "add") (param i32 i32)
    /// (result i32) local.get 0 local.get 1 i32.add))`. Duplicated
    /// here (rather than pulled from `tests/smoke.rs`, which is a
    /// separate compilation unit) so the unit tests are self-contained.
    const ADD_MODULE: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f,
        0x01, 0x7f, 0x03, 0x02, 0x01, 0x00, 0x07, 0x07, 0x01, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00,
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
    ];

    /// Regression test for M2 wasmtime-core review finding #1
    /// (RefCell reentrancy panic).
    ///
    /// We emulate the mid-`call` state — where the outer frame holds
    /// `store.borrow_mut()` for the duration of `wasmtime::Func::call`
    /// — by taking that borrow manually. Under the pre-fix single
    /// `RefCell<EngineState>` shape, any HostEngine method invoked
    /// during that window would panic with `already borrowed:
    /// BorrowMutError`. With the split cells introduced by this fix
    /// the tables-only accessors resolve cleanly.
    #[test]
    fn trampoline_can_reenter_tables_only_hostengine_methods() {
        let engine = WasmtimeCoreEngine::new().expect("engine construction");
        let module = engine.compile(ADD_MODULE).expect("compile add module");

        // Emulate "outer call holds the store" — this is exactly the
        // state wasmtime creates while a `Func::call` is in flight.
        let _store_guard = engine.store.borrow_mut();

        // Every one of these calls would panic under the old design:
        // they each `borrow(_mut)` the unified `state` cell, which is
        // already mut-borrowed by `_store_guard`. With the split, they
        // touch only `self.tables`, which is a different cell.
        let exports = engine.module_exports(module);
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].0, "add");

        let imports = engine.module_imports(module);
        assert!(imports.is_empty(), "add module has no imports");

        // A release on a stale handle must return `InvalidHandle`, not
        // panic. This also proves `release_*` doesn't need the store.
        let bogus = ModuleHandle::new(0xffff, 0xffff);
        assert!(matches!(engine.release_module(bogus), Err(Error::InvalidHandle)));
    }

    /// Regression test for M2 wasmtime-core review finding #2 (handle
    /// leak): `release_module` must remove the entry from the
    /// underlying table, and subsequent uses of the handle must be
    /// rejected. `HandleTable::len` accounts for the permanently
    /// reserved slot 0 (see host-api handle.rs) so a table with one
    /// live entry reports 1.
    #[test]
    fn release_module_removes_entry_and_invalidates_handle() {
        let engine = WasmtimeCoreEngine::new().expect("engine construction");
        let m = engine.compile(ADD_MODULE).expect("compile");
        assert_eq!(engine.tables.borrow().modules.len(), 1);

        engine.release_module(m).expect("release should succeed");
        assert_eq!(engine.tables.borrow().modules.len(), 0);

        // The freed handle is now stale for every operation.
        assert!(matches!(engine.release_module(m), Err(Error::InvalidHandle)));
        assert!(engine.module_exports(m).is_empty(), "stale handle yields empty exports");
    }

    /// Companion to the previous test: release must work for every
    /// handle kind, not just modules. We cover instance / func /
    /// memory / table / global with one round-trip through a small
    /// module that exports one of each (memory + a fabricated table
    /// + a fabricated global).
    #[test]
    fn release_all_handle_kinds() {
        // (module
        //   (memory (export "mem") 1)
        //   (table (export "tbl") 1 funcref)
        //   (global (export "g") (mut i32) (i32.const 0))
        //   (func (export "noop")))
        const MODULE: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            // Type section: () -> ()
            0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
            // Function section: 1 fn of type 0
            0x03, 0x02, 0x01, 0x00,
            // Table section: 1 table of funcref, min 1
            0x04, 0x04, 0x01, 0x70, 0x00, 0x01,
            // Memory section: 1 memory, min 1
            0x05, 0x03, 0x01, 0x00, 0x01,
            // Global section: 1 mut i32, init 0
            0x06, 0x06, 0x01, 0x7f, 0x01, 0x41, 0x00, 0x0b,
            // Export section: 4 exports; content = 24 bytes (0x18):
            //   1 count + 7 ("noop"/func) + 6 ("mem"/mem)
            //          + 6 ("tbl"/tbl) + 4 ("g"/glb).
            0x07, 0x18, 0x04,
            0x04, 0x6e, 0x6f, 0x6f, 0x70, 0x00, 0x00, // "noop" func 0
            0x03, 0x6d, 0x65, 0x6d, 0x02, 0x00, // "mem" memory 0
            0x03, 0x74, 0x62, 0x6c, 0x01, 0x00, // "tbl" table 0
            0x01, 0x67, 0x03, 0x00, // "g" global 0
            // Code section: 1 body, size 2: 00 (no locals) 0b (end)
            0x0a, 0x04, 0x01, 0x02, 0x00, 0x0b,
        ];
        let engine = WasmtimeCoreEngine::new().expect("engine construction");
        let m = engine.compile(MODULE).expect("compile all-exports module");
        let inst = engine.instantiate(m, &[]).expect("instantiate");
        let func = engine
            .instance_export_func(inst, "noop")
            .expect("noop export")
            .expect("noop is a function");
        let mem = engine
            .instance_export_memory(inst, "mem")
            .expect("mem export")
            .expect("mem is a memory");
        let tbl = engine
            .instance_export_table(inst, "tbl")
            .expect("tbl export")
            .expect("tbl is a table");
        let glb = engine
            .instance_export_global(inst, "g")
            .expect("g export")
            .expect("g is a global");

        // Every table should have exactly one live entry (plus the
        // module and instance) at this point.
        {
            let t = engine.tables.borrow();
            assert_eq!(t.funcs.len(), 1);
            assert_eq!(t.memories.len(), 1);
            assert_eq!(t.tables.len(), 1);
            assert_eq!(t.globals.len(), 1);
            assert_eq!(t.instances.len(), 1);
            assert_eq!(t.modules.len(), 1);
        }

        engine.release_func(func).expect("release func");
        engine.release_memory(mem).expect("release memory");
        engine.release_table(tbl).expect("release table");
        engine.release_global(glb).expect("release global");
        engine.release_instance(inst).expect("release instance");
        engine.release_module(m).expect("release module");

        {
            let t = engine.tables.borrow();
            assert_eq!(t.funcs.len(), 0);
            assert_eq!(t.memories.len(), 0);
            assert_eq!(t.tables.len(), 0);
            assert_eq!(t.globals.len(), 0);
            assert_eq!(t.instances.len(), 0);
            assert_eq!(t.modules.len(), 0);
        }

        // Each handle is now stale.
        assert!(matches!(engine.release_func(func), Err(Error::InvalidHandle)));
        assert!(matches!(engine.release_memory(mem), Err(Error::InvalidHandle)));
    }

    /// Regression test for M2 wasmtime-core review finding #3 (stale
    /// handles): the infallible-in-trait accessors must return a
    /// well-typed default on a bogus handle rather than panic.
    #[test]
    fn stale_handles_produce_defaults_not_panics() {
        let engine = WasmtimeCoreEngine::new().expect("engine construction");
        let f_bogus = FuncHandle::new(0xffff, 0xffff);
        let m_bogus = MemoryHandle::new(0xffff, 0xffff);
        let t_bogus = TableHandle::new(0xffff, 0xffff);
        let g_bogus = GlobalHandle::new(0xffff, 0xffff);

        assert_eq!(
            engine.func_type_of(f_bogus),
            FuncType { params: Vec::new(), results: Vec::new() }
        );
        assert_eq!(
            engine.memory_type_of(m_bogus),
            MemoryType { min_pages: 0, max_pages: None, shared: false, is64: false }
        );
        assert_eq!(engine.memory_size_pages(m_bogus), 0);
        assert_eq!(
            engine.table_type_of(t_bogus),
            TableType { element: ValType::FuncRef, min: 0, max: None }
        );
        assert_eq!(engine.table_size(t_bogus), 0);
        assert_eq!(
            engine.global_type_of(g_bogus),
            GlobalType { content: ValType::I32, mutable: false }
        );
        assert_eq!(engine.global_get(g_bogus), Value::I32(0));

        // And for the fallible-in-trait accessors, InvalidHandle
        // propagates cleanly (no panic, no misclassification).
        assert!(matches!(engine.memory_grow(m_bogus, 1), Err(Error::InvalidHandle)));
        assert!(matches!(engine.call(f_bogus, &[]), Err(Error::InvalidHandle)));
        assert!(matches!(engine.global_set(g_bogus, Value::I32(0)), Err(Error::InvalidHandle)));
    }
}
