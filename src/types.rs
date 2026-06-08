/// Implementation of types.wit
use std::convert::TryFrom;

#[derive(Debug, Clone)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    Funcref,
    Externref,
}

impl From<wasmtime::ValType> for ValType {
    fn from(vt: wasmtime::ValType) -> Self {
        match vt {
            wasmtime::ValType::I32 => ValType::I32,
            wasmtime::ValType::I64 => ValType::I64,
            wasmtime::ValType::F32 => ValType::F32,
            wasmtime::ValType::F64 => ValType::F64,
            wasmtime::ValType::V128 => ValType::V128,
            wasmtime::ValType::Ref(rt) => {
                if rt.is_func_ref() {
                    ValType::Funcref
                } else {
                    ValType::Externref
                }
            }
        }
    }
}

impl From<ValType> for wasmtime::ValType {
    fn from(vt: ValType) -> Self {
        match vt {
            ValType::I32 => wasmtime::ValType::I32,
            ValType::I64 => wasmtime::ValType::I64,
            ValType::F32 => wasmtime::ValType::F32,
            ValType::F64 => wasmtime::ValType::F64,
            ValType::V128 => wasmtime::ValType::V128,
            ValType::Funcref => wasmtime::ValType::FUNCREF,
            ValType::Externref => wasmtime::ValType::EXTERNREF,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Val {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    Funcref(Option<u32>),
    Externref(Option<u32>),
}

impl Val {
    pub fn to_wasmtime(&self, store: &mut wasmtime::Store<()>) -> wasmtime::Val {
        match self {
            Val::I32(v) => wasmtime::Val::I32(*v),
            Val::I64(v) => wasmtime::Val::I64(*v),
            Val::F32(v) => wasmtime::Val::F32(v.to_bits()),
            Val::F64(v) => wasmtime::Val::F64(v.to_bits()),
            Val::Funcref(_) => wasmtime::Val::FuncRef(None),
            Val::Externref(_) => wasmtime::Val::ExternRef(None),
        }
    }

    pub fn from_wasmtime(val: &wasmtime::Val) -> Self {
        match val {
            wasmtime::Val::I32(v) => Val::I32(*v),
            wasmtime::Val::I64(v) => Val::I64(*v),
            wasmtime::Val::F32(v) => Val::F32(f32::from_bits(*v)),
            wasmtime::Val::F64(v) => Val::F64(f64::from_bits(*v)),
            wasmtime::Val::FuncRef(_) => Val::Funcref(None),
            wasmtime::Val::ExternRef(_) => Val::Externref(None),
            _ => Val::I32(0), // fallback
        }
    }
}

#[derive(Debug, Clone)]
pub enum Mutability {
    Const,
    Var,
}

#[derive(Debug, Clone, Copy)]
pub enum TrapCode {
    StackOverflow,
    MemoryOutOfBounds,
    HeapMisaligned,
    TableOutOfBounds,
    IndirectCallToNull,
    BadSignature,
    IntegerDivideByZero,
    IntegerOverflow,
    BadConversionToInteger,
    UnreachableCodeReached,
    Interrupt,
    AlwaysTrapAdapter,
}

impl From<wasmtime::Trap> for TrapCode {
    fn from(trap: wasmtime::Trap) -> Self {
        // Map based on trap message - simplified
        let msg = trap.to_string().to_lowercase();
        if msg.contains("stack") {
            TrapCode::StackOverflow
        } else if msg.contains("memory") || msg.contains("out of bounds") {
            TrapCode::MemoryOutOfBounds
        } else if msg.contains("divide") {
            TrapCode::IntegerDivideByZero
        } else if msg.contains("overflow") {
            TrapCode::IntegerOverflow
        } else if msg.contains("unreachable") {
            TrapCode::UnreachableCodeReached
        } else {
            TrapCode::AlwaysTrapAdapter
        }
    }
}

#[derive(Debug, Clone)]
pub struct Error {
    pub message: String,
    pub trap_code: Option<TrapCode>,
}

impl From<anyhow::Error> for Error {
    fn from(err: anyhow::Error) -> Self {
        let message = err.to_string();
        let trap_code = err.downcast_ref::<wasmtime::Trap>()
            .map(|t| TrapCode::from(t.clone()));
        Error { message, trap_code }
    }
}

impl From<Error> for String {
    fn from(err: Error) -> String {
        err.message
    }
}
