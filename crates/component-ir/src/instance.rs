//! Instances and bindings (design-doc §16).

use crate::component::EntityType;
use crate::ids::{ComponentId, InstanceId, PortId};
use crate::metadata::Origin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub component: ComponentId,
    pub bindings: Vec<Binding>,
    pub origin: Origin,
    pub name: Option<String>,
    /// Convenience back-pointer: the exported-value ports this instance
    /// contributes. Populated by the binary front-end so later analyses
    /// don't re-derive them from the parent component on every walk.
    pub exports: Vec<InstanceExport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The import port on the instantiated component we're satisfying.
    pub import_port: PortId,
    /// What is being supplied.
    pub supplier: BindingSource,
    pub origin: Origin,
}

/// Where the supplied value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingSource {
    /// An export of another instance already in the enclosing component.
    InstanceExport {
        instance: InstanceId,
        name: String,
    },
    /// A direct entity reference. Phase 1 uses this when the front-end
    /// can resolve the alias chain immediately.
    Entity(EntityType),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceExport {
    pub name: String,
    pub entity: EntityType,
    pub origin: Origin,
}
