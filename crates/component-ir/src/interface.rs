//! Interfaces, functions, and resource type definitions (design-doc §14).

use crate::component::CanonicalOptions;
use crate::ids::{FuncId, InterfaceId, ResourceId, TypeId};
use crate::metadata::Origin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: TypeId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultValue {
    pub name: Option<String>,
    pub ty: TypeId,
}

/// A Component-Model function type.
///
/// Phase 1 captures the shape *and* the canonical-ABI options the
/// front-end observed (lift/lower configuration); CEIR lowering (Phase
/// 2) consumes `canonical_abi` to materialize boundary operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    pub results: Vec<ResultValue>,
    pub is_async: bool,
    pub canonical_abi: Option<CanonicalOptions>,
    pub origin: Origin,
}

/// Nominal resource identity (design-doc §13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    pub name: Option<String>,
    pub representation: Option<CoreValType>,
    pub destructor: Option<FuncId>,
    pub origin: Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    FuncRef,
    ExternRef,
}

impl CoreValType {
    pub fn as_str(self) -> &'static str {
        match self {
            CoreValType::I32 => "i32",
            CoreValType::I64 => "i64",
            CoreValType::F32 => "f32",
            CoreValType::F64 => "f64",
            CoreValType::V128 => "v128",
            CoreValType::FuncRef => "funcref",
            CoreValType::ExternRef => "externref",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: Option<String>,
    pub functions: Vec<FuncId>,
    pub types: Vec<TypeId>,
    pub resources: Vec<ResourceId>,
    pub origin: Origin,
}

/// Items that can appear inside an interface or world and need to be
/// resolved against a stable identity (design-doc §19). Phase 1 is
/// conservative — the enum anchors future-pass additions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterfaceItem {
    Function(FuncId),
    Type(TypeId),
    Resource(ResourceId),
    #[allow(dead_code)]
    Interface(InterfaceId),
}
