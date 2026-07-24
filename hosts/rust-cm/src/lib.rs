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
//! Function bindings (`extern-binding::function(func-binding)`) wire
//! through the dispatcher-frame v1 protocol. Because the WIT
//! `func-binding` record carries only `%type + callback-id` — no
//! reference to which dispatcher owns the callback — the host needs
//! an ambient "current dispatcher" slot. Callers that want function-
//! binding support install the linker via
//! [`add_to_linker_with_dispatch`], passing a [`DispatcherRegistry`]
//! that both `HostGuestDispatch::new` (writes) and `Host::instantiate`
//! (reads) share.

use std::sync::Arc;
use wasmtime::component::{Linker, Resource, ResourceTable};
use wasmtime::{AsContextMut, Caller, Val};

pub mod component_runtime;
pub mod embedder;
pub mod guest_dispatch;
pub mod resources;

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "wasmcm-host-full",
    });
}

use bindings::wasmcm::host::component_runtime as cr;
use bindings::wasmcm::host::core_engine as ce;
use bindings::wasmcm::host::types as crt;
use component_runtime::{ComponentRes, InstanceRes, RuntimeGuest};
use guest_dispatch::{encode_frame, decode_frame, frame_layout};
pub use resources::{new_dispatcher_registry, ActiveDispatcher, DispatcherRegistry};
use resources::{
    new_shared_store, CoreInstance, FunctionRef, GlobalRef, GuestDispatch, MemoryRef, Module,
    SharedStore, TableRef,
};

/// State a caller's store-data type must expose to satisfy the host
/// trait bounds. Modeled after `wasmtime_wasi::WasiView`.
///
/// The `dispatcher_registry` method is optional and defaults to
/// `None`; only callers that plan to load modules with function-
/// binding imports need to override it and hold a persistent
/// [`DispatcherRegistry`] on their store state.
pub trait CoreEngineView: Send {
    fn engine(&self) -> &wasmtime::Engine;
    fn table(&mut self) -> &mut ResourceTable;
    /// Return a clone of the persistent dispatcher registry. Default
    /// implementation returns `None`: function-binding imports on
    /// `Host::instantiate` will error with a clear Unlinkable
    /// message. To enable them, override this method to return a
    /// registry that lives on the store state.
    fn dispatcher_registry(&self) -> Option<DispatcherRegistry> {
        None
    }

    /// Return a clone of the persistent runtime-guest handle used by
    /// the component-runtime interface. Default returns `None`:
    /// component-runtime ops error with a clear Unsupported message.
    /// To enable, override this method to return a `RuntimeGuest`
    /// (typically constructed once and cloned) that lives on the
    /// store state.
    fn runtime_guest(&self) -> Option<component_runtime::RuntimeGuest> {
        None
    }
}

