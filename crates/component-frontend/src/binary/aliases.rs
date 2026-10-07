//! `Payload::ComponentAliasSection` + the end-of-decode alias
//! resolution pass. Phase 1 does structural capture only; aliases are
//! mirrored into the owning component's local index spaces so later
//! references resolve directly to CSIR IDs.

use component_ir::program::Program;
use wasmparser::{ComponentAlias, ComponentAliasSectionReader, ComponentExternalKind};

use super::context::{DecodeContext, TypeEntry};
use super::DecodeError;

pub(super) fn handle_alias_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentAliasSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr.into_iter_with_offsets() {
        let (_offset, alias) = item?;
        apply_alias(program, cx, alias);
    }
    Ok(())
}

fn apply_alias(program: &mut Program, cx: &mut DecodeContext, alias: ComponentAlias<'_>) {
    match alias {
        ComponentAlias::InstanceExport { kind, instance_index, name: _ } => {
            // Mirror the exported entity into the appropriate index
            // space so later references by index resolve. In Phase 1
            // we just push a placeholder — the concrete entity will be
            // reconstructed by composition (Phase 3+).
            let _ = instance_index;
            match kind {
                ComponentExternalKind::Func => {
                    let fid = program.functions.alloc(component_ir::interface::Function {
                        name: String::new(),
                        params: Vec::new(),
                        results: Vec::new(),
                        is_async: false,
                        canonical_abi: None,
                        origin: component_ir::metadata::Origin::from_source(cx.source, 0..0),
                    });
                    cx.funcs.push(fid);
                }
                ComponentExternalKind::Instance => {
                    // Instance aliases get a placeholder entry in the
                    // instance index space when they resolve to an
                    // existing instance. For now, no-op — the owning
                    // component's exports will still reference the
                    // original instance id.
                }
                _ => {
                    let placeholder = program.types.alloc(component_ir::types::Type::Primitive(
                        component_ir::types::PrimitiveType::U32,
                    ));
                    cx.component_types.push(TypeEntry::Type(placeholder));
                }
            }
        }
        ComponentAlias::CoreInstanceExport {
            kind: _,
            instance_index: _,
            name: _,
        } => {
            // Phase 1 does not model core-level index spaces; this is a
            // no-op. Canonical options already carry raw core indices.
        }
        ComponentAlias::Outer { kind: _, count: _, index: _ } => {
            // Outer aliases reach into an enclosing component's index
            // space. Phase 1 records a placeholder so index alignment
            // is preserved.
            let placeholder = program.types.alloc(component_ir::types::Type::Primitive(
                component_ir::types::PrimitiveType::U32,
            ));
            cx.component_types.push(TypeEntry::Type(placeholder));
        }
    }
}

/// End-of-decode alias canonicalization pass (design-doc §19). Phase 1
/// resolves aliases eagerly during section walk, so this is currently
/// a no-op. Kept as a public hook for later passes.
pub(crate) fn resolve_all(_program: &mut Program) {
    // intentionally empty
}
