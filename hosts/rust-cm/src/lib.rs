//! wit-bindgen-driven Rust implementation of `wasmcm:host/core-engine`.
//!
//! Purpose: provide the `wasmcm:host/core-engine` WIT interface as
//! wasmtime component-model imports, so adapter-wasm-cm (and other
//! consumers that speak this WIT) compose cleanly via `wac plug`.
//!
//! Pattern: WasiView-style projection. The caller's store-state type
//! implements `CoreEngineView` (yielding `&wasmtime::Engine` and
//! `&mut ResourceTable`); the bindgen macro projects into a
//! `CoreEngineHostView<'a>` that holds only those two fields.
//!
//! Shared-Store model: CoreInstance holds `Arc<Mutex<Store<()>>>`.
//! Fresh instances (no imports) get a fresh Store. Instances with
//! non-function imports (memory/table/global) inherit their Store
//! from the imported resource's owner — required because wasmtime
//! handles panic across stores. See `resources.rs` and
//! `guest_dispatch.rs`.
//!
//! Function bindings (`extern-binding::function(func-binding)`) are
//! still deferred: wiring a callback that speaks the dispatcher-
//! frame v1 protocol needs a Send + 'static closure that holds a
//! reference to the dispatcher's Store — wasmtime callback lifetime
//! requirements make this a separate iteration.

use wasmtime::component::{Linker, Resource, ResourceTable};
use wasmtime::{AsContextMut, Val};

pub mod guest_dispatch;
pub mod resources;

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/core-engine.wit",
        world: "wasmcm-host-core-engine",
    });
}

use bindings::wasmcm::host::core_engine as ce;
use resources::{
    new_shared_store, CoreInstance, FunctionRef, GlobalRef, GuestDispatch, MemoryRef, Module,
    SharedStore, TableRef,
};

/// State a caller's store-data type must expose to satisfy the host
/// trait bounds. Modeled after `wasmtime_wasi::WasiView`.
pub trait CoreEngineView: Send {
    fn engine(&self) -> &wasmtime::Engine;
    fn table(&mut self) -> &mut ResourceTable;
}

pub fn add_to_linker<T: CoreEngineView + 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    ce::add_to_linker::<T, CoreEngineHost>(linker, |state| {
        let engine = state.engine().clone();
        let table = state.table();
        CoreEngineHostView { engine, table }
    })
}

pub use add_to_linker as install_in_linker;

pub trait CoreEngineStoreState: CoreEngineView {
    fn resource_table(&mut self) -> &mut ResourceTable;
}

impl<T: CoreEngineView> CoreEngineStoreState for T {
    fn resource_table(&mut self) -> &mut ResourceTable {
        self.table()
    }
}

pub struct CoreEngineHost;

impl wasmtime::component::HasData for CoreEngineHost {
    type Data<'a> = CoreEngineHostView<'a>;
}

pub struct CoreEngineHostView<'a> {
    pub engine: wasmtime::Engine,
    pub table: &'a mut ResourceTable,
}

// ---------------------------------------------------------------------------
// Resource<T> rep casts.
// ---------------------------------------------------------------------------

fn to_wrapper<From, To>(r: &Resource<From>) -> Resource<To> {
    Resource::<To>::new_own(r.rep())
}

fn from_wrapper<From, To>(rep: u32) -> Resource<To> {
    Resource::<To>::new_own(rep)
}

// ---------------------------------------------------------------------------
// Error mapping.
// ---------------------------------------------------------------------------

fn compile_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Compile(e.to_string())
}

fn uninstantiable_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Uninstantiable(e.to_string())
}

fn io_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Io(e.to_string())
}

fn trap_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Trap(ce::TrapCode::Other(e.to_string()))
}

fn handle_err(_e: impl std::fmt::Display) -> ce::Error {
    ce::Error::InvalidHandle
}

fn unlinkable_err(msg: String) -> ce::Error {
    ce::Error::Unlinkable(msg)
}

// ---------------------------------------------------------------------------
// Value marshalling.
// ---------------------------------------------------------------------------