/// Install the host trait implementation on a wasmtime Linker.
/// Function-binding imports are supported when `T::dispatcher_registry`
/// returns `Some(...)`.
pub fn add_to_linker<T: CoreEngineView + 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    ce::add_to_linker::<T, CoreEngineHost>(linker, |state: &mut T| {
        let engine = state.engine().clone();
        let dispatcher = state.dispatcher_registry();
        let table = state.table();
        CoreEngineHostView { engine, table, dispatcher }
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
    /// Optional dispatcher registry. When present, function-binding
    /// imports route callback invocations through the currently-
    /// registered dispatcher. When absent, function-binding imports
    /// return Unsupported.
    pub dispatcher: Option<DispatcherRegistry>,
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

        // Determine whether we need dispatcher wiring. If any import
        // is a function-binding, we need an ambient dispatcher — look
        // up its instance in the ResourceTable and stash the Instance
        // + memory + typed funcs we'll need inside each callback.
        let function_bindings_present = imports
            .iter()
            .any(|i| matches!(i.binding, ce::ExternBinding::Function(_)));

        // Pick the shared Store. If ANY import references a resource in
        // an existing Store, we MUST use that Store — wasmtime handles
        // panic across stores. If all imports agree on one Store, use it.
        // If imports disagree, error (can't merge stores).
        let mut shared_store = self.determine_import_store(&imports)?;

        // If function bindings are present, discover the dispatcher via
        // the ambient registry. The dispatcher's Store MUST be shared
        // with this instance's Store (same wac-plug composition).
        let dispatcher_ctx = if function_bindings_present {
            Some(self.resolve_dispatcher_context(&mut shared_store)?)
        } else {
            None
        };

        let shared_store = shared_store.unwrap_or_else(|| new_shared_store(&self.engine));

        // Look up the imported wasmtime handles once so we don't hold
        // ResourceTable borrows during instantiate.
        let import_externs = self.resolve_import_externs(
            &inner_mod,
            &imports,
            &shared_store,
            dispatcher_ctx.as_ref(),
        )?;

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

    /// Discover the currently-registered dispatcher's Instance handle.
    /// Errors if the caller didn't install via
    /// [`crate::add_to_linker_with_dispatch`] or if no dispatcher has
    /// been registered via `HostGuestDispatch::new`.
    ///
    /// If `chosen_store` is None (no imports carried a Store yet), sets
    /// it to the dispatcher's Store. Errors if `chosen_store` is set
    /// and disagrees with the dispatcher's Store (cross-Store).
    fn resolve_dispatcher_context(
        &self,
        chosen_store: &mut Option<SharedStore>,
    ) -> Result<DispatcherContext, ce::Error> {
        let registry = self.dispatcher.as_ref().ok_or_else(|| {
            unlinkable_err(
                "function-binding imports require the linker to be installed via \
                 add_to_linker_with_dispatch(registry). Without a DispatcherRegistry, \
                 the host has no way to route callback invocations."
                    .to_string(),
            )
        })?;
        let active = registry
            .lock()
            .map_err(io_err)?
            .clone()
            .ok_or_else(|| {
                unlinkable_err(
                    "function-binding import requires a registered dispatcher — \
                     call GuestDispatch::new(instance, \"wasmcm_dispatch\") before \
                     instantiate."
                        .to_string(),
                )
            })?;
        // Look up the dispatcher's CoreInstance in the ResourceTable
        // and copy out the Instance handle + shared store.
        let key = from_wrapper::<(), CoreInstance>(active.instance_rep);
        let ci = self.table.get(&key).map_err(handle_err)?;
        let dispatcher_store = ci.store.clone();
        let dispatcher_inst = ci.inner;

        // Reconcile stores.
        match chosen_store {
            None => *chosen_store = Some(dispatcher_store.clone()),
            Some(existing) if Arc::ptr_eq(existing, &dispatcher_store) => {}
            Some(_) => {
                return Err(unlinkable_err(
                    "the dispatcher instance is in a different Store from an already-\
                     resolved import — all instances participating in a wac-plug \
                     composition must share a Store."
                        .to_string(),
                ));
            }
        }

        Ok(DispatcherContext {
            instance: dispatcher_inst,
            export_name: active.export_name,
        })
    }

    /// Resolve each import to a wasmtime::Extern in the order the
    /// module declares them.
    fn resolve_import_externs(
        &self,
        module: &wasmtime::Module,
        imports: &[ce::ExternImport],
        store: &SharedStore,
        dispatcher_ctx: Option<&DispatcherContext>,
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
                ce::ExternBinding::Function(fb) => {
                    let dctx = dispatcher_ctx.ok_or_else(|| unlinkable_err(
                        "function-binding import present but no dispatcher context".into(),
                    ))?;
                    let func = build_dispatch_callback(
                        store,
                        dctx.instance,
                        dctx.export_name.clone(),
                        fb.callback_id,
                        fb.type_.clone(),
                    )?;
                    wasmtime::Extern::Func(func)
                }
            };
            externs.push(ext);
        }
        Ok(externs)
    }
}

