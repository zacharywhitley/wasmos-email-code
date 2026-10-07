//! Per-component index-space bookkeeping during decode.

use component_ir::{ComponentId, FuncId, InstanceId, ResourceId, SourceId, TypeId};

/// Each component binary has its own index spaces (component types,
/// component imports, instances, canonical functions, aliases …). We
/// track them in a stack rooted on the top-level binary; nested
/// components push a child frame when decoded recursively.
#[derive(Debug)]
pub(super) struct DecodeContext {
    pub(super) source: SourceId,
    #[allow(dead_code)]
    pub(super) depth: u32,
    pub(super) owner: ComponentId,
    /// Component-level type space (ComponentDefinedType, Interface,
    /// Component, Instance, Resource types) resolved to CSIR TypeIds
    /// or specialized IDs where structurally appropriate.
    pub(super) component_types: Vec<TypeEntry>,
    /// Core type space.
    #[allow(dead_code)]
    pub(super) core_types: Vec<CoreTypeEntry>,
    /// Instance index space.
    pub(super) instances: Vec<InstanceId>,
    /// Canonical function index space, plus imported component funcs.
    pub(super) funcs: Vec<FuncId>,
    /// Resource type index space, populated from Resource ComponentType
    /// declarations.
    #[allow(dead_code)]
    pub(super) resources: Vec<ResourceId>,
    /// Component index space — nested components decoded recursively,
    /// plus placeholders allocated for imported-component typerefs.
    /// Used by `ComponentInstance::Instantiate` to resolve
    /// `component_index`.
    pub(super) components: Vec<ComponentId>,
}

/// What a component-type-space index points at.
#[derive(Debug, Clone, Copy)]
pub(super) enum TypeEntry {
    /// A value type (defined type: record, variant, list, …).
    Type(TypeId),
    /// A resource type.
    Resource(ResourceId),
    /// A function type.
    Func(FuncId),
    /// A nested component type (component or instance type).
    #[allow(dead_code)]
    Component(ComponentId),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CoreTypeEntry {
    #[allow(dead_code)]
    pub(super) placeholder: (),
}

impl DecodeContext {
    pub(super) fn new(source: SourceId, depth: u32, owner: ComponentId) -> Self {
        Self {
            source,
            depth,
            owner,
            component_types: Vec::new(),
            core_types: Vec::new(),
            instances: Vec::new(),
            funcs: Vec::new(),
            resources: Vec::new(),
            components: Vec::new(),
        }
    }
}
