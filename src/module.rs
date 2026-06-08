/// Implementation of module.wit
use crate::engine::Engine;
use crate::types::{Error, ValType};
use std::sync::Arc;

pub struct Module {
    pub(crate) inner: Arc<wasmtime::Module>,
}

impl Module {
    pub fn new(engine: &Engine, bytes: &[u8]) -> Result<Self, Error> {
        wasmtime::Module::new(&engine.inner, bytes)
            .map(|m| Module { inner: Arc::new(m) })
            .map_err(|e| e.into())
    }

    pub fn from_wat(engine: &Engine, wat: &str) -> Result<Self, Error> {
        wasmtime::Module::new(&engine.inner, wat)
            .map(|m| Module { inner: Arc::new(m) })
            .map_err(|e| e.into())
    }

    pub fn validate(engine: &Engine, bytes: &[u8]) -> Result<(), Error> {
        wasmtime::Module::validate(&engine.inner, bytes)
            .map_err(|e| e.into())
    }

    pub fn imports(&self) -> Vec<ImportType> {
        self.inner
            .imports()
            .map(|imp| ImportType {
                module: imp.module().to_string(),
                name: imp.name().to_string(),
                ty: ExternType::from_wasmtime(imp.ty()),
            })
            .collect()
    }

    pub fn exports(&self) -> Vec<ExportType> {
        self.inner
            .exports()
            .map(|exp| ExportType {
                name: exp.name().to_string(),
                ty: ExternType::from_wasmtime(exp.ty()),
            })
            .collect()
    }

    pub fn serialize(&self) -> Result<Vec<u8>, Error> {
        self.inner.serialize()
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn deserialize(engine: &Engine, bytes: &[u8]) -> Result<Self, Error> {
        unsafe {
            wasmtime::Module::deserialize(&engine.inner, bytes)
                .map(|m| Module { inner: Arc::new(m) })
                .map_err(|e| e.into())
        }
    }

    pub fn deserialize_file(engine: &Engine, path: &str) -> Result<Self, Error> {
        unsafe {
            wasmtime::Module::deserialize_file(&engine.inner, path)
                .map(|m| Module { inner: Arc::new(m) })
                .map_err(|e| e.into())
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportType {
    pub module: String,
    pub name: String,
    pub ty: ExternType,
}

#[derive(Debug, Clone)]
pub struct ExportType {
    pub name: String,
    pub ty: ExternType,
}

#[derive(Debug, Clone)]
pub enum ExternType {
    Func(FuncType),
    Table(TableType),
    Memory(MemoryType),
    Global(GlobalType),
}

impl ExternType {
    fn from_wasmtime(ty: wasmtime::ExternType) -> Self {
        match ty {
            wasmtime::ExternType::Func(ft) => ExternType::Func(FuncType::from_wasmtime(&ft)),
            wasmtime::ExternType::Table(tt) => ExternType::Table(TableType::from_wasmtime(&tt)),
            wasmtime::ExternType::Memory(mt) => ExternType::Memory(MemoryType::from_wasmtime(&mt)),
            wasmtime::ExternType::Global(gt) => ExternType::Global(GlobalType::from_wasmtime(&gt)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FuncType {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

impl FuncType {
    fn from_wasmtime(ft: &wasmtime::FuncType) -> Self {
        FuncType {
            params: ft.params().map(|vt| ValType::from(vt)).collect(),
            results: ft.results().map(|vt| ValType::from(vt)).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TableType {
    pub element: ValType,
    pub min: u32,
    pub max: Option<u32>,
}

impl TableType {
    fn from_wasmtime(tt: &wasmtime::TableType) -> Self {
        TableType {
            element: ValType::from(tt.element()),
            min: tt.minimum(),
            max: tt.maximum(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MemoryType {
    pub min: u64,
    pub max: Option<u64>,
    pub memory64: bool,
}

impl MemoryType {
    fn from_wasmtime(mt: &wasmtime::MemoryType) -> Self {
        MemoryType {
            min: mt.minimum(),
            max: mt.maximum(),
            memory64: mt.is_64(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GlobalType {
    pub content: ValType,
    pub mutable: bool,
}

impl GlobalType {
    fn from_wasmtime(gt: &wasmtime::GlobalType) -> Self {
        GlobalType {
            content: ValType::from(gt.content()),
            mutable: gt.mutability() == wasmtime::Mutability::Var,
        }
    }
}
