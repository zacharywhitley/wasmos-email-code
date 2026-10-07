//! `Payload::ComponentImportSection` → `Port(direction=Import)` on the
//! owning component.

use component_ir::{
    arena::ArenaId,
    component::{Component, ComponentImplementation, Direction, EntityType, Port},
    metadata::Origin,
    program::Program,
    types::{PrimitiveType, Type},
    PortId, TargetFeatures,
};
use wasmparser::{ComponentImportSectionReader, ComponentTypeRef, TypeBounds};

use super::context::{DecodeContext, TypeEntry};
use super::DecodeError;

pub(super) fn handle_import_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentImportSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr {
        let import = item?;
        let origin = Origin::from_source(cx.source, 0..0);
        let entity = type_ref_to_entity(program, cx, &import.ty)?;
        add_port(program, cx, Direction::Import, import.name.name, entity, origin);
    }
    Ok(())
}

pub(super) fn type_ref_to_entity(
    program: &mut Program,
    cx: &mut DecodeContext,
    r: &ComponentTypeRef,
) -> Result<EntityType, DecodeError> {
    Ok(match r {
        ComponentTypeRef::Module(_) => EntityType::CoreModule,
        ComponentTypeRef::Func(idx) => match cx.component_types.get(*idx as usize) {
            Some(TypeEntry::Func(id)) => EntityType::Function(*id),
            _ => EntityType::Value(fallback_type(program)),
        },
        ComponentTypeRef::Value(cvt) => {
            EntityType::Value(super::types::resolve_component_val_type(program, cx, cvt)?)
        }
        ComponentTypeRef::Type(TypeBounds::Eq(idx)) => match cx.component_types.get(*idx as usize) {
            Some(TypeEntry::Type(id)) => EntityType::Type(*id),
            Some(TypeEntry::Resource(r)) => EntityType::Resource(*r),
            _ => EntityType::Type(fallback_type(program)),
        },
        ComponentTypeRef::Type(TypeBounds::SubResource) => EntityType::Type(fallback_type(program)),
        ComponentTypeRef::Instance(_) => EntityType::Type(fallback_type(program)),
        ComponentTypeRef::Component(_) => {
            // Allocate a placeholder External component so the owning
            // component's component-index space has a corresponding
            // entry — any later `ComponentInstance::Instantiate` can
            // resolve it, even if we can't yet reconstruct the import's
            // full type.
            let origin = program.components[cx.owner].origin.clone();
            let placeholder = program.components.alloc(Component {
                name: None,
                imports: Vec::new(),
                exports: Vec::new(),
                implementation: ComponentImplementation::External,
                start: None,
                origin,
                features: TargetFeatures::empty(),
                unknown_sections: Vec::new(),
                nested: Vec::new(),
            });
            cx.components.push(placeholder);
            EntityType::Component(placeholder)
        }
    })
}

fn fallback_type(program: &mut Program) -> component_ir::TypeId {
    program.types.alloc(Type::Primitive(PrimitiveType::U32))
}

pub(super) fn add_port(
    program: &mut Program,
    cx: &mut DecodeContext,
    direction: Direction,
    name: &str,
    entity: EntityType,
    origin: Origin,
) {
    let component = &mut program.components[cx.owner];
    let next_index = (component.imports.len() + component.exports.len()) as u32;
    let port = Port {
        id: <PortId as ArenaId>::from_index(next_index),
        direction,
        name: name.to_string(),
        entity,
        origin,
    };
    match direction {
        Direction::Import => component.imports.push(port),
        Direction::Export => component.exports.push(port),
    }
}
