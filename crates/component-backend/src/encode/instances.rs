//! Item II-5 — instance section encoding.
//!
//! For each CSIR `Instance` whose component is the program root:
//!   - If `bindings` is non-empty: emit `ComponentInstance::Instantiate`
//!     with (name, kind, index) tuples derived from each binding.
//!   - If `bindings` is empty + `exports` is populated: emit
//!     `ComponentInstance::export_items` with each `InstanceExport`.
//!
//! Keeps the Phase 11 safety-net invariant: if the generated section
//! fails validator-check, `emit_program` falls back to pass-through.

use component_ir::{
    component::EntityType,
    instance::{BindingSource, InstanceExport},
    Program,
};
use wasm_encoder::{ComponentExportKind, ComponentInstanceSection};

pub(super) fn encode_instance_section(program: &Program) -> (ComponentInstanceSection, bool) {
    let mut section = ComponentInstanceSection::new();
    let mut emitted = false;
    for (_iid, inst) in program.instances.iter() {
        if inst.bindings.is_empty() && !inst.exports.is_empty() {
            let items: Vec<(String, ComponentExportKind, u32)> = inst
                .exports
                .iter()
                .filter_map(|e: &InstanceExport| {
                    let (kind, idx) = export_kind_of(&e.entity)?;
                    Some((e.name.clone(), kind, idx))
                })
                .collect();
            if !items.is_empty() {
                section.export_items(items.iter().map(|(n, k, i)| (n.as_str(), *k, *i)));
                emitted = true;
            }
        } else if !inst.bindings.is_empty() {
            let args: Vec<(String, ComponentExportKind, u32)> = inst
                .bindings
                .iter()
                .filter_map(|b| match &b.supplier {
                    BindingSource::Entity(e) => {
                        let (kind, idx) = export_kind_of(e)?;
                        Some((format!("port{}", b.import_port.as_u32()), kind, idx))
                    }
                    BindingSource::InstanceExport { instance, name } => Some((
                        name.clone(),
                        ComponentExportKind::Instance,
                        instance.as_u32(),
                    )),
                })
                .collect();
            if !args.is_empty() {
                section.instantiate(
                    inst.component.as_u32(),
                    args.iter().map(|(n, k, i)| (n.as_str(), *k, *i)),
                );
                emitted = true;
            }
        }
    }
    (section, emitted)
}

fn export_kind_of(e: &EntityType) -> Option<(ComponentExportKind, u32)> {
    match e {
        EntityType::Function(id) => Some((ComponentExportKind::Func, id.as_u32())),
        EntityType::Interface(id) => Some((ComponentExportKind::Instance, id.as_u32())),
        EntityType::Instance(id) => Some((ComponentExportKind::Instance, id.as_u32())),
        EntityType::Component(id) => Some((ComponentExportKind::Component, id.as_u32())),
        EntityType::Type(id) => Some((ComponentExportKind::Type, id.as_u32())),
        EntityType::Value(id) => Some((ComponentExportKind::Type, id.as_u32())),
        EntityType::Resource(id) => Some((ComponentExportKind::Type, id.as_u32())),
        EntityType::CoreModule => Some((ComponentExportKind::Module, 0)),
    }
}
