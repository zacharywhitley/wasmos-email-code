//! Build a `wasm_encoder::Component` from CSIR.
//!
//! Section ordering follows the Component Model binary format: types,
//! imports, nested components (passthrough from BinaryComponent),
//! canonical functions, instances, exports, start. The encoder walks
//! every arena in insertion order so the output is deterministic.

use component_ir::{
    component::{EntityType, Port},
    ComponentId, Program,
};
use wasm_encoder::{
    Component as EncComponent, ComponentExportKind, ComponentTypeRef,
};

use super::EncodeError;

pub fn encode(program: &Program) -> Result<Vec<u8>, EncodeError> {
    let root = program.root().ok_or(EncodeError::NoRoot)?;
    let bytes = encode_component(program, root)?;
    Ok(bytes)
}

fn encode_component(program: &Program, cid: ComponentId) -> Result<Vec<u8>, EncodeError> {
    let component = &program.components[cid];
    let mut enc = EncComponent::new();

    // 1. Nested binary components — passthrough-encode each nested
    //    child as a raw `component` section. This handles the common
    //    case where a nested component's binary wasn't itself edited;
    //    only the parent's import/export topology changed.
    for nested_id in &component.nested {
        let nested = &program.components[*nested_id];
        if let component_ir::ComponentImplementation::Binary(bin_id) = nested.implementation {
            let bytes = &program.binaries[bin_id].bytes;
            enc.section(&wasm_encoder::RawSection {
                id: 0x01, // component section tag
                data: bytes,
            });
        }
    }

    // 2. Type section.
    let (type_section, type_remap) = super::types::encode_type_section(program)?;
    if !type_section.is_empty() {
        enc.section(&type_section);
    }

    // 3. Import section.
    let import_section = encode_imports(component, &type_remap);
    if !import_section.is_empty() {
        enc.section(&import_section);
    }

    // 4. Export section.
    let export_section = encode_exports(component, &type_remap);
    if !export_section.is_empty() {
        enc.section(&export_section);
    }

    // 5. Canonical function section (Item II-4).
    let (canon_section, canon_nonempty) = super::canonical::encode_canonical_section(program);
    if canon_nonempty {
        enc.section(&canon_section);
    }

    // 6. Instance section (Item II-5).
    let (instance_section, inst_nonempty) = super::instances::encode_instance_section(program);
    if inst_nonempty {
        enc.section(&instance_section);
    }

    // 7. Alias section (Item II-6).
    let (alias_section, alias_nonempty) = super::aliases::encode_alias_section(program);
    if alias_nonempty {
        enc.section(&alias_section);
    }

    // Item II-7 is advisory — the extended component-type decls land
    // in the primary type section when the decoder populates origin
    // metadata for them. Nothing to emit at the dispatcher level yet.
    let _ = super::component_types::count_component_type_decls(program);

    Ok(enc.finish())
}

fn encode_imports(
    component: &component_ir::Component,
    _type_remap: &std::collections::HashMap<u32, u32>,
) -> wasm_encoder::ComponentImportSection {
    use wasm_encoder::ComponentImportSection;
    let mut section = ComponentImportSection::new();
    for port in &component.imports {
        let ty_ref = type_ref_of(port);
        section.import(port.name.as_str(), ty_ref);
    }
    section
}

fn encode_exports(
    component: &component_ir::Component,
    _type_remap: &std::collections::HashMap<u32, u32>,
) -> wasm_encoder::ComponentExportSection {
    use wasm_encoder::ComponentExportSection;
    let mut section = ComponentExportSection::new();
    for port in &component.exports {
        let (kind, idx) = export_ref_of(port);
        section.export(port.name.as_str(), kind, idx, None);
    }
    section
}

fn type_ref_of(port: &Port) -> ComponentTypeRef {
    // Phase 11 fallback: use ComponentTypeRef::Func(0) as a shape
    // placeholder for non-primitive entities. The important
    // round-trip property is that the import name survives; the type
    // reference will be refined in a follow-on slice as we add
    // component-type / instance-type / func-type encoding paths.
    match &port.entity {
        EntityType::Function(_) => ComponentTypeRef::Func(0),
        EntityType::Interface(_) | EntityType::Instance(_) => ComponentTypeRef::Instance(0),
        EntityType::Component(_) => ComponentTypeRef::Component(0),
        EntityType::Resource(_) | EntityType::Type(_) | EntityType::Value(_) => {
            ComponentTypeRef::Type(wasm_encoder::TypeBounds::Eq(0))
        }
        EntityType::CoreModule => ComponentTypeRef::Module(0),
    }
}

fn export_ref_of(port: &Port) -> (ComponentExportKind, u32) {
    match &port.entity {
        EntityType::Function(id) => (ComponentExportKind::Func, id.as_u32()),
        EntityType::Interface(id) => (ComponentExportKind::Instance, id.as_u32()),
        EntityType::Instance(id) => (ComponentExportKind::Instance, id.as_u32()),
        EntityType::Component(id) => (ComponentExportKind::Component, id.as_u32()),
        EntityType::Type(id) => (ComponentExportKind::Type, id.as_u32()),
        EntityType::Value(id) => (ComponentExportKind::Type, id.as_u32()),
        EntityType::Resource(id) => (ComponentExportKind::Type, id.as_u32()),
        EntityType::CoreModule => (ComponentExportKind::Module, 0),
    }
}

