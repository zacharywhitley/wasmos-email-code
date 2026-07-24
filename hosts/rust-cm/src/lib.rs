//! wit-bindgen-driven Rust implementation of `wasmcm:host/core-engine`.
//!
//! Purpose: provide the `wasmcm:host/core-engine` WIT interface as
//! wasmtime component-model imports, so adapter-wasm-cm (and other
//! consumers that speak this WIT) compose cleanly via `wac plug`.
//!
//! Pattern: WasiView-style projection. The caller's store-state type
//! implements `CoreEngineView` (yielding `&wasmtime::Engine` and
//! `&mut ResourceTable`); the bindgen macro projects into a
//! `CoreEngineHostView<'a>` that holds only those two fields. Each
//! resource wrapper (Module, CoreInstance, FunctionRef, ...) owns its
//! own wasmtime state, including a per-instance `Store<()>` — nested
//! Stores are a supported wasmtime pattern; instance-bound handles
//! reach their store via a two-step lookup.
//!
//! Note on Resource typing: bindgen generates marker types
//! (`ce::Module`, `ce::Instance`, ...) for the WIT resources; the
//! `with:` mapping to caller-owned types is rejected by bindgen
//! ("interface not referenced in target world") for this WIT shape.
//! Instead we push our own wrapper types into the ResourceTable and
//! cast at the `Resource<>` boundary via `.rep()` + `Resource::new_own`.
//! The rep u32 IS the ResourceTable key; the type parameter is a
//! compile-time convenience. `xrep()` helpers below make the casts
//! explicit and localized.
//!
//! Contrast with the sibling crate `wasmcm-host-rust` (`../rust/`):
//! that crate installs raw `env.host_*` core-Wasm imports on a
//! `wasmtime::Linker` for callers that instantiate
//! `wasmcm-runtime-guest.wasm` directly. This crate operates one
//! level up — component-model bindings against the same semantic ABI.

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
use resources::{CoreInstance, FunctionRef, GlobalRef, GuestDispatch, MemoryRef, Module, TableRef};

/// State a caller's store-data type must expose to satisfy the host
/// trait bounds. Modeled after `wasmtime_wasi::WasiView`.
pub trait CoreEngineView: Send {
    fn engine(&self) -> &wasmtime::Engine;
    fn table(&mut self) -> &mut ResourceTable;
}

/// Install `wasmcm:host/core-engine` into a `wasmtime::component::Linker`.
///
/// # Errors
///
/// Returns the wasmtime error if the bindgen-generated `add_to_linker`
/// call fails (e.g. a name collides with something already registered).
pub fn add_to_linker<T: CoreEngineView + 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    ce::add_to_linker::<T, CoreEngineHost>(linker, |state| {
        // Engine is a cheap Arc clone; done before the mutable borrow
        // of table so the two borrows don't overlap.
        let engine = state.engine().clone();
        let table = state.table();
        CoreEngineHostView { engine, table }
    })
}

/// Backward-compatible alias.
pub use add_to_linker as install_in_linker;

/// Backward-compatible trait for callers that used the older name.
pub trait CoreEngineStoreState: CoreEngineView {
    fn resource_table(&mut self) -> &mut ResourceTable;
}

impl<T: CoreEngineView> CoreEngineStoreState for T {
    fn resource_table(&mut self) -> &mut ResourceTable {
        self.table()
    }
}

/// Marker for the `HasData` projection.
pub struct CoreEngineHost;

impl wasmtime::component::HasData for CoreEngineHost {
    type Data<'a> = CoreEngineHostView<'a>;
}

/// The projected view the bindgen-generated trait methods run against.
/// Holds only the two things every op needs: the engine (for compiling
/// modules) and the resource table (for looking up state).
pub struct CoreEngineHostView<'a> {
    pub engine: wasmtime::Engine,
    pub table: &'a mut ResourceTable,
}

