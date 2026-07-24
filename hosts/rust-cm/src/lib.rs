//! wit-bindgen-driven Rust implementation of `wasmcm:host/core-engine`.
//!
//! Purpose: provide the `wasmcm:host/core-engine` WIT interface as
//! wasmtime component-model imports, so adapter-wasm-cm (and other
//! consumers that speak this WIT) compose cleanly via `wac plug`.
//!
//! Status: SCAFFOLD. wit-bindgen accepts the WIT and generates the
//! host traits. Every trait method currently returns
//! `error::unsupported-feature`; real wasmtime-backed implementations
//! land in follow-up iterations. See the module docstring in
//! `guest_dispatch.rs` for why the callback-forwarding protocol is
//! deferred, and the commit message for the Store-context wiring gap
//! that blocks the introspection and memory-op impls.
//!
//! Contrast with the sibling crate `wasmcm-host-rust` (`../rust/`):
//! that crate installs raw `env.host_*` core-Wasm imports on a
//! `wasmtime::Linker` for callers that instantiate
//! `wasmcm-runtime-guest.wasm` directly. This crate operates one
//! level up — component-model bindings against the same semantic ABI.

use wasmtime::component::{Linker, Resource, ResourceTable};

mod guest_dispatch;

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/core-engine.wit",
        world: "wasmcm-host-core-engine",
    });
}

use bindings::wasmcm::host::core_engine as ce;

/// State a store must expose to satisfy the host trait bounds. The caller
/// supplies its own state type, then implements this trait to hand back
/// the shared wasmtime `Engine` used to compile modules and the resource
/// table backing this interface's resources.
pub trait CoreEngineStoreState: Send + Sized {
    fn engine(&self) -> &wasmtime::Engine;
    fn resource_table(&mut self) -> &mut ResourceTable;
}

/// Install `wasmcm:host/core-engine` into a `wasmtime::component::Linker`.
///
/// # Errors
///
/// Returns the wasmtime error if the bindgen-generated
/// `add_to_linker` call fails (e.g. a name collides with something
/// already registered).
pub fn install_in_linker<T: CoreEngineStoreState + 'static>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    ce::add_to_linker::<T, HasCoreEngineHost<T>>(linker, |state| CoreEngineHost { state })
}

/// Marker impl of `wasmtime::component::HasData` — projects the caller's
/// state into a `CoreEngineHost<'a, T>` at each import invocation.
pub struct HasCoreEngineHost<T>(std::marker::PhantomData<T>);

impl<T: CoreEngineStoreState + 'static> wasmtime::component::HasData for HasCoreEngineHost<T> {
    type Data<'a> = CoreEngineHost<'a, T>;
}

/// Adapter over a caller store-state that satisfies the wit-bindgen host traits.
pub struct CoreEngineHost<'a, T: CoreEngineStoreState> {
    #[allow(dead_code)]
    state: &'a mut T,
}

fn unsupported<T>(op: &str) -> Result<T, ce::Error> {
    Err(ce::Error::UnsupportedFeature(format!(
        "{op}: not implemented in this iteration (scaffold-only wit-bindgen port)"
    )))
}

// ---------------------------------------------------------------------------
// Free-function host trait impl.
// ---------------------------------------------------------------------------