/// Info the host needs at instantiate-time to wire a function-binding
/// callback: the dispatcher's Instance handle + the export name that
/// speaks the dispatcher-frame v1 protocol.
struct DispatcherContext {
    instance: wasmtime::Instance,
    export_name: String,
}

/// Convert a `ce::CoreValType` sequence into a `wasmtime::FuncType`.
fn func_type_from_core(
    engine: &wasmtime::Engine,
    params: &[ce::CoreValType],
    results: &[ce::CoreValType],
) -> wasmtime::FuncType {
    let p: Vec<wasmtime::ValType> = params.iter().map(core_to_val_type).collect();
    let r: Vec<wasmtime::ValType> = results.iter().map(core_to_val_type).collect();
    wasmtime::FuncType::new(engine, p, r)
}

fn core_to_val_type(t: &ce::CoreValType) -> wasmtime::ValType {
    match t {
        ce::CoreValType::I32 => wasmtime::ValType::I32,
        ce::CoreValType::I64 => wasmtime::ValType::I64,
        ce::CoreValType::F32 => wasmtime::ValType::F32,
        ce::CoreValType::F64 => wasmtime::ValType::F64,
        ce::CoreValType::V128 => wasmtime::ValType::V128,
        // MVP: null-ref only. Real funcref/externref support requires
        // resolving the ref against wasmtime's handle tables — deferred.
        ce::CoreValType::Funcref => wasmtime::ValType::FUNCREF,
        ce::CoreValType::Externref => wasmtime::ValType::EXTERNREF,
    }
}

/// Build the wasmtime::Func that acts as the guest-facing callback.
/// The callback body:
///   1. Encodes args into a dispatcher-frame v1 byte buffer.
///   2. Calls dispatcher.wasmcm_alloc to reserve arg storage.
///   3. Writes the encoded bytes to dispatcher.memory.
///   4. Calls dispatcher.wasmcm_dispatch(callback_id, arg_ptr).
///   5. Reads result bytes from dispatcher.memory at the returned ptr.
///   6. Decodes bytes into wasmtime::Val outputs.
///   7. Frees the result and arg buffers.
///
/// The closure is `Send + Sync + 'static` — captures are:
///   - `dispatch_inst: wasmtime::Instance` (Copy)
///   - `export_name: String` (owned)
///   - `callback_id: u64` (Copy)
///   - `params: Vec<CoreValType>` + `results: Vec<CoreValType>` (owned)
///
/// The callback receives `Caller<'_, ()>` from wasmtime at invocation
/// time — that's `AsContextMut` for the Store the callback runs in,
/// which (by the shared-Store invariant) is the same Store the
/// dispatcher lives in.
fn build_dispatch_callback(
    store: &SharedStore,
    dispatch_inst: wasmtime::Instance,
    export_name: String,
    callback_id: u64,
    ty: ce::FuncType,
) -> Result<wasmtime::Func, ce::Error> {
    let store_guard = store.lock().map_err(io_err)?;
    let engine = store_guard.engine().clone();
    let ft = func_type_from_core(&engine, &ty.params, &ty.results);
    drop(store_guard);

    let params = ty.params;
    let results_ty = ty.results;

    let mut store_guard = store.lock().map_err(io_err)?;
    let func = wasmtime::Func::new(
        &mut *store_guard,
        ft,
        move |mut caller: Caller<'_, ()>, args: &[Val], results: &mut [Val]| {
            invoke_dispatch(
                &mut caller,
                dispatch_inst,
                &export_name,
                callback_id,
                &params,
                &results_ty,
                args,
                results,
            )
        },
    );
    Ok(func)
}