fn value_to_val(v: ce::CoreValue) -> Result<Val, ce::Error> {
    match v {
        ce::CoreValue::I32(x) => Ok(Val::I32(x)),
        ce::CoreValue::I64(x) => Ok(Val::I64(x)),
        ce::CoreValue::F32(x) => Ok(Val::F32(x.to_bits())),
        ce::CoreValue::F64(x) => Ok(Val::F64(x.to_bits())),
        ce::CoreValue::V128((lo, hi)) => {
            let v = u128::from(lo) | (u128::from(hi) << 64);
            Ok(Val::V128(v.into()))
        }
        ce::CoreValue::Funcref(_) => Err(ce::Error::UnsupportedFeature(
            "funcref values across the WIT boundary".into(),
        )),
        ce::CoreValue::Externref(_) => Err(ce::Error::UnsupportedFeature(
            "externref values across the WIT boundary".into(),
        )),
    }
}

fn val_to_value(v: &Val) -> Result<ce::CoreValue, ce::Error> {
    match v {
        Val::I32(x) => Ok(ce::CoreValue::I32(*x)),
        Val::I64(x) => Ok(ce::CoreValue::I64(*x)),
        Val::F32(bits) => Ok(ce::CoreValue::F32(f32::from_bits(*bits))),
        Val::F64(bits) => Ok(ce::CoreValue::F64(f64::from_bits(*bits))),
        Val::V128(v) => {
            let raw: u128 = (*v).into();
            let lo = raw as u64;
            let hi = (raw >> 64) as u64;
            Ok(ce::CoreValue::V128((lo, hi)))
        }
        Val::FuncRef(_) => Err(ce::Error::UnsupportedFeature(
            "funcref return values across the WIT boundary".into(),
        )),
        Val::ExternRef(_) => Err(ce::Error::UnsupportedFeature(
            "externref return values across the WIT boundary".into(),
        )),
        Val::AnyRef(_) => Err(ce::Error::UnsupportedFeature(
            "anyref return values across the WIT boundary".into(),
        )),
        Val::ExnRef(_) => Err(ce::Error::UnsupportedFeature(
            "exnref return values across the WIT boundary".into(),
        )),
        Val::ContRef(_) => Err(ce::Error::UnsupportedFeature(
            "contref return values across the WIT boundary".into(),
        )),
    }
}

fn val_type_to_core(t: &wasmtime::ValType) -> Option<ce::CoreValType> {
    use wasmtime::ValType;
    match t {
        ValType::I32 => Some(ce::CoreValType::I32),
        ValType::I64 => Some(ce::CoreValType::I64),
        ValType::F32 => Some(ce::CoreValType::F32),
        ValType::F64 => Some(ce::CoreValType::F64),
        ValType::V128 => Some(ce::CoreValType::V128),
        ValType::Ref(r) => {
            if r.heap_type().is_func() {
                Some(ce::CoreValType::Funcref)
            } else if r.heap_type().is_extern() {
                Some(ce::CoreValType::Externref)
            } else {
                None
            }
        }
    }
}