impl<T: CoreEngineStoreState> ce::Host for CoreEngineHost<'_, T> {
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

    fn compile(&mut self, _bytes: Vec<u8>) -> Result<Resource<ce::Module>, ce::Error> {
        unsupported("compile")
    }

    fn module_imports(
        &mut self,
        _m: Resource<ce::Module>,
    ) -> Vec<(ce::ImportKey, ce::ExternalType)> {
        Vec::new()
    }

    fn module_exports(&mut self, _m: Resource<ce::Module>) -> Vec<(String, ce::ExternalType)> {
        Vec::new()
    }

    fn instantiate(
        &mut self,
        _m: Resource<ce::Module>,
        _imports: Vec<ce::ExternImport>,
    ) -> Result<Resource<ce::Instance>, ce::Error> {
        unsupported("instantiate")
    }

    fn instance_export_func(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Function>>, ce::Error> {
        unsupported("instance-export-func")
    }

    fn instance_export_memory(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Memory>>, ce::Error> {
        unsupported("instance-export-memory")
    }

    fn instance_export_table(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Table>>, ce::Error> {
        unsupported("instance-export-table")
    }

    fn instance_export_global(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Global>>, ce::Error> {
        unsupported("instance-export-global")
    }

    fn func_type_of(&mut self, _f: Resource<ce::Function>) -> ce::FuncType {
        ce::FuncType {
            params: vec![],
            results: vec![],
        }
    }

    fn call(
        &mut self,
        _f: Resource<ce::Function>,
        _args: Vec<ce::CoreValue>,
    ) -> Result<Vec<ce::CoreValue>, ce::Error> {
        unsupported("call")
    }

    fn memory_type_of(&mut self, _m: Resource<ce::Memory>) -> ce::MemoryType {
        ce::MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    fn memory_size_pages(&mut self, _m: Resource<ce::Memory>) -> u64 {
        0
    }

    fn memory_grow(
        &mut self,
        _m: Resource<ce::Memory>,
        _delta_pages: u64,
    ) -> Result<u64, ce::Error> {
        unsupported("memory-grow")
    }

    fn memory_read(
        &mut self,
        _m: Resource<ce::Memory>,
        _offset: u64,
        _length: u64,
    ) -> Result<Vec<u8>, ce::Error> {
        unsupported("memory-read")
    }

    fn memory_write(
        &mut self,
        _m: Resource<ce::Memory>,
        _offset: u64,
        _bytes: Vec<u8>,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write")
    }

    fn memory_read_u8(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<u8, ce::Error> {
        unsupported("memory-read-u8")
    }
    fn memory_read_u16(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<u16, ce::Error> {
        unsupported("memory-read-u16")
    }
    fn memory_read_u32(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<u32, ce::Error> {
        unsupported("memory-read-u32")
    }
    fn memory_read_u64(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<u64, ce::Error> {
        unsupported("memory-read-u64")
    }
    fn memory_read_f32(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<f32, ce::Error> {
        unsupported("memory-read-f32")
    }
    fn memory_read_f64(&mut self, _m: Resource<ce::Memory>, _o: u64) -> Result<f64, ce::Error> {
        unsupported("memory-read-f64")
    }

    fn memory_write_u8(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: u8,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-u8")
    }
    fn memory_write_u16(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: u16,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-u16")
    }
    fn memory_write_u32(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: u32,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-u32")
    }
    fn memory_write_u64(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: u64,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-u64")
    }
    fn memory_write_f32(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: f32,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-f32")
    }
    fn memory_write_f64(
        &mut self,
        _m: Resource<ce::Memory>,
        _o: u64,
        _v: f64,
    ) -> Result<(), ce::Error> {
        unsupported("memory-write-f64")
    }

    fn table_type_of(&mut self, _t: Resource<ce::Table>) -> ce::TableType {
        ce::TableType {
            element: ce::CoreValType::Funcref,
            min: 0,
            max: None,
        }
    }

    fn table_size(&mut self, _t: Resource<ce::Table>) -> u32 {
        0
    }

    fn table_grow(
        &mut self,
        _t: Resource<ce::Table>,
        _delta: u32,
        _init: ce::CoreValue,
    ) -> Result<u32, ce::Error> {
        unsupported("table-grow")
    }

    fn table_get(&mut self, _t: Resource<ce::Table>, _i: u32) -> Result<ce::CoreValue, ce::Error> {
        unsupported("table-get")
    }

    fn table_set(
        &mut self,
        _t: Resource<ce::Table>,
        _i: u32,
        _v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        unsupported("table-set")
    }

    fn global_type_of(&mut self, _g: Resource<ce::Global>) -> ce::GlobalType {
        ce::GlobalType {
            content: ce::CoreValType::I32,
            mutable: false,
        }
    }

    fn global_get(&mut self, _g: Resource<ce::Global>) -> ce::CoreValue {
        ce::CoreValue::I32(0)
    }

    fn global_set(
        &mut self,
        _g: Resource<ce::Global>,
        _v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        unsupported("global-set")
    }
}

// ---------------------------------------------------------------------------
// Resource-drop hosts.
// ---------------------------------------------------------------------------

impl<T: CoreEngineStoreState> ce::HostModule for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Module>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostInstance for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Instance>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostFunction for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Function>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostMemory for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Memory>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostTable for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Table>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostGlobal for CoreEngineHost<'_, T> {
    fn drop(&mut self, _rep: Resource<ce::Global>) -> wasmtime::Result<()> {
        Ok(())
    }
}
impl<T: CoreEngineStoreState> ce::HostGuestDispatch for CoreEngineHost<'_, T> {
    fn new(
        &mut self,
        _dispatcher_instance: Resource<ce::Instance>,
        _export_name: String,
    ) -> Resource<ce::GuestDispatch> {
        // Return a bogus resource — non-zero rep, no backing state.
        // Any subsequent method call on it will trip the resource-table
        // lookup and error. Constructor cannot fail per the WIT signature
        // (no `result<>` wrap), so this is the honest deferral.
        Resource::new_own(0)
    }
    fn drop(&mut self, _rep: Resource<ce::GuestDispatch>) -> wasmtime::Result<()> {
        Ok(())
    }
}
