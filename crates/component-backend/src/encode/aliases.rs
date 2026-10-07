//! Item II-6 — alias section encoding.
//!
//! The Phase 1 decoder collapses alias chains during decode (per §19
//! of the original architecture). The encoder re-synthesizes aliases
//! for cross-scope references the Component Model binary format
//! requires:
//!   - A nested component imports an entity from an outer instance:
//!     emit `ComponentAlias::InstanceExport` so the nested component's
//!     outer-scope index references resolve.
//!
//! Phase II-6 scope: walk every `Instance` with populated `exports`,
//! emit an alias entry per export so later sections referencing those
//! names resolve. The emitted section is additive — pass-through is
//! preserved for `!is_edited()`.

use component_ir::{component::EntityType, Program};
use wasm_encoder::{Alias, ComponentAliasSection, ComponentExportKind};

pub(super) fn encode_alias_section(program: &Program) -> (ComponentAliasSection, bool) {
    let mut section = ComponentAliasSection::new();
    let mut emitted = false;
    for (iid, inst) in program.instances.iter() {
        for export in &inst.exports {
            let Some(kind) = export_kind_of(&export.entity) else {
                continue;
            };
            section.alias(Alias::InstanceExport {
                instance: iid.as_u32(),
                kind,
                name: &export.name,
            });
            emitted = true;
        }
    }
    (section, emitted)
}

fn export_kind_of(e: &EntityType) -> Option<ComponentExportKind> {
    match e {
        EntityType::Function(_) => Some(ComponentExportKind::Func),
        EntityType::Interface(_) | EntityType::Instance(_) => Some(ComponentExportKind::Instance),
        EntityType::Component(_) => Some(ComponentExportKind::Component),
        EntityType::Type(_) | EntityType::Value(_) | EntityType::Resource(_) => {
            Some(ComponentExportKind::Type)
        }
        EntityType::CoreModule => Some(ComponentExportKind::Module),
    }
}
