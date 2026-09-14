//! Generation-checked wrappers around the six wasmtime resource kinds.
//!
//! [`wasmcm_host_api::HandleTable`] already implements the generation
//! semantics required by ADR-002. This module just names the six
//! concrete tables that back a [`crate::WasmtimeCoreEngine`] and the
//! per-kind `module` / `instance` / `func` / `memory` / `table` /
//! `global` resolvers that turn a [`wasmcm_host_api::Handle`] into
//! the underlying wasmtime `Copy` value in a single call, returning
//! [`Error::InvalidHandle`] on stale-handle mismatch.

use wasmcm_host_api::{
    Error, FuncHandle, FuncKind, GlobalHandle, GlobalKind, HandleTable, InstanceHandle,
    InstanceKind, MemoryHandle, MemoryKind, ModuleHandle, ModuleKind, TableHandle, TableKind,
};

/// Six generation-checked tables — one per resource kind from ADR-002.
///
/// wasmtime's own `Module`, `Instance`, `Func`, `Memory`, `Table` and
/// `Global` are `Copy` (or reference-counted in the case of `Module`),
/// so we can store them by value and hand out fresh copies at lookup
/// time.
// One field name (`tables`) shares a prefix with the struct's own name,
// but renaming it would be less readable ("wt_tables" reads worse than
// "tables"). Allow the pedantic lint locally.
#[allow(clippy::struct_field_names)]
pub(crate) struct Tables {
    pub(crate) modules: HandleTable<wasmtime::Module, ModuleKind>,
    pub(crate) instances: HandleTable<wasmtime::Instance, InstanceKind>,
    pub(crate) funcs: HandleTable<wasmtime::Func, FuncKind>,
    pub(crate) memories: HandleTable<wasmtime::Memory, MemoryKind>,
    pub(crate) tables: HandleTable<wasmtime::Table, TableKind>,
    pub(crate) globals: HandleTable<wasmtime::Global, GlobalKind>,
}

impl Tables {
    pub(crate) fn new() -> Self {
        Self {
            modules: HandleTable::new(),
            instances: HandleTable::new(),
            funcs: HandleTable::new(),
            memories: HandleTable::new(),
            tables: HandleTable::new(),
            globals: HandleTable::new(),
        }
    }

    // Copying resolvers — wasmtime's `Instance`/`Func`/`Memory`/`Table`
    // /`Global` are `Copy`; `Module` is `Clone` via internal `Arc`.

    pub(crate) fn module(&self, h: ModuleHandle) -> Result<wasmtime::Module, Error> {
        self.modules.get(h).cloned()
    }

    pub(crate) fn instance(&self, h: InstanceHandle) -> Result<wasmtime::Instance, Error> {
        self.instances.get(h).copied()
    }

    pub(crate) fn func(&self, h: FuncHandle) -> Result<wasmtime::Func, Error> {
        self.funcs.get(h).copied()
    }

    pub(crate) fn memory(&self, h: MemoryHandle) -> Result<wasmtime::Memory, Error> {
        self.memories.get(h).copied()
    }

    pub(crate) fn table(&self, h: TableHandle) -> Result<wasmtime::Table, Error> {
        self.tables.get(h).copied()
    }

    pub(crate) fn global(&self, h: GlobalHandle) -> Result<wasmtime::Global, Error> {
        self.globals.get(h).copied()
    }
}
