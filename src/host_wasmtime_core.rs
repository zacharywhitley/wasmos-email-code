//! `host:wasmtime/*` Host trait impls covering the core-wasm compile
//! & run surface — types, trap, config, engine, store, module,
//! module_compile, module_wat, instance, and the instance-owned
//! resources (wasm-func, wasm-memory, wasm-table, wasm-global).
//!
//! Plus the interface-level `wasmos:runtime/types::Host` /
//! `tegmentum:common/errors::Host` marker impls, which are pulled in
//! transitively by `wasmos:runtime/types` and only need a stub.
//!
//! Extracted verbatim from `lib.rs`. Every identifier resolves through
//! the same crate-root aliases the pre-split code used:
//!
//! - `HostState`, `GuestStoreState`, `Host*` type aliases via
//!   `crate::*`.
//! - `Val`, `BacktraceFrame`, `TrapCode`, `Error`, `Mutability`,
//!   `ValType` via `crate::host::wasmtime as w`.
//! - `wt_err`, `err`, `map_trap`, `map_frame`, `default_val_for`,
//!   `wasmtime_val_type_to_wit`, `wit_val_type_to_wasmtime` via
//!   `crate::conversions::*`.

use wasmtime::component::Resource;

use crate::conversions::{
    default_val_for, err, wasmtime_ref_to_wit, wasmtime_val_to_wit, wasmtime_val_type_to_wit,
    wit_val_to_wasmtime, wit_val_to_wasmtime_ref, wt_err,
};
use crate::host::wasmtime as w;
use crate::internal::{GuestStoreState, HostState};
use crate::{
    HostEngine, HostEngineConfig, HostInstance, HostModule, HostStore, HostWasmFunc,
    HostWasmGlobal, HostWasmMemory, HostWasmTable,
};
use w::refs::Val;
use w::types::{Error, Mutability, ValType};

// wasmos:runtime/types is a pure-type interface — no functions to
// serve. bindgen still emits a marker `Host` trait; implement it on
// both lanes so the bindgen'd add_to_linker plumbing accepts the
// state type.
impl crate::wasmos::runtime::types::Host for HostState {}
impl crate::wasmos::runtime::types::Host for GuestStoreState {}

// tegmentum:common/errors is pulled in transitively via
// wasmos:runtime/types — same marker-only story.
impl crate::tegmentum::common::errors::Host for HostState {}
impl crate::tegmentum::common::errors::Host for GuestStoreState {}

impl w::trap::Host for HostState {}

impl w::config::HostEngineConfig for HostState {
    fn new(&mut self) -> Resource<HostEngineConfig> {
        self.table
            .push(wasmtime::Config::new())
            .expect("config table push")
    }

