//! Recursive component decoder.
//!
//! Each component binary is decoded in a dedicated frame. Payloads at
//! depth==1 (the component we're currently decoding) are translated;
//! nested units — core modules and nested components — are byte-range
//! captured and, in the nested-component case, recursed into with a
//! fresh frame.

use component_ir::{
    BinaryComponent, Component, ComponentId, ComponentImplementation, Origin, Program, SourceId,
};
use wasmparser::{Encoding, Parser, Payload};

use super::context::DecodeContext;
use super::DecodeError;

pub(super) fn decode_component_body(
    program: &mut Program,
    bytes: &[u8],
    source: SourceId,
    depth_from_root: u32,
    parent: Option<ComponentId>,
) -> Result<ComponentId, DecodeError> {
    let binary_id = program.store_binary(BinaryComponent {
        source,
        bytes: bytes.to_vec(),
        range: 0..bytes.len() as u64,
        parent,
    });
    let component_id = program.components.alloc(Component {
        imports: Vec::new(),
        exports: Vec::new(),
        implementation: ComponentImplementation::Binary(binary_id),
        start: None,
        origin: Origin::from_source(source, 0..bytes.len() as u64),
        features: component_ir::TargetFeatures::empty(),
        unknown_sections: Vec::new(),
        name: None,
        nested: Vec::new(),
    });
    let mut cx = DecodeContext::new(source, depth_from_root, component_id);

    // `depth` tracks nesting WITHIN this call. The parser emits a
    // fresh Version payload for every nested unit (core modules and
    // nested components); we only translate payloads whose depth == 1
    // (the component we're currently decoding).
    let mut depth: u32 = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload?;
        match &payload {
            Payload::Version { encoding, .. } => {
                depth += 1;
                if depth == 1 && !matches!(encoding, Encoding::Component) {
                    return Err(DecodeError::NotAComponent { encoding: "module" });
                }
                continue;
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if depth != 1 {
            continue;
        }

        match payload {
            Payload::ComponentSection {
                unchecked_range, ..
            } => {
                let start = unchecked_range.start;
                let end = unchecked_range.end;
                if end > bytes.len() {
                    return Err(DecodeError::Unsupported(format!(
                        "nested component range {}..{} exceeds input length {}",
                        start,
                        end,
                        bytes.len()
                    )));
                }
                let nested_bytes = &bytes[start..end];
                let nested_source = program
                    .metadata
                    .alloc_source(format!("<nested@{start}>"), nested_bytes.len());
                let child = decode_component_body(
                    program,
                    nested_bytes,
                    nested_source,
                    depth_from_root + 1,
                    Some(component_id),
                )?;
                program.components[component_id].nested.push(child);
                program.components[component_id]
                    .features
                    .set(component_ir::TargetFeatures::NESTED_COMPONENTS);
                cx.components.push(child);
            }
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                program.components[component_id]
                    .unknown_sections
                    .push(component_ir::component::OpaqueSection::core_module(
                        unchecked_range.start as u64..unchecked_range.end as u64,
                    ));
            }
            Payload::ComponentTypeSection(rdr) => {
                super::types::handle_type_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentImportSection(rdr) => {
                super::imports::handle_import_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentExportSection(rdr) => {
                super::exports::handle_export_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentInstanceSection(rdr) => {
                super::instances::handle_instance_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentAliasSection(rdr) => {
                super::aliases::handle_alias_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentCanonicalSection(rdr) => {
                super::canonical::handle_canonical_section(program, &mut cx, rdr)?;
            }
            Payload::ComponentStartSection { start, .. } => {
                program.components[component_id].start =
                    Some(component_ir::component::StartMarker {
                        func_index: start.func_index,
                        argument_count: start.arguments.len() as u32,
                        result_count: start.results,
                    });
                program.components[component_id]
                    .features
                    .set(component_ir::TargetFeatures::START);
            }
            Payload::CustomSection(reader) => {
                program.components[component_id]
                    .unknown_sections
                    .push(component_ir::component::OpaqueSection::custom(
                        reader.name().to_string(),
                        reader.data_offset() as u64
                            ..(reader.data_offset() + reader.data().len()) as u64,
                    ));
                program.components[component_id]
                    .features
                    .set(component_ir::TargetFeatures::CUSTOM_SECTIONS);
            }
            Payload::UnknownSection { id, range, .. } => {
                program.components[component_id]
                    .unknown_sections
                    .push(component_ir::component::OpaqueSection::unknown(
                        id,
                        range.start as u64..range.end as u64,
                    ));
            }
            _ => {
                // Core-level payloads inside the current component
                // scope (CoreTypeSection, InstanceSection, …) and other
                // depth==1 payloads not yet modeled. Phase 1 captures
                // only what the IR surfaces; the rest is preserved via
                // the raw binary snapshot.
            }
        }
    }

    let _ = cx;
    Ok(component_id)
}
