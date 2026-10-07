//! `Payload::ComponentInstanceSection` → CSIR [`Instance`] entries.
//!
//! Phase 1 captures:
//!   - `ComponentInstance::Instantiate` — a parent component being
//!     instantiated against named args. The current state keeps a
//!     best-effort reference to the referenced component when it is
//!     available in the current component-space (first few indices
//!     reserved for imports), otherwise records the component's own
//!     id as a placeholder.
//!   - `ComponentInstance::FromExports` — a synthetic instance assembled
//!     from a bag of exports. We allocate an Instance with no bindings
//!     and record each export in `exports`.

use component_ir::{
    component::EntityType,
    instance::{Instance, InstanceExport},
    metadata::Origin,
    program::Program,
    types::{PrimitiveType, Type},
};
use wasmparser::{ComponentInstance, ComponentInstanceSectionReader};

use super::context::DecodeContext;
use super::DecodeError;

pub(super) fn handle_instance_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentInstanceSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr.into_iter_with_offsets() {
        let (_offset, inst) = item?;
        let origin = Origin::from_source(cx.source, 0..0);
        match inst {
            ComponentInstance::Instantiate {
                component_index,
                args: _,
            } => {
                let target = cx
                    .components
                    .get(component_index as usize)
                    .copied()
                    .unwrap_or(cx.owner);
                let iid = program.instances.alloc(Instance {
                    component: target,
                    bindings: Vec::new(),
                    origin,
                    name: None,
                    exports: Vec::new(),
                });
                cx.instances.push(iid);
            }
            ComponentInstance::FromExports(exports) => {
                let mut captured = Vec::with_capacity(exports.len());
                for e in exports.iter() {
                    captured.push(InstanceExport {
                        name: e.name.name.to_string(),
                        entity: EntityType::Value(fallback(program)),
                        origin: Origin::from_source(cx.source, 0..0),
                    });
                }
                let iid = program.instances.alloc(Instance {
                    component: cx.owner,
                    bindings: Vec::new(),
                    origin,
                    name: None,
                    exports: captured,
                });
                cx.instances.push(iid);
            }
        }
    }
    Ok(())
}

fn fallback(program: &mut Program) -> component_ir::TypeId {
    program.types.alloc(Type::Primitive(PrimitiveType::U32))
}
