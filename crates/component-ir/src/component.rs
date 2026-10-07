//! Components, ports, and canonical-ABI option metadata (design-doc §16–§17, §32).

use std::ops::Range;

use crate::features::TargetFeatures;
use crate::ids::{
    BinaryComponentId, ComponentId, FuncId, InstanceId, InterfaceId, PortId, ResourceId, TypeId,
};
use crate::metadata::Origin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Import,
    Export,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Import => "import",
            Direction::Export => "export",
        }
    }
}

/// What a port carries. The variant discriminates both direction-
/// invariant kinds (an import's `wasi:http/types` and an export's
/// `foo` can both be functions, interfaces, or types).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityType {
    Function(FuncId),
    Interface(InterfaceId),
    Resource(ResourceId),
    Component(ComponentId),
    /// A nested instance exported or imported by this component.
    Instance(InstanceId),
    /// A value type (used by component value imports/exports).
    Value(TypeId),
    /// A re-exported type definition.
    Type(TypeId),
    /// Core module ascribed to a component import — Phase 1 keeps this
    /// opaque; the full type lands when the core-module type decoder
    /// crate exists.
    #[allow(dead_code)]
    CoreModule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub id: PortId,
    pub direction: Direction,
    pub name: String,
    pub entity: EntityType,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentImplementation {
    /// The component came from a concrete binary (top-level or nested).
    Binary(BinaryComponentId),
    /// Synthetic — composed in-memory. Not produced by Phase 1 front-end.
    #[allow(dead_code)]
    Synthetic,
    /// A compiler-generated adapter.
    #[allow(dead_code)]
    Adapter,
    /// External placeholder — resolved during composition (Phase 3+).
    #[allow(dead_code)]
    External,
}

/// Canonical-ABI configuration attached to a function or lift/lower.
/// Phase 1 just captures these verbatim from the front-end; Phase 2
/// consumes them when materializing CEIR.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CanonicalOptions {
    pub string_encoding: StringEncoding,
    pub memory_core_index: Option<u32>,
    pub realloc_core_index: Option<u32>,
    pub post_return_core_index: Option<u32>,
    pub callback_core_index: Option<u32>,
    pub is_async: bool,
    pub gc: bool,
    /// Opaque CoreType index when the function references one.
    pub core_type_index: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StringEncoding {
    #[default]
    Utf8,
    Utf16,
    CompactUtf16,
}

impl StringEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            StringEncoding::Utf8 => "utf8",
            StringEncoding::Utf16 => "utf16",
            StringEncoding::CompactUtf16 => "compact-utf16",
        }
    }
}

/// Marker for a component's start section. Phase 1 preserves only the
/// index metadata; the richer start-arg resolution lands with Phase 3
/// composition work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartMarker {
    pub func_index: u32,
    pub argument_count: u32,
    pub result_count: u32,
}

/// Non-structural binary payload (custom sections, unknown sections,
/// raw embedded core-module ranges). Range is relative to the owning
/// binary. Preserved verbatim so Phase 2 round-trip has what it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueSection {
    pub kind: OpaqueKind,
    pub range: Range<u64>,
    pub label: Option<String>,
}

impl OpaqueSection {
    pub fn custom(name: String, range: Range<u64>) -> Self {
        Self {
            kind: OpaqueKind::Custom,
            range,
            label: Some(name),
        }
    }

    pub fn unknown(id: u8, range: Range<u64>) -> Self {
        Self {
            kind: OpaqueKind::Unknown(id),
            range,
            label: None,
        }
    }

    pub fn core_module(range: Range<u64>) -> Self {
        Self {
            kind: OpaqueKind::CoreModule,
            range,
            label: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueKind {
    Custom,
    CoreModule,
    Unknown(u8),
}

impl OpaqueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            OpaqueKind::Custom => "custom",
            OpaqueKind::CoreModule => "core-module",
            OpaqueKind::Unknown(_) => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub name: Option<String>,
    pub imports: Vec<Port>,
    pub exports: Vec<Port>,
    pub implementation: ComponentImplementation,
    pub start: Option<StartMarker>,
    pub origin: Origin,
    pub features: TargetFeatures,
    pub unknown_sections: Vec<OpaqueSection>,
    pub nested: Vec<ComponentId>,
}