// ---------------------------------------------------------------------------
// Resource<T> rep casts.
//
// Bindgen-generated marker types (ce::Module, ce::Instance, ...) are
// what appear in trait signatures. Our wrapper types (Module, CoreInstance,
// ...) are what's stored in the ResourceTable. Both share the same u32
// rep. These helpers make the casts explicit.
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
        if !imports.is_empty() {
            // Cross-instance imports require refactoring CoreInstance to
            // share Store<()> across instances via Rc<RefCell<>>.
            // wasmtime Instance/Func/Memory/Table/Global handles are
            // Store-bound; passing them across stores panics. Our current
            // owned-Store-per-CoreInstance design (matching wasi-io's
            // pattern) cannot accept function/memory/table/global
            // bindings from a different CoreInstance. See
            // `guest_dispatch.rs` for the required refactor.
            //
            // The guest-dispatch RESOURCE constructor and dispatcher-
            // frame layout helpers ARE real (see HostGuestDispatch below
            // and guest_dispatch::frame_layout / frame_offsets). Wiring
            // them into instantiate is the follow-up.
            return Err(ce::Error::UnsupportedFeature(
                "instantiate with non-empty imports requires shared-Store \
                 refactor of CoreInstance — see hosts/rust-cm/src/guest_dispatch.rs \
                 for the pattern. GuestDispatch resource + frame-layout \
                 helpers land in this iteration; the shared-Store refactor \
                 is next."
                    .into(),
            ));
        }
        let key = to_wrapper::<ce::Module, Module>(&m);
        let inner_mod = self.table.get(&key).map_err(handle_err)?.inner.clone();
        let mut store = wasmtime::Store::new(&self.engine, ());
        let inner =
            wasmtime::Instance::new(&mut store, &inner_mod, &[]).map_err(uninstantiable_err)?;
        let handle = self
            .table
            .push(CoreInstance { store, inner })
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
        let ci = self.table.get_mut(&key).map_err(handle_err)?;
        let Some(func) = ci.inner.get_func(&mut ci.store, &name) else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(FunctionRef { instance_id, func })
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
        let ci = self.table.get_mut(&key).map_err(handle_err)?;
        let Some(memory) = ci.inner.get_memory(&mut ci.store, &name) else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(MemoryRef {
                instance_id,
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
        let ci = self.table.get_mut(&key).map_err(handle_err)?;
        let Some(table) = ci.inner.get_table(&mut ci.store, &name) else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(TableRef { instance_id, table })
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
        let ci = self.table.get_mut(&key).map_err(handle_err)?;
        let Some(global) = ci.inner.get_global(&mut ci.store, &name) else {
            return Ok(None);
        };
        let instance_id = from_wrapper::<(), CoreInstance>(instance_rep);
        let handle = self
            .table
            .push(GlobalRef {
                instance_id,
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
        let instance_rep = fr.instance_id.rep();
        let func = fr.func;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return empty;
        };
        let ty = func.ty(&ci.store);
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
        let instance_rep = fr.instance_id.rep();
        let func = fr.func;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let ci = self.table.get_mut(&ci_key).map_err(handle_err)?;
        let ty = func.ty(&ci.store);
        let n_results = ty.results().len();
        let mut wasm_args: Vec<Val> = Vec::with_capacity(args.len());
        for a in args {
            wasm_args.push(value_to_val(a)?);
        }
        let mut wasm_results: Vec<Val> = vec![Val::I32(0); n_results];
        func.call(ci.store.as_context_mut(), &wasm_args, &mut wasm_results)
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
        let instance_rep = mr.instance_id.rep();
        let memory = mr.memory;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return default;
        };
        let ty = memory.ty(&ci.store);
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
        let instance_rep = mr.instance_id.rep();
        let memory = mr.memory;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return 0;
        };
        memory.size(&ci.store)
    }

    fn memory_grow(
        &mut self,
        m: Resource<ce::Memory>,
        delta_pages: u64,
    ) -> Result<u64, ce::Error> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        let instance_rep = mr.instance_id.rep();
        let memory = mr.memory;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let ci = self.table.get_mut(&ci_key).map_err(handle_err)?;
        memory
            .grow(ci.store.as_context_mut(), delta_pages)
            .map_err(io_err)
    }

    fn memory_read(
        &mut self,
        m: Resource<ce::Memory>,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, ce::Error> {
        let key = to_wrapper::<ce::Memory, MemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        let instance_rep = mr.instance_id.rep();
        let memory = mr.memory;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let ci = self.table.get(&ci_key).map_err(handle_err)?;
        let start = usize::try_from(offset).map_err(io_err)?;
        let len = usize::try_from(length).map_err(io_err)?;
        let end = start
            .checked_add(len)
            .ok_or(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds))?;
        let data = memory.data(&ci.store);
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
        let instance_rep = mr.instance_id.rep();
        let memory = mr.memory;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let ci = self.table.get_mut(&ci_key).map_err(handle_err)?;
        let start = usize::try_from(offset).map_err(io_err)?;
        let end = start
            .checked_add(bytes.len())
            .ok_or(ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds))?;
        let data = memory.data_mut(ci.store.as_context_mut());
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
        let instance_rep = tr.instance_id.rep();
        let tbl = tr.table;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return default;
        };
        let ty = tbl.ty(&ci.store);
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
        let instance_rep = tr.instance_id.rep();
        let tbl = tr.table;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return 0;
        };
        tbl.size(&ci.store) as u32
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
        let instance_rep = gr.instance_id.rep();
        let global = gr.global;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get(&ci_key) else {
            return default;
        };
        let ty = global.ty(&ci.store);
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
        let instance_rep = gr.instance_id.rep();
        let global = gr.global;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get_mut(&ci_key) else {
            return ce::CoreValue::I32(0);
        };
        let v = global.get(ci.store.as_context_mut());
        val_to_value(&v).unwrap_or(ce::CoreValue::I32(0))
    }

    fn global_set(
        &mut self,
        g: Resource<ce::Global>,
        v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        let key = to_wrapper::<ce::Global, GlobalRef>(&g);
        let gr = self.table.get(&key).map_err(handle_err)?;
        let instance_rep = gr.instance_id.rep();
        let global = gr.global;
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let ci = self.table.get_mut(&ci_key).map_err(handle_err)?;
        let val = value_to_val(v)?;
        global.set(ci.store.as_context_mut(), val).map_err(io_err)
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
        // If validation fails we still return a resource (constructor
        // signature is infallible), but with rep=0 so subsequent lookups
        // trip invalid-handle. This is the same pattern used elsewhere
        // for infallible constructors that need contract validation.
        let instance_rep = dispatcher_instance.rep();
        let ci_key = from_wrapper::<(), CoreInstance>(instance_rep);
        let Ok(ci) = self.table.get_mut(&ci_key) else {
            return Resource::new_own(0);
        };
        let Some(dispatch_fn) = ci.inner.get_func(&mut ci.store, &export_name) else {
            return Resource::new_own(0);
        };
        let ty = dispatch_fn.ty(&ci.store);
        let params: Vec<wasmtime::ValType> = ty.params().collect();
        let results: Vec<wasmtime::ValType> = ty.results().collect();
        let ok = params.len() == 2
            && matches!(params[0], wasmtime::ValType::I64)
            && matches!(params[1], wasmtime::ValType::I32)
            && results.len() == 1
            && matches!(results[0], wasmtime::ValType::I32);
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