fn extern_type_of(ty: &wasmtime::ExternType) -> Option<ce::ExternalType> {
    use wasmtime::ExternType;
    match ty {
        ExternType::Func(ft) => {
            let params: Vec<ce::CoreValType> =
                ft.params().filter_map(|t| val_type_to_core(&t)).collect();
            let results: Vec<ce::CoreValType> =
                ft.results().filter_map(|t| val_type_to_core(&t)).collect();
            Some(ce::ExternalType::Function(ce::FuncType { params, results }))
        }
        ExternType::Memory(mt) => Some(ce::ExternalType::Memory(ce::MemoryType {
            min_pages: mt.minimum(),
            max_pages: mt.maximum(),
            shared: mt.is_shared(),
            is64: mt.is_64(),
        })),
        ExternType::Table(tt) => {
            let element = val_type_to_core(&tt.element().clone().into())?;
            Some(ce::ExternalType::Table(ce::TableType {
                element,
                min: tt.minimum() as u32,
                max: tt.maximum().map(|m| m as u32),
            }))
        }
        ExternType::Global(gt) => {
            let content = val_type_to_core(gt.content())?;
            Some(ce::ExternalType::Global(ce::GlobalType {
                content,
                mutable: matches!(gt.mutability(), wasmtime::Mutability::Var),
            }))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Free-function host trait impl.
// ---------------------------------------------------------------------------

impl ce::Host for CoreEngineHostView<'_> {
    fn query_engine_capabilities(&mut self) -> ce::EngineCapabilities {
        ce::EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: true,
            memory64: true,
            function_references: true,
            gc: true,
            exceptions: false,
            threads: false,
            simd: true,
            tail_call: true,
        }
    }

    fn compile(&mut self, bytes: Vec<u8>) -> Result<Resource<ce::Module>, ce::Error> {
        let inner = wasmtime::Module::from_binary(&self.engine, &bytes).map_err(compile_err)?;
        let handle = self.table.push(Module { inner }).map_err(io_err)?;
        Ok(to_wrapper::<Module, ce::Module>(&handle))
    }

    fn module_imports(
        &mut self,
        m: Resource<ce::Module>,
    ) -> Vec<(ce::ImportKey, ce::ExternalType)> {
        let key = to_wrapper::<ce::Module, Module>(&m);
        let Ok(m) = self.table.get(&key) else {
            return Vec::new();
        };
        m.inner
            .imports()
            .filter_map(|imp| {
                let ty = extern_type_of(&imp.ty())?;
                Some((
                    ce::ImportKey {
                        module: imp.module().to_string(),
                        name: imp.name().to_string(),
                    },
                    ty,
                ))
            })
            .collect()
    }

    fn module_exports(&mut self, m: Resource<ce::Module>) -> Vec<(String, ce::ExternalType)> {
        let key = to_wrapper::<ce::Module, Module>(&m);
        let Ok(m) = self.table.get(&key) else {
            return Vec::new();
        };
        m.inner
            .exports()
            .filter_map(|exp| {
                let ty = extern_type_of(&exp.ty())?;
                Some((exp.name().to_string(), ty))
            })
            .collect()
    }

    fn instantiate(
        &mut self,
        m: Resource<ce::Module>,
        imports: Vec<ce::ExternImport>,
    ) -> Result<Resource<ce::Instance>, ce::Error> {
        let key = to_wrapper::<ce::Module, Module>(&m);
        let inner_mod = self.table.get(&key).map_err(handle_err)?.inner.clone();

        // Function bindings need the dispatcher-frame v1 protocol. That
        // requires wiring a Send + 'static wasmtime callback that holds
        // the dispatcher Store — deferred until the callback closure
        // shape is worked out (wasmtime's Linker::func_new closures must
        // be Send + Sync + 'static, but our SharedStore is Arc<Mutex<>>
        // which is Send but requires per-callback lock management).
        for imp in &imports {
            if let ce::ExternBinding::Function(_) = &imp.binding {
                return Err(ce::Error::UnsupportedFeature(
                    "function-binding imports need dispatcher-frame v1 wiring — \
                     deferred to a follow-up. memory/table/global bindings work today."
                        .into(),
                ));
            }
        }

        // Pick the shared Store. If ANY import references a resource in
        // an existing Store, we MUST use that Store — wasmtime handles
        // panic across stores. If all imports agree on one Store, use it.
        // If imports disagree, error (can't merge stores).
        let shared_store = self.determine_import_store(&imports)?;
        let shared_store = shared_store.unwrap_or_else(|| new_shared_store(&self.engine));

        // Look up the imported wasmtime handles once so we don't hold
        // ResourceTable borrows during instantiate.
        let import_externs = self.resolve_import_externs(&inner_mod, &imports, &shared_store)?;

        let instance = {
            let mut store_guard = shared_store.lock().map_err(io_err)?;
            wasmtime::Instance::new(&mut *store_guard, &inner_mod, &import_externs)
                .map_err(uninstantiable_err)?
        };

        let handle = self
            .table
            .push(CoreInstance {
                store: shared_store,
                inner: instance,
            })
            .map_err(io_err)?;
        Ok(to_wrapper::<CoreInstance, ce::Instance>(&handle))
    }

    fn instance_export_func(
        &mut self,
        i: Resource<ce::Instance>,
        name: String,
    ) -> Result<Option<Resource<ce::Function>>, ce::Error> {
        let instance_rep = i.rep();
        let key = to_wrapper::<ce::Instance, CoreInstance>(&i);
        let ci = self.table.get(&key).map_err(handle_err)?;
        let store = ci.store.clone();
        let inner = ci.inner;
        let func_opt = {
            let mut s = store.lock().map_err(io_err)?;
            inner.get_func(&mut *s, &name)
        };
        let Some(func) = func_opt else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(FunctionRef {
                instance_id,
                store,
                func,
            })
            .map_err(io_err)?;
        Ok(Some(to_wrapper::<FunctionRef, ce::Function>(&handle)))
    }

    fn instance_export_memory(
        &mut self,
        i: Resource<ce::Instance>,
        name: String,
    ) -> Result<Option<Resource<ce::Memory>>, ce::Error> {
        let instance_rep = i.rep();
        let key = to_wrapper::<ce::Instance, CoreInstance>(&i);
        let ci = self.table.get(&key).map_err(handle_err)?;
        let store = ci.store.clone();
        let inner = ci.inner;
        let mem_opt = {
            let mut s = store.lock().map_err(io_err)?;
            inner.get_memory(&mut *s, &name)
        };
        let Some(memory) = mem_opt else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(MemoryRef {
                instance_id,
                store,
                memory,
            })
            .map_err(io_err)?;
        Ok(Some(to_wrapper::<MemoryRef, ce::Memory>(&handle)))
    }

    fn instance_export_table(
        &mut self,
        i: Resource<ce::Instance>,
        name: String,
    ) -> Result<Option<Resource<ce::Table>>, ce::Error> {
        let instance_rep = i.rep();
        let key = to_wrapper::<ce::Instance, CoreInstance>(&i);
        let ci = self.table.get(&key).map_err(handle_err)?;
        let store = ci.store.clone();
        let inner = ci.inner;
        let tbl_opt = {
            let mut s = store.lock().map_err(io_err)?;
            inner.get_table(&mut *s, &name)
        };
        let Some(table) = tbl_opt else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(TableRef {
                instance_id,
                store,
                table,
            })
            .map_err(io_err)?;
        Ok(Some(to_wrapper::<TableRef, ce::Table>(&handle)))
    }

    fn instance_export_global(
        &mut self,
        i: Resource<ce::Instance>,
        name: String,
    ) -> Result<Option<Resource<ce::Global>>, ce::Error> {
        let instance_rep = i.rep();
        let key = to_wrapper::<ce::Instance, CoreInstance>(&i);
        let ci = self.table.get(&key).map_err(handle_err)?;
        let store = ci.store.clone();
        let inner = ci.inner;
        let glob_opt = {
            let mut s = store.lock().map_err(io_err)?;
            inner.get_global(&mut *s, &name)
        };
        let Some(global) = glob_opt else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(GlobalRef {
                instance_id,
                store,
                global,
            })
            .map_err(io_err)?;
        Ok(Some(to_wrapper::<GlobalRef, ce::Global>(&handle)))
    }

    fn func_type_of(&mut self, f: Resource<ce::Function>) -> ce::FuncType {
        let empty = ce::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let key = to_wrapper::<ce::Function, FunctionRef>(&f);
        let Ok(fr) = self.table.get(&key) else {
            return empty;
        };
        let store = fr.store.clone();
        let func = fr.func;
        let Ok(s) = store.lock() else { return empty };
        let ty = func.ty(&*s);
        let params: Vec<ce::CoreValType> = ty.params().filter_map(|t| val_type_to_core(&t)).collect();
        let results: Vec<ce::CoreValType> = ty.results().filter_map(|t| val_type_to_core(&t)).collect();
        ce::FuncType { params, results }
    }

    fn call(
        &mut self,
        f: Resource<ce::Function>,
        args: Vec<ce::CoreValue>,
    ) -> Result<Vec<ce::CoreValue>, ce::Error> {
        let key = to_wrapper::<ce::Function, FunctionRef>(&f);
        let fr = self.table.get(&key).map_err(handle_err)?;
        let store = fr.store.clone();
        let func = fr.func;
        let mut s = store.lock().map_err(io_err)?;
        let ty = func.ty(&*s);
        let n_results = ty.results().len();
        let mut wasm_args: Vec<Val> = Vec::with_capacity(args.len());
        for a in args {
            wasm_args.push(value_to_val(a)?);
        }
        let mut wasm_results: Vec<Val> = vec![Val::I32(0); n_results];
        func.call(s.as_context_mut(), &wasm_args, &mut wasm_results)
            .map_err(trap_err)?;
        wasm_results.iter().map(val_to_value).collect()
    }

    fn memory_type_of(&mut self, m: Resource<ce::Memory>) -> ce::MemoryType {
        let default = ce::MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        };
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let Ok(mr) = self.table.get(&key) else {
            return default;
        };
        let store = mr.store.clone();
        let memory = mr.memory;
        let Ok(s) = store.lock() else { return default };
        let ty = memory.ty(&*s);
        ce::MemoryType {
            min_pages: ty.minimum(),
            max_pages: ty.maximum(),
            shared: ty.is_shared(),
            is64: ty.is_64(),
        }
    }

    fn memory_size_pages(&mut self, m: Resource<ce::Memory>) -> u64 {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let Ok(mr) = self.table.get(&key) else {
            return 0;
        };
        let store = mr.store.clone();
        let memory = mr.memory;
        let Ok(s) = store.lock() else { return 0 };
        memory.size(&*s)
    }

    fn memory_grow(
        &mut self,
        m: Resource<ce::Memory>,
        delta_pages: u64,
    ) -> Result<u64, ce::Error> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        let store = mr.store.clone();
        let memory = mr.memory;
        let mut s = store.lock().map_err(io_err)?;
        memory.grow(s.as_context_mut(), delta_pages).map_err(io_err)
    }

    fn memory_read(
        &mut self,
        m: Resource<ce::Memory>,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, ce::Error> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        let store = mr.store.clone();
        let memory = mr.memory;
        let s = store.lock().map_err(io_err)?;
        let start = usize::try_from(offset).map_err(io_err)?;
        let len = usize::try_from(length).map_err(io_err)?;
        let end = start
            .checked_add(len)
            .ok_or(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds))?;
        let data = memory.data(&*s);
        if end > data.len() {
            return Err(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds));
        }
        Ok(data[start..end].to_vec())
    }

    fn memory_write(
        &mut self,
        m: Resource<ce::Memory>,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), ce::Error> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        let store = mr.store.clone();
        let memory = mr.memory;
        let mut s = store.lock().map_err(io_err)?;
        let start = usize::try_from(offset).map_err(io_err)?;
        let end = start
            .checked_add(bytes.len())
            .ok_or(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds))?;
        let data = memory.data_mut(s.as_context_mut());
        if end > data.len() {
            return Err(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds));
        }
        data[start..end].copy_from_slice(&bytes);
        Ok(())
    }

    fn memory_read_u8(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u8, ce::Error> {
        let bytes = self.memory_read(m, o, 1)?;
        Ok(bytes[0])
    }
    fn memory_read_u16(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u16, ce::Error> {
        let bytes = self.memory_read(m, o, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
    fn memory_read_u32(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u32, ce::Error> {
        let b = self.memory_read(m, o, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn memory_read_u64(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u64, ce::Error> {
        let b = self.memory_read(m, o, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn memory_read_f32(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<f32, ce::Error> {
        Ok(f32::from_bits(self.memory_read_u32(m, o)?))
    }
    fn memory_read_f64(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<f64, ce::Error> {
        Ok(f64::from_bits(self.memory_read_u64(m, o)?))
    }

    fn memory_write_u8(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u8,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, vec![v])
    }
    fn memory_write_u16(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u16,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_u32(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u32,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_u64(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u64,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_f32(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: f32,
    ) -> Result<(), ce::Error> {
        self.memory_write_u32(m, o, v.to_bits())
    }
    fn memory_write_f64(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: f64,
    ) -> Result<(), ce::Error> {
        self.memory_write_u64(m, o, v.to_bits())
    }

    fn table_type_of(&mut self, t: Resource<ce::Table>) -> ce::TableType {
        let default = ce::TableType {
            element: ce::CoreValType::Funcref,
            min: 0,
            max: None,
        };
        let key = to_wrapper::<ce::Table, TableRef>(&t);
        let Ok(tr) = self.table.get(&key) else {
            return default;
        };
        let store = tr.store.clone();
        let tbl = tr.table;
        let Ok(s) = store.lock() else { return default };
        let ty = tbl.ty(&*s);
        let element = val_type_to_core(&ty.element().clone().into())
            .unwrap_or(ce::CoreValType::Funcref);
        ce::TableType {
            element,
            min: ty.minimum() as u32,
            max: ty.maximum().map(|m| m as u32),
        }
    }

    fn table_size(&mut self, t: Resource<ce::Table>) -> u32 {
        let key = to_wrapper::<ce::Table, TableRef>(&t);
        let Ok(tr) = self.table.get(&key) else {
            return 0;
        };
        let store = tr.store.clone();
        let tbl = tr.table;
        let Ok(s) = store.lock() else { return 0 };
        tbl.size(&*s) as u32
    }

    fn table_grow(
        &mut self,
        _t: Resource<ce::Table>,
        _delta: u32,
        _init: ce::CoreValue,
    ) -> Result<u32, ce::Error> {
        Err(ce::Error::UnsupportedFeature(
            "table-grow requires funcref/externref construction — deferred".into(),
        ))
    }

    fn table_get(&mut self, _t: Resource<ce::Table>, _i: u32) -> Result<ce::CoreValue, ce::Error> {
        Err(ce::Error::UnsupportedFeature(
            "table-get returns funcref/externref which don't cross the WIT boundary — deferred"
                .into(),
        ))
    }

    fn table_set(
        &mut self,
        _t: Resource<ce::Table>,
        _i: u32,
        _v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        Err(ce::Error::UnsupportedFeature(
            "table-set requires funcref/externref construction — deferred".into(),
        ))
    }

    fn global_type_of(&mut self, g: Resource<ce::Global>) -> ce::GlobalType {
        let default = ce::GlobalType {
            content: ce::CoreValType::I32,
            mutable: false,
        };
        let key = to_wrapper::<ce::Global, GlobalRef>(&g);
        let Ok(gr) = self.table.get(&key) else {
            return default;
        };
        let store = gr.store.clone();
        let global = gr.global;
        let Ok(s) = store.lock() else { return default };
        let ty = global.ty(&*s);
        let content = val_type_to_core(ty.content()).unwrap_or(ce::CoreValType::I32);
        ce::GlobalType {
            content,
            mutable: matches!(ty.mutability(), wasmtime::Mutability::Var),
        }
    }

    fn global_get(&mut self, g: Resource<ce::Global>) -> ce::CoreValue {
        let key = to_wrapper::<ce::Global, GlobalRef>(&g);
        let Ok(gr) = self.table.get(&key) else {
            return ce::CoreValue::I32(0);
        };
        let store = gr.store.clone();
        let global = gr.global;
        let Ok(mut s) = store.lock() else { return ce::CoreValue::I32(0) };
        let v = global.get(s.as_context_mut());
        val_to_value(&v).unwrap_or(ce::CoreValue::I32(0))
    }

    fn global_set(
        &mut self,
        g: Resource<ce::Global>,
        v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        let key = to_wrapper::<ce::Global, GlobalRef>(&g);
        let gr = self.table.get(&key).map_err(handle_err)?;
        let store = gr.store.clone();
        let global = gr.global;
        let mut s = store.lock().map_err(io_err)?;
        let val = value_to_val(v)?;
        global.set(s.as_context_mut(), val).map_err(io_err)
    }
}

// ---------------------------------------------------------------------------
// Cross-instance import resolution helpers.
// ---------------------------------------------------------------------------

impl CoreEngineHostView<'_> {
    /// Walk imports and pick the Store they all must share. Returns
    /// `Ok(None)` if imports carry no Store-owning resource (either
    /// empty or only function-bindings — which we reject earlier).
    /// Errors if imports disagree on which Store they belong to
    /// (cross-store composition would panic).
    fn determine_import_store(
        &self,
        imports: &[ce::ExternImport],
    ) -> Result<Option<SharedStore>, ce::Error> {
        let mut chosen: Option<SharedStore> = None;
        for imp in imports {
            let candidate = match &imp.binding {
                ce::ExternBinding::Memory(r) => {
                    let key = from_wrapper::<(), MemoryRef>(r.rep());
                    self.table.get(&key).ok().map(|mr| mr.store.clone())
                }
                ce::ExternBinding::Table(r) => {
                    let key = from_wrapper::<(), TableRef>(r.rep());
                    self.table.get(&key).ok().map(|tr| tr.store.clone())
                }
                ce::ExternBinding::Global(r) => {
                    let key = from_wrapper::<(), GlobalRef>(r.rep());
                    self.table.get(&key).ok().map(|gr| gr.store.clone())
                }
                ce::ExternBinding::Function(_) => None,
            };
            if let Some(cand) = candidate {
                match &chosen {
                    None => chosen = Some(cand),
                    Some(existing) if std::sync::Arc::ptr_eq(existing, &cand) => {}
                    Some(_) => {
                        return Err(unlinkable_err(
                            "imports reference resources from multiple stores — \
                             cross-store composition is not supported. All imported \
                             resources must originate from instances that share a Store."
                                .into(),
                        ));
                    }
                }
            }
        }
        Ok(chosen)
    }

    /// Resolve each import to a wasmtime::Extern in the order the
    /// module declares them.
    fn resolve_import_externs(
        &self,
        module: &wasmtime::Module,
        imports: &[ce::ExternImport],
        _store: &SharedStore,
    ) -> Result<Vec<wasmtime::Extern>, ce::Error> {
        let mut externs = Vec::with_capacity(module.imports().len());
        for module_imp in module.imports() {
            let mod_name = module_imp.module();
            let imp_name = module_imp.name();
            let found = imports
                .iter()
                .find(|i| i.key.module == mod_name && i.key.name == imp_name)
                .ok_or_else(|| {
                    unlinkable_err(format!(
                        "no binding provided for import {mod_name:?}::{imp_name:?}"
                    ))
                })?;
            let ext = match &found.binding {
                ce::ExternBinding::Memory(r) => {
                    let key = from_wrapper::<(), MemoryRef>(r.rep());
                    let mr = self.table.get(&key).map_err(handle_err)?;
                    wasmtime::Extern::Memory(mr.memory)
                }
                ce::ExternBinding::Table(r) => {
                    let key = from_wrapper::<(), TableRef>(r.rep());
                    let tr = self.table.get(&key).map_err(handle_err)?;
                    wasmtime::Extern::Table(tr.table)
                }
                ce::ExternBinding::Global(r) => {
                    let key = from_wrapper::<(), GlobalRef>(r.rep());
                    let gr = self.table.get(&key).map_err(handle_err)?;
                    wasmtime::Extern::Global(gr.global)
                }
                ce::ExternBinding::Function(_) => {
                    // Guarded before we reach here.
                    return Err(ce::Error::UnsupportedFeature(
                        "function-binding imports need dispatcher-frame v1 wiring".into(),
                    ));
                }
            };
            externs.push(ext);
        }
        Ok(externs)
    }
}

// ---------------------------------------------------------------------------
// Resource-drop hosts.
// ---------------------------------------------------------------------------

impl ce::HostModule for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Module>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Module, Module>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostInstance for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Instance>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Instance, CoreInstance>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostFunction for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Function>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Function, FunctionRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostMemory for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Memory>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostTable for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Table>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Table, TableRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostGlobal for CoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Global>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Global, GlobalRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostGuestDispatch for CoreEngineHostView<'_> {
    fn new(
        &mut self,
        dispatcher_instance: Resource<ce::Instance>,
        export_name: String,
    ) -> Resource<ce::GuestDispatch> {
        // Validate the dispatcher's dispatch export exists with the
        // required signature `(u64, u32) -> u32` per dispatcher-frame v1.
        // Constructor is infallible per WIT; return rep=0 on invalid
        // input so subsequent lookups trip invalid-handle.
        let instance_rep = dispatcher_instance.rep();
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return Resource::new_own(0);
        };
        let store = ci.store.clone();
        let inner = ci.inner;
        let Ok(mut s) = store.lock() else {
            return Resource::new_own(0);
        };
        let Some(dispatch_fn) = inner.get_func(&mut *s, &export_name) else {
            return Resource::new_own(0);
        };
        let ty = dispatch_fn.ty(&*s);
        let params: Vec<wasmtime::ValType> = ty.params().collect();
        let results: Vec<wasmtime::ValType> = ty.results().collect();
        let ok = params.len() == 2
            && matches!(params[0], wasmtime::ValType::I64)
            && matches!(params[1], wasmtime::ValType::I32)
            && results.len() == 1
            && matches!(results[0], wasmtime::ValType::I32);
        drop(s); // release the lock before we push into the table
        if !ok {
            return Resource::new_own(0);
        }
        let gd = GuestDispatch {
            dispatcher_instance_id: instance_rep,
            export_name,
        };
        match self.table.push(gd) {
            Ok(handle) => to_wrapper::<GuestDispatch, ce::GuestDispatch>(&handle),
            Err(_) => Resource::new_own(0),
        }
    }
    fn drop(&mut self, rep: Resource<ce::GuestDispatch>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::GuestDispatch, GuestDispatch>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
