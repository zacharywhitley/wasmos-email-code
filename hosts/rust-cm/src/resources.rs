//! Resource wrapper structs held in the caller's `ResourceTable`.
//!
//! Each `CoreInstance` owns its own `wasmtime::Store<()>` so instance-
//! bound handles (Func/Memory/Table/Global) can reach their store via
//! a two-step lookup: get the ref resource → get its parent
//! CoreInstance → use that Store. Nesting Stores is a supported
//! wasmtime pattern (wasi-io uses the same principle).

use wasmtime::component::Resource;

pub struct Module {
    pub inner: wasmtime::Module,
}

pub struct CoreInstance {
    pub store: wasmtime::Store<()>,
    pub inner: wasmtime::Instance,
}

pub struct FunctionRef {
    pub instance_id: Resource<CoreInstance>,
    pub func: wasmtime::Func,
}

pub struct MemoryRef {
    pub instance_id: Resource<CoreInstance>,
    pub memory: wasmtime::Memory,
}

pub struct TableRef {
    pub instance_id: Resource<CoreInstance>,
    pub table: wasmtime::Table,
}

pub struct GlobalRef {
    pub instance_id: Resource<CoreInstance>,
    pub global: wasmtime::Global,
}

pub struct GuestDispatch;
