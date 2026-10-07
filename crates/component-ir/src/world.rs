//! Worlds (design-doc §15).

use crate::ids::{FuncId, InterfaceId, TypeId};
use crate::metadata::Origin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct World {
    pub name: Option<String>,
    pub imports: Vec<WorldItem>,
    pub exports: Vec<WorldItem>,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldItem {
    pub name: String,
    pub entity: WorldEntity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldEntity {
    Interface(InterfaceId),
    Function(FuncId),
    Type(TypeId),
    /// Component Type (ascribed import/export shape).
    #[allow(dead_code)]
    ComponentType(TypeId),
}