    fn set_debug_info(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.debug_info(enable);
        }
    }
    fn set_consume_fuel(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.consume_fuel(enable);
        }
    }
    fn set_epoch_interruption(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.epoch_interruption(enable);
        }
    }
    fn set_cranelift_opt_level(
        &mut self,
        self_: Resource<HostEngineConfig>,
        level: w::config::OptLevel,
    ) {
        let l = match level {
            w::config::OptLevel::None => wasmtime::OptLevel::None,
            w::config::OptLevel::Speed => wasmtime::OptLevel::Speed,
            w::config::OptLevel::SpeedAndSize => wasmtime::OptLevel::SpeedAndSize,
        };
        if let Ok(c) = self.table.get_mut(&self_) {
            c.cranelift_opt_level(l);
        }
    }
    fn set_strategy(&mut self, self_: Resource<HostEngineConfig>, strategy: w::config::Strategy) {
        let s = match strategy {
            w::config::Strategy::Auto => wasmtime::Strategy::Auto,
            w::config::Strategy::Cranelift => wasmtime::Strategy::Cranelift,
        };
        if let Ok(c) = self.table.get_mut(&self_) {
            c.strategy(s);
        }
    }
    fn set_wasm_threads(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_threads(enable);
        }
    }
    fn set_wasm_reference_types(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_reference_types(enable);
        }
    }
    fn set_wasm_simd(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_simd(enable);
        }
    }
    fn set_wasm_bulk_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_bulk_memory(enable);
        }
    }
    fn set_wasm_multi_value(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_multi_value(enable);
        }
    }
    fn set_wasm_multi_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_multi_memory(enable);
        }
    }
    fn set_wasm_memory64(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_memory64(enable);
        }
    }
    fn set_shared_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.shared_memory(enable);
        }
    }
    fn drop(&mut self, rep: Resource<HostEngineConfig>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::config::Host for HostState {}

impl w::engine::HostEngine for HostState {
    fn new(&mut self) -> Resource<HostEngine> {
        let engine = wasmtime::Engine::default();
        self.table.push(engine).expect("engine table push")
    }

    fn from_config(
        &mut self,
        config: Resource<HostEngineConfig>,
    ) -> std::result::Result<Resource<HostEngine>, Error> {
        let config = self.table.delete(config).map_err(err)?;
        let engine = wasmtime::Engine::new(&config).map_err(err)?;
        self.table.push(engine).map_err(err)
    }

    fn increment_epoch(&mut self, self_: Resource<HostEngine>) {
        if let Ok(e) = self.table.get(&self_) {
            e.increment_epoch();
        }
    }

    fn drop(&mut self, rep: Resource<HostEngine>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::engine::Host for HostState {}

impl w::store::HostStore for HostState {
    fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostStore> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        // Inherit the outer host's bootstrap + caps context so a nested
        // target (loaded by adapter-wasmtime through this store) can call
        // `host:bootstrap.get-artifact` and see the CLI-populated
        // artifacts. Without this the CP-routed path bailed on any
        // target that imported host:bootstrap.
        let state = GuestStoreState::with_outer_ctx(
            self.bootstrap.clone(),
            self.caps.clone(),
            self.grants.clone(),
        );
        let mut store = wasmtime::Store::new(&engine, state);
        // Route resource-growth checks through this store's own limits field.
        store.limiter(|s| &mut s.limits);
        self.stores.push(store).expect("store table push")
    }

    fn set_fuel(
        &mut self,
        self_: Resource<HostStore>,
        fuel: u64,
    ) -> std::result::Result<(), Error> {
        let s = self.stores.get_mut(&self_).map_err(err)?;
        s.set_fuel(fuel).map_err(err)
    }

    fn get_fuel(&mut self, self_: Resource<HostStore>) -> std::result::Result<u64, Error> {
        let s = self.stores.get_mut(&self_).map_err(err)?;
        s.get_fuel().map_err(err)
    }

    fn set_epoch_deadline(&mut self, self_: Resource<HostStore>, ticks: u64) {
        if let Ok(s) = self.stores.get_mut(&self_) {
            s.set_epoch_deadline(ticks);
        }
    }

    fn set_limits(&mut self, self_: Resource<HostStore>, limits: w::store::StoreLimits) {
        let Ok(s) = self.stores.get_mut(&self_) else {
            return;
        };
        let mut b = wasmtime::StoreLimitsBuilder::new();
        if let Some(v) = limits.max_memory_size {
            b = b.memory_size(v as usize);
        }
        if let Some(v) = limits.max_table_elements {
            b = b.table_elements(v as usize);
        }
        if let Some(v) = limits.max_instances {
            b = b.instances(v as usize);
        }
        if let Some(v) = limits.max_tables {
            b = b.tables(v as usize);
        }
        if let Some(v) = limits.max_memories {
            b = b.memories(v as usize);
        }
        s.data_mut().limits = b.build();
    }

    fn drop(&mut self, rep: Resource<HostStore>) -> wasmtime::Result<()> {
        self.stores.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::store::Host for HostState {}

impl w::module::HostModule for HostState {
    fn imports(&mut self, self_: Resource<HostModule>) -> Vec<w::module::ImportType> {
        let module = match self.table.get(&self_) {
            Ok(m) => m.clone(),
            Err(_) => return vec![],
        };
        module
            .imports()
            .map(|i| w::module::ImportType {
                module: i.module().to_string(),
                name: i.name().to_string(),
                ty: extern_type_to_wit(&i.ty()),
            })
            .collect()
    }

    fn exports(&mut self, self_: Resource<HostModule>) -> Vec<w::module::ExportType> {
        let module = match self.table.get(&self_) {
            Ok(m) => m.clone(),
            Err(_) => return vec![],
        };
        module
            .exports()
            .map(|e| w::module::ExportType {
                name: e.name().to_string(),
                ty: extern_type_to_wit(&e.ty()),
            })
            .collect()
    }

    fn serialize(&mut self, self_: Resource<HostModule>) -> std::result::Result<Vec<u8>, Error> {
        let module = self.table.get(&self_).map_err(err)?.clone();
        module.serialize().map_err(err)
    }

    fn drop(&mut self, rep: Resource<HostModule>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::module::Host for HostState {}

// module.wit historically exposed from-binary / from-wat / validate as
// static methods on the module resource. Phase 7.1 moved them to sibling
// interfaces so an embedder can grant each independently (see the
// caps::module_compile and caps::module_wat helpers).

impl w::module_compile::Host for HostState {
    fn from_binary(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<Resource<HostModule>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let module = wasmtime::Module::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(module).map_err(err)
    }

    fn validate(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        wasmtime::Module::validate(&engine, &bytes).map_err(err)
    }
}

impl w::module_wat::Host for HostState {
    fn from_wat(
        &mut self,
        engine: Resource<HostEngine>,
        wat: String,
    ) -> std::result::Result<Resource<HostModule>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let module = wasmtime::Module::new(&engine, wat.as_bytes()).map_err(err)?;
        self.table.push(module).map_err(err)
    }
}

fn extern_type_to_wit(t: &wasmtime::ExternType) -> w::module::ExternType {
    use w::module::*;
    match t {
        wasmtime::ExternType::Func(ft) => ExternType::Func(FuncType {
            params: ft.params().map(|t| wasmtime_val_type_to_wit(&t)).collect(),
            results: ft.results().map(|t| wasmtime_val_type_to_wit(&t)).collect(),
        }),
        wasmtime::ExternType::Table(tt) => ExternType::Table(TableType {
            element: wasmtime_val_type_to_wit(&tt.element().clone().into()),
            min: tt.minimum() as u32,
            max: tt.maximum().map(|v| v as u32),
        }),
        wasmtime::ExternType::Memory(mt) => ExternType::Memory(MemoryType {
            min: mt.minimum(),
            max: mt.maximum(),
            memory64: mt.is_64(),
        }),
        wasmtime::ExternType::Global(gt) => ExternType::Global(GlobalType {
            content: wasmtime_val_type_to_wit(gt.content()),
            mutable: gt.mutability() == wasmtime::Mutability::Var,
        }),
        wasmtime::ExternType::Tag(_) => ExternType::Func(FuncType {
            params: vec![],
            results: vec![],
        }),
    }
}

impl w::instance::HostInstance for HostState {
    async fn instantiate(
        &mut self,
        store: Resource<HostStore>,
        module: Resource<HostModule>,
    ) -> std::result::Result<Resource<HostInstance>, Error> {
        let module = self.table.get(&module).map_err(err)?.clone();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let instance = wasmtime::Instance::new_async(s, &module, &[])
            .await
            .map_err(err)?;
        self.table.push(instance).map_err(err)
    }

    async fn export_names(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
    ) -> Vec<String> {
        let instance = match self.table.get(&self_) {
            Ok(i) => *i,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        instance.exports(s).map(|e| e.name().to_string()).collect()
    }

    async fn get_func(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmFunc>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let f = instance.get_func(s, &name)?;
        self.table.push(f).ok()
    }

    async fn get_memory(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmMemory>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let m = instance.get_memory(s, &name)?;
        self.table.push(m).ok()
    }

    async fn get_table(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmTable>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let t = instance.get_table(s, &name)?;
        self.table.push(t).ok()
    }

    async fn get_global(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmGlobal>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let g = instance.get_global(s, &name)?;
        self.table.push(g).ok()
    }

    async fn drop(&mut self, rep: Resource<HostInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::refs::HostWasmFunc for HostState {
    async fn param_types(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
    ) -> Vec<ValType> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        f.ty(&*s)
            .params()
            .map(|t| wasmtime_val_type_to_wit(&t))
            .collect()
    }

    async fn result_types(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
    ) -> Vec<ValType> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        f.ty(&*s)
            .results()
            .map(|t| wasmtime_val_type_to_wit(&t))
            .collect()
    }

    async fn call(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
        args: Vec<Val>,
    ) -> std::result::Result<Vec<Val>, Error> {
        let func = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let mut wt_args: Vec<wasmtime::Val> = Vec::with_capacity(args.len());
        for a in args {
            wt_args.push(wit_val_to_wasmtime(a, table, gc_table, &mut *s)?);
        }
        let ty = func.ty(&*s);
        let mut results: Vec<wasmtime::Val> = ty.results().map(|t| default_val_for(&t)).collect();
        func.call_async(&mut *s, &wt_args, &mut results)
            .await
            .map_err(err)?;
        let mut out = Vec::with_capacity(results.len());
        for r in &results {
            out.push(wasmtime_val_to_wit(r, table, gc_table, &mut *s)?);
        }
        Ok(out)
    }

    async fn drop(&mut self, rep: Resource<HostWasmFunc>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::HostWasmMemory for HostState {
    async fn size(&mut self, self_: Resource<HostWasmMemory>, store: Resource<HostStore>) -> u64 {
        let mem = match self.table.get(&self_) {
            Ok(m) => *m,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        mem.size(s)
    }

    async fn data_size(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
    ) -> u64 {
        let mem = match self.table.get(&self_) {
            Ok(m) => *m,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        mem.data_size(s) as u64
    }

    async fn grow(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        delta: u64,
    ) -> std::result::Result<u64, Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        mem.grow(s, delta).map_err(err)
    }

    async fn read(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        offset: u64,
        length: u64,
    ) -> std::result::Result<Vec<u8>, Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        let data = mem.data(&*s);
        let start = offset as usize;
        let end = start
            .checked_add(length as usize)
            .ok_or_else(|| err(wasmtime::Error::msg("overflow")))?;
        if end > data.len() {
            return Err(err(wasmtime::Error::msg("out of bounds")));
        }
        Ok(data[start..end].to_vec())
    }

    async fn write(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        offset: u64,
        data: Vec<u8>,
    ) -> std::result::Result<(), Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        mem.write(s, offset as usize, &data).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostWasmMemory>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::HostWasmTable for HostState {
    async fn element_type(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
    ) -> ValType {
        let t = match self.table.get(&self_) {
            Ok(t) => *t,
            Err(_) => return ValType::Funcref,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return ValType::Funcref,
        };
        wasmtime_val_type_to_wit(&t.ty(&*s).element().clone().into())
    }

    async fn size(&mut self, self_: Resource<HostWasmTable>, store: Resource<HostStore>) -> u64 {
        let table = match self.table.get(&self_) {
            Ok(t) => *t,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        table.size(s)
    }

    async fn grow(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        delta: u64,
        init: Val,
    ) -> std::result::Result<u64, Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let init_ref = wit_val_to_wasmtime_ref(init, table, gc_table, &mut *s)?;
        tbl.grow(&mut *s, delta, init_ref).map_err(err)
    }

    async fn set(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        index: u64,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let val_ref = wit_val_to_wasmtime_ref(value, table, gc_table, &mut *s)?;
        tbl.set(&mut *s, index, val_ref).map_err(err)
    }

    async fn get(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        index: u64,
    ) -> std::result::Result<Val, Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let raw = tbl.get(&mut *s, index).ok_or_else(|| {
            err(wasmtime::Error::msg(format!(
                "table index {} out of bounds",
                index
            )))
        })?;
        wasmtime_ref_to_wit(raw, table, gc_table, &mut *s)
    }

    async fn drop(&mut self, rep: Resource<HostWasmTable>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::HostWasmGlobal for HostState {
    /// ADR-0031 Rev 4 §Registrar-orchestration — construct a global
    /// with the given content-type + mutability + initial value. Needed
    /// for the fiji-jit-loader-host-registrar's 3-way orchestration:
    /// PIC dylink globals (`__memory_base`, `__table_base`,
    /// `__stack_pointer`) + GOT.* placeholder set.
    async fn new(
        &mut self,
        store: Resource<HostStore>,
        content_type: ValType,
        mutability: Mutability,
        init: Val,
    ) -> std::result::Result<Resource<HostWasmGlobal>, Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let wt_ty = crate::conversions::wit_val_type_to_wasmtime(content_type);
        let wt_mut = match mutability {
            Mutability::Immutable => wasmtime::Mutability::Const,
            Mutability::Mutable => wasmtime::Mutability::Var,
        };
        let wt_init = crate::conversions::wit_val_to_wasmtime(init, table, gc_table, &mut *s)?;
        let g = wasmtime::Global::new(&mut *s, wasmtime::GlobalType::new(wt_ty, wt_mut), wt_init)
            .map_err(err)?;
        table.push(g).map_err(err)
    }

    async fn content_type(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
    ) -> ValType {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return ValType::I32,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return ValType::I32,
        };
        wasmtime_val_type_to_wit(g.ty(&*s).content())
    }

    async fn mutability(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
    ) -> Mutability {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return Mutability::Immutable,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Mutability::Immutable,
        };
        match g.ty(&*s).mutability() {
            wasmtime::Mutability::Const => Mutability::Immutable,
            wasmtime::Mutability::Var => Mutability::Mutable,
        }
    }

    async fn get(&mut self, self_: Resource<HostWasmGlobal>, store: Resource<HostStore>) -> Val {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return Val::VI32(0),
        };
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = match stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Val::VI32(0),
        };
        let raw = g.get(&mut *s);
        wasmtime_val_to_wit(&raw, table, gc_table, &mut *s).unwrap_or(Val::VI32(0))
    }

    async fn set(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let g = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let wt_val = wit_val_to_wasmtime(value, table, gc_table, &mut *s)?;
        g.set(&mut *s, wt_val).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostWasmGlobal>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::Host for HostState {}