fn invoke_dispatch(
    caller: &mut Caller<'_, ()>,
    dispatch_inst: wasmtime::Instance,
    export_name: &str,
    callback_id: u64,
    params: &[ce::CoreValType],
    results_ty: &[ce::CoreValType],
    args: &[Val],
    results: &mut [Val],
) -> wasmtime::Result<()> {
    // wasmtime API surfaces its own error type; propagate directly
    // via `?` without an intermediate anyhow wrapper.
    let alloc = dispatch_inst
        .get_typed_func::<(u32, u32), u32>(&mut *caller, "wasmcm_alloc")?;
    let dispatch = dispatch_inst
        .get_typed_func::<(u64, u32), u32>(&mut *caller, export_name)?;
    let free = dispatch_inst
        .get_typed_func::<(u32, u32), ()>(&mut *caller, "wasmcm_free")?;
    let memory = dispatch_inst
        .get_memory(&mut *caller, "memory")
        .ok_or_else(|| wasmtime::Error::msg("dispatcher missing memory export"))?;

    let (arg_size, arg_align) = frame_layout(params);
    let arg_ptr: u32 = if arg_size == 0 {
        0
    } else {
        let p = alloc.call(&mut *caller, (arg_size, arg_align))?;
        let encoded = encode_frame(args, params);
        memory.write(&mut *caller, p as usize, &encoded)?;
        p
    };

    let result_ptr = dispatch.call(&mut *caller, (callback_id, arg_ptr))?;

    let (result_size, _result_align) = frame_layout(results_ty);
    if result_size > 0 {
        let mut buf = vec![0u8; result_size as usize];
        memory.read(&*caller, result_ptr as usize, &mut buf)?;
        decode_frame(&buf, results_ty, results);
        // Free result buffer per dispatcher-frame v1 step 6.
        free.call(&mut *caller, (result_ptr, result_size))?;
    }

    // Free arg buffer per step 7 (only if we allocated one).
    if arg_size > 0 {
        free.call(&mut *caller, (arg_ptr, arg_size))?;
    }

    Ok(())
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
        // If a DispatcherRegistry is available (linker was installed
        // via add_to_linker_with_dispatch), register the dispatcher
        // ambiently so subsequent Host::instantiate calls with
        // function-binding imports can look it up. Silently accepted
        // if no registry — the resource is still returned but
        // function-binding imports will error at instantiate time.
        if let Some(registry) = &self.dispatcher {
            if let Ok(mut slot) = registry.lock() {
                *slot = Some(ActiveDispatcher {
                    instance_rep,
                    export_name: export_name.clone(),
                });
            }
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

// ---------------------------------------------------------------------------
// component-runtime — high-level CM host contract.
//
// Separate view/projection from CoreEngineHostView because the state is
// different: this view holds a shared RuntimeGuest handle (an Arc<Mutex<
// HostedLinker>> wrapper) instead of an Engine + dispatcher registry.
// ---------------------------------------------------------------------------

pub struct ComponentRuntimeHost;

impl wasmtime::component::HasData for ComponentRuntimeHost {
    type Data<'a> = ComponentRuntimeHostView<'a>;
}

pub struct ComponentRuntimeHostView<'a> {
    pub table: &'a mut ResourceTable,
    pub runtime_guest: Option<RuntimeGuest>,
}

/// Install the wasmcm:host/component-runtime host trait implementation
/// on a wasmtime Linker. Requires the caller's store-state type `T` to
/// return a `RuntimeGuest` from `CoreEngineView::runtime_guest()` —
/// otherwise the impl returns Unsupported for all component-runtime ops.
///
/// # Errors
/// Returns any wasmtime error surfaced during linker registration.
pub fn add_component_runtime_to_linker<T: CoreEngineView + 'static>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    cr::add_to_linker::<T, ComponentRuntimeHost>(linker, |state: &mut T| {
        let runtime_guest = state.runtime_guest();
        ComponentRuntimeHostView {
            table: state.table(),
            runtime_guest,
        }
    })
}

