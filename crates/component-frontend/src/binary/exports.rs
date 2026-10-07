//! `Payload::ComponentExportSection` → `Port(direction=Export)` on the
//! owning component. The exported entity's kind is derived from
//! `ComponentExternalKind` + the index space it names.

use component_ir::{
    component::{Direction, EntityType},
    metadata::Origin,
    program::Program,
    types::{PrimitiveType, Type},
};
use wasmparser::{ComponentExportSectionReader, ComponentExternalKind};

use super::context::{DecodeContext, TypeEntry};
use super::DecodeError;

pub(super) fn handle_export_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentExportSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr {
        let export = item?;
        let origin = Origin::from_source(cx.source, 0..0);
        let entity = kind_to_entity(program, cx, export.kind, export.index)?;
        super::imports::add_port(program, cx, Direction::Export, export.name.name, entity, origin);
    }
    Ok(())
}

fn kind_to_entity(
    program: &mut Program,
    cx: &mut DecodeContext,
    kind: ComponentExternalKind,
    index: u32,
) -> Result<EntityType, DecodeError> {
    Ok(match kind {
        ComponentExternalKind::Module => EntityType::CoreModule,
        ComponentExternalKind::Func => match cx.funcs.get(index as usize) {
            Some(fid) => EntityType::Function(*fid),
            None => EntityType::Value(fallback_type(program)),
        },
        ComponentExternalKind::Value => EntityType::Value(fallback_type(program)),
        ComponentExternalKind::Type => match cx.component_types.get(index as usize) {
            Some(TypeEntry::Type(id)) => EntityType::Type(*id),
            Some(TypeEntry::Resource(r)) => EntityType::Resource(*r),
            Some(TypeEntry::Func(id)) => EntityType::Function(*id),
            Some(TypeEntry::Component(id)) => EntityType::Component(*id),
            None => EntityType::Type(fallback_type(program)),
        },
        ComponentExternalKind::Instance => match cx.instances.get(index as usize) {
            Some(iid) => EntityType::Instance(*iid),
            None => EntityType::Type(fallback_type(program)),
        },
        ComponentExternalKind::Component => EntityType::Type(fallback_type(program)),
    })
}

fn fallback_type(program: &mut Program) -> component_ir::TypeId {
    program.types.alloc(Type::Primitive(PrimitiveType::U32))
}
