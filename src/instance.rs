/// Implementation of instance.wit
use crate::store::Store;
use crate::module::Module;
use crate::types::{Error, Val};
use std::sync::Arc;

pub struct Instance {
    pub(crate) inner: wasmtime::Instance,
}

impl Instance {
    pub fn new(
        store: &Store,
        module: &Module,
        _imports: &[u32], // Simplified - would map to actual imports
    ) -> Result<Self, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let linker = wasmtime::Linker::new(&module.inner.engine());

        linker
            .instantiate(&mut *store_guard, &module.inner)
            .map(|inst| Instance { inner: inst })
            .map_err(|e| e.into())
    }

    pub fn get_export(&self, store: &Store, name: &str) -> Option<u32> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner.get_export(&mut *store_guard, name)
            .map(|_| 0) // Simplified - would return actual extern ref
    }

    pub fn get_func(&self, store: &Store, name: &str) -> Option<Func> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .get_func(&mut *store_guard, name)
            .map(|f| Func { inner: f })
    }

    pub fn get_memory(&self, store: &Store, name: &str) -> Option<Memory> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .get_memory(&mut *store_guard, name)
            .map(|m| Memory { inner: m })
    }

    pub fn get_table(&self, store: &Store, name: &str) -> Option<Table> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .get_table(&mut *store_guard, name)
            .map(|t| Table { inner: t })
    }

    pub fn get_global(&self, store: &Store, name: &str) -> Option<Global> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .get_global(&mut *store_guard, name)
            .map(|g| Global { inner: g })
    }

    pub fn exports(&self, store: &Store) -> Vec<ExportName> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .exports(&mut *store_guard)
            .map(|e| ExportName {
                name: e.name().to_string(),
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct ExportName {
    pub name: String,
}

pub struct Func {
    pub(crate) inner: wasmtime::Func,
}

impl Func {
    pub fn call(&self, store: &Store, args: &[Val]) -> Result<Vec<Val>, Error> {
        let mut store_guard = store.inner.lock().unwrap();

        let wasm_args: Vec<wasmtime::Val> = args
            .iter()
            .map(|v| v.to_wasmtime(&mut *store_guard))
            .collect();

        let mut results = vec![wasmtime::Val::I32(0); self.inner.ty(&*store_guard).results().len()];

        self.inner
            .call(&mut *store_guard, &wasm_args, &mut results)
            .map_err(|e| Error::from(e))?;

        Ok(results.iter().map(Val::from_wasmtime).collect())
    }

    pub fn param_types(&self) -> Vec<u8> {
        // Simplified - would return actual ValType encoding
        vec![]
    }

    pub fn result_types(&self) -> Vec<u8> {
        // Simplified - would return actual ValType encoding
        vec![]
    }
}

pub struct Memory {
    pub(crate) inner: wasmtime::Memory,
}

impl Memory {
    pub fn new(store: &Store, min: u64, max: Option<u64>) -> Result<Self, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let mem_ty = wasmtime::MemoryType::new(min, max);

        wasmtime::Memory::new(&mut *store_guard, mem_ty)
            .map(|m| Memory { inner: m })
            .map_err(|e| e.into())
    }

    pub fn size(&self, store: &Store) -> u64 {
        let store_guard = store.inner.lock().unwrap();
        self.inner.size(&*store_guard)
    }

    pub fn grow(&self, store: &Store, delta: u64) -> Result<u64, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .grow(&mut *store_guard, delta)
            .map_err(|e| e.into())
    }

    pub fn data_size(&self, store: &Store) -> u64 {
        let store_guard = store.inner.lock().unwrap();
        self.inner.data_size(&*store_guard)
    }

    pub fn read(&self, store: &Store, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let store_guard = store.inner.lock().unwrap();
        let data = self.inner.data(&*store_guard);

        let offset = offset as usize;
        let length = length as usize;

        if offset + length > data.len() {
            return Err(Error {
                message: "Memory read out of bounds".to_string(),
                trap_code: None,
            });
        }

        Ok(data[offset..offset + length].to_vec())
    }

    pub fn write(&self, store: &Store, offset: u64, data: &[u8]) -> Result<(), Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let mem_data = self.inner.data_mut(&mut *store_guard);

        let offset = offset as usize;

        if offset + data.len() > mem_data.len() {
            return Err(Error {
                message: "Memory write out of bounds".to_string(),
                trap_code: None,
            });
        }

        mem_data[offset..offset + data.len()].copy_from_slice(data);
        Ok(())
    }
}

pub struct Table {
    pub(crate) inner: wasmtime::Table,
}

impl Table {
    pub fn new(
        store: &Store,
        element_type: u8,
        min: u32,
        max: Option<u32>,
    ) -> Result<Self, Error> {
        let mut store_guard = store.inner.lock().unwrap();

        // Simplified - would properly decode element_type
        let table_ty = wasmtime::TableType::new(wasmtime::ValType::FUNCREF, min, max);
        let init = wasmtime::Val::FuncRef(None);

        wasmtime::Table::new(&mut *store_guard, table_ty, init)
            .map(|t| Table { inner: t })
            .map_err(|e| e.into())
    }

    pub fn size(&self, store: &Store) -> u32 {
        let store_guard = store.inner.lock().unwrap();
        self.inner.size(&*store_guard)
    }

    pub fn grow(&self, store: &Store, delta: u32, _init: Option<u32>) -> Result<u32, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let init_val = wasmtime::Val::FuncRef(None);

        self.inner
            .grow(&mut *store_guard, delta, init_val)
            .map_err(|e| e.into())
    }

    pub fn get(&self, store: &Store, index: u32) -> Result<Option<u32>, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        self.inner
            .get(&mut *store_guard, index)
            .map(|_| Some(0)) // Simplified
            .ok_or_else(|| Error {
                message: "Table index out of bounds".to_string(),
                trap_code: None,
            })
    }

    pub fn set(&self, store: &Store, index: u32, _value: Option<u32>) -> Result<(), Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let val = wasmtime::Val::FuncRef(None);

        self.inner
            .set(&mut *store_guard, index, val)
            .map_err(|e| e.into())
    }
}

pub struct Global {
    pub(crate) inner: wasmtime::Global,
}

impl Global {
    pub fn new(store: &Store, value: Val, mutable: bool) -> Result<Self, Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let wasm_val = value.to_wasmtime(&mut *store_guard);

        let mutability = if mutable {
            wasmtime::Mutability::Var
        } else {
            wasmtime::Mutability::Const
        };

        let global_ty = wasmtime::GlobalType::new(wasm_val.ty(&*store_guard), mutability);

        wasmtime::Global::new(&mut *store_guard, global_ty, wasm_val)
            .map(|g| Global { inner: g })
            .map_err(|e| e.into())
    }

    pub fn get(&self, store: &Store) -> Val {
        let mut store_guard = store.inner.lock().unwrap();
        let wasm_val = self.inner.get(&mut *store_guard);
        Val::from_wasmtime(&wasm_val)
    }

    pub fn set(&self, store: &Store, value: Val) -> Result<(), Error> {
        let mut store_guard = store.inner.lock().unwrap();
        let wasm_val = value.to_wasmtime(&mut *store_guard);

        self.inner
            .set(&mut *store_guard, wasm_val)
            .map_err(|e| e.into())
    }
}