impl cr::Host for ComponentRuntimeHostView<'_> {
    fn compile(&mut self, bytes: Vec<u8>) -> Result<Resource<cr::Component>, ce::Error> {
        let rg = self
            .runtime_guest
            .as_ref()
            .ok_or_else(|| component_runtime::unsupported(
                "component-runtime requires CoreEngineView::runtime_guest() to return Some(RuntimeGuest); override on your store state",
            ))?;
        let handle = rg
            .parse_component(&bytes)
            .map_err(component_runtime::compile_err)?;
        let key = self
            .table
            .push(ComponentRes { component_handle: handle })
            .map_err(component_runtime::io_err)?;
        Ok(to_wrapper::<ComponentRes, cr::Component>(&key))
    }

    fn instantiate(
        &mut self,
        c: Resource<cr::Component>,
        caps: Vec<crt::Capability>,
    ) -> Result<Resource<cr::Instance>, ce::Error> {
        if !caps.is_empty() {
            return Err(component_runtime::unsupported(
                "capability translation is a follow-up; MVP requires empty caps",
            ));
        }
        let c_key = to_wrapper::<cr::Component, ComponentRes>(&c);
        let comp = self
            .table
            .get(&c_key)
            .map_err(|_| ce::Error::InvalidHandle)?;
        let rg = self
            .runtime_guest
            .as_ref()
            .ok_or_else(|| component_runtime::unsupported(
                "component-runtime requires CoreEngineView::runtime_guest() to return Some(RuntimeGuest)",
            ))?;
        let inst_handle = rg
            .instantiate_component(comp.component_handle)
            .map_err(component_runtime::uninstantiable_err)?;
        let key = self
            .table
            .push(InstanceRes {
                component_handle: comp.component_handle,
                instance_handle: inst_handle,
            })
            .map_err(component_runtime::io_err)?;
        Ok(to_wrapper::<InstanceRes, cr::Instance>(&key))
    }

    fn invoke(
        &mut self,
        i: Resource<cr::Instance>,
        export_name: String,
        args: Vec<crt::Value>,
    ) -> Result<Vec<crt::Value>, ce::Error> {
        if !args.is_empty() {
            return Err(component_runtime::unsupported(
                "invoke arg marshalling is a Phase 4 follow-up; MVP supports empty-args exports",
            ));
        }
        let i_key = to_wrapper::<cr::Instance, InstanceRes>(&i);
        let inst = self
            .table
            .get(&i_key)
            .map_err(|_| ce::Error::InvalidHandle)?;
        let rg = self
            .runtime_guest
            .as_ref()
            .ok_or_else(|| component_runtime::unsupported(
                "component-runtime requires CoreEngineView::runtime_guest() to return Some(RuntimeGuest)",
            ))?;
        let raw = rg
            .call_export_empty(inst.instance_handle, &export_name)
            .map_err(component_runtime::io_err)?;
        // Result decode from raw frame bytes: MVP returns empty. Real
        // decode is Phase 4 codec follow-up.
        let _ = raw;
        Ok(Vec::new())
    }

    fn component_export_names(&mut self, _c: Resource<cr::Component>) -> Vec<String> {
        // Runtime-guest doesn't expose component-level export enumeration
        // separately from instance introspection. Return empty for MVP;
        // follow-up would require an upstream `wasmcm_component_export_names`.
        Vec::new()
    }

    fn instance_export_names(&mut self, _i: Resource<cr::Instance>) -> Vec<String> {
        // Same status — runtime-guest exposes wasmcm_instance_export_count
        // / _name but that requires per-index iteration through the
        // HostedLinker. Deferred.
        Vec::new()
    }
}

impl cr::HostComponent for ComponentRuntimeHostView<'_> {
    fn drop(&mut self, rep: Resource<cr::Component>) -> wasmtime::Result<()> {
        let key = to_wrapper::<cr::Component, ComponentRes>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}

impl cr::HostInstance for ComponentRuntimeHostView<'_> {
    fn drop(&mut self, rep: Resource<cr::Instance>) -> wasmtime::Result<()> {
        let key = to_wrapper::<cr::Instance, InstanceRes>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
