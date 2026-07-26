//! Component import + export section decoders — sections 10 & 11.
//!
//! `ExternName` carries the plain / attributed name form (semver +
//! `implements` + `external-id`) as owned `Box<str>` — see
//! `wasmcm_ir::imports` for why we don't intern here.

use alloc::boxed::Box;
use alloc::vec::Vec;

use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Export, ExternAttribute, ExternName, ExternType, Feature, Import, SortIdx, TypeBound, TypeIdx,
    ValueBound,
};
use wasmparser::{
    ComponentExport, ComponentExternName, ComponentImport, ComponentTypeRef, TypeBounds,
};

use wasmcm_loc::Location;

use crate::decoder::ComponentBuilder;
use crate::helpers::u32_index;
use crate::types::translate_core_valtype;
use crate::ParseResult;

/// Convert an attributed name into an [`ExternName`], preserving the
/// implements / versionsuffix / external-id options.
fn translate_extern_name(name: ComponentExternName<'_>) -> ExternName {
    let mut attrs = Vec::new();
    if let Some(v) = name.implements {
        attrs.push(ExternAttribute::Implements(Box::from(v)));
    }
    // 0.253+ split extern-name attributes into named struct fields;
    // 0.250-0.252 only carried `implements`. The `wp-le-252` bisection
    // feature drops these so wasm-cm-parser continues to compile against
    // the older wasmparser. See docs/wasmparser-p3-wasm32-bisection.md.
    #[cfg(not(feature = "wp-le-252"))]
    if let Some(v) = name.version_suffix {
        attrs.push(ExternAttribute::VersionSuffix(Box::from(v)));
    }
    #[cfg(not(feature = "wp-le-252"))]
    if let Some(v) = name.external_id {
        attrs.push(ExternAttribute::ExternalId(Box::from(v)));
    }
    ExternName {
        name: Box::from(name.name),
        attrs: attrs.into_boxed_slice(),
    }
}

/// Translate a `ComponentTypeRef` into [`ExternType`]. Marks
/// value-references as `Feature::Values` (🪙 — deferred).
pub(crate) fn translate_extern_type(
    tr: ComponentTypeRef,
    features: &mut wasmcm_ir::FeatureSet,
) -> ExternType {
    match tr {
        ComponentTypeRef::Module(i) => ExternType::CoreModule(wasmcm_ir::CoreTypeIdx(i)),
        ComponentTypeRef::Func(i) => ExternType::Func(TypeIdx(i)),
        ComponentTypeRef::Value(vt) => {
            features.mark(Feature::Values);
            let bound = match vt {
                wasmparser::ComponentValType::Primitive(p) => {
                    ValueBound::Type(wasmcm_ir::ValType::Prim(match p {
                        wasmparser::PrimitiveValType::Bool => wasmcm_ir::PrimValType::Bool,
                        wasmparser::PrimitiveValType::S8 => wasmcm_ir::PrimValType::S8,
                        wasmparser::PrimitiveValType::U8 => wasmcm_ir::PrimValType::U8,
                        wasmparser::PrimitiveValType::S16 => wasmcm_ir::PrimValType::S16,
                        wasmparser::PrimitiveValType::U16 => wasmcm_ir::PrimValType::U16,
                        wasmparser::PrimitiveValType::S32 => wasmcm_ir::PrimValType::S32,
                        wasmparser::PrimitiveValType::U32 => wasmcm_ir::PrimValType::U32,
                        wasmparser::PrimitiveValType::S64 => wasmcm_ir::PrimValType::S64,
                        wasmparser::PrimitiveValType::U64 => wasmcm_ir::PrimValType::U64,
                        wasmparser::PrimitiveValType::F32 => wasmcm_ir::PrimValType::F32,
                        wasmparser::PrimitiveValType::F64 => wasmcm_ir::PrimValType::F64,
                        wasmparser::PrimitiveValType::Char => wasmcm_ir::PrimValType::Char,
                        wasmparser::PrimitiveValType::String => wasmcm_ir::PrimValType::String,
                        wasmparser::PrimitiveValType::ErrorContext => {
                            features.mark(Feature::ErrorContext);
                            wasmcm_ir::PrimValType::ErrorContext
                        }
                    }))
                }
                wasmparser::ComponentValType::Type(i) => {
                    ValueBound::Type(wasmcm_ir::ValType::Ref(TypeIdx(i)))
                }
            };
            ExternType::Value(bound)
        }
        ComponentTypeRef::Type(TypeBounds::Eq(i)) => ExternType::Type(TypeBound::Eq(TypeIdx(i))),
        ComponentTypeRef::Type(TypeBounds::SubResource) => {
            ExternType::Type(TypeBound::SubResource)
        }
        ComponentTypeRef::Instance(i) => ExternType::Instance(TypeIdx(i)),
        ComponentTypeRef::Component(i) => ExternType::Component(TypeIdx(i)),
    }
}

/// Absorb an import into the current component's `imports` vector and
/// grow the appropriate resolution table by one entry, tagging the
/// entry with `Origin::Import(N)` where `N` is the new import ordinal.
///
/// # Errors
///
/// Returns [`crate::ParseError`] if the import index space would
/// overflow `u32` (finding #4).
pub(crate) fn absorb_import(
    imp: &ComponentImport<'_>,
    builder: &mut ComponentBuilder,
    loc: &Location,
) -> ParseResult<()> {
    let ty = translate_extern_type(imp.ty, &mut builder.features_used);
    let name = translate_extern_name(imp.name);
    let import_ordinal = u32_index(builder.imports.len(), "imports", loc)?;
    builder.imports.push(Import {
        name,
        ty: ty.clone(),
    });
    // Extend the sort-space table so the same u32 the wire hands out
    // for this newly-introduced item resolves through the table.
    let origin = Origin::Import(import_ordinal);
    match ty {
        ExternType::CoreModule(_) => builder.core_modules_by_idx.push(ResolvedRef::new(origin)),
        ExternType::Func(_) => builder.funcs.push(ResolvedRef::new(origin)),
        ExternType::Value(_) => builder.values.push(ResolvedRef::new(origin)),
        ExternType::Type(_) => builder.types_by_idx.push(ResolvedRef::new(origin)),
        ExternType::Component(_) => builder.components_by_idx.push(ResolvedRef::new(origin)),
        ExternType::Instance(_) => builder.instances_by_idx.push(ResolvedRef::new(origin)),
    }
    Ok(())
}

/// Absorb an export into the current component's `exports` vector.
///
/// Per the CM spec (Binary.md §Import and Export), a component-level
/// export DOES grow the exported item's sort index space — each export
/// introduces a new entry that re-projects the underlying target.
/// Aliasing the sort's `types_by_idx` / `funcs` / etc. table lets a
/// later canon or alias correctly resolve the newly-introduced index.
///
/// The `Origin` of the new entry is [`Origin::Definition(target_index)`],
/// pointing back at the underlying producer-vector index — accurate
/// for the M4 aggregate fixtures where every export re-projects a
/// concrete definition. If a component ever exports something itself
/// introduced by an alias / import, the target's original origin may
/// be more informative; that refinement is deferred.
pub(crate) fn absorb_export(exp: &ComponentExport<'_>, builder: &mut ComponentBuilder) {
    let name = translate_extern_name(exp.name);
    let target = component_extern_to_sortidx(exp.kind, exp.index);
    let ascribed = exp
        .ty
        .map(|tr| translate_extern_type(tr, &mut builder.features_used));
    builder.exports.push(Export {
        name,
        target,
        ascribed,
    });
    // Grow the exported sort's index space with a re-projection entry.
    // The re-projected entry INHERITS the target's origin so a lookup
    // through the new index space slot resolves to the same underlying
    // producer-vector entry as the target did — e.g. re-exporting
    // typeidx 0 (Origin::Definition(0) → component.types[0]) creates a
    // new typeidx N whose origin is also Definition(0). Falls back to
    // Definition(target_idx) if the target isn't yet in the sort table
    // (shouldn't happen for a well-formed wire).
    match target {
        SortIdx::CoreModule(i) => {
            let e = inherit_origin(&builder.core_modules_by_idx, i.0);
            builder.core_modules_by_idx.push(e);
        }
        SortIdx::CoreFunc(i) => {
            let e = inherit_origin(&builder.core_funcs, i.0);
            builder.core_funcs.push(e);
        }
        SortIdx::CoreTable(i) => {
            let e = inherit_origin(&builder.core_tables, i.0);
            builder.core_tables.push(e);
        }
        SortIdx::CoreMem(i) => {
            let e = inherit_origin(&builder.core_mems, i.0);
            builder.core_mems.push(e);
        }
        SortIdx::CoreGlobal(i) => {
            let e = inherit_origin(&builder.core_globals, i.0);
            builder.core_globals.push(e);
        }
        SortIdx::CoreTag(i) => {
            let e = inherit_origin(&builder.core_tags, i.0);
            builder.core_tags.push(e);
        }
        SortIdx::CoreType(i) => {
            let e = inherit_origin(&builder.core_types_by_idx, i.0);
            builder.core_types_by_idx.push(e);
        }
        SortIdx::CoreInstance(i) => {
            let e = inherit_origin(&builder.core_instances_by_idx, i.0);
            builder.core_instances_by_idx.push(e);
        }
        SortIdx::Func(i) => {
            let e = inherit_origin(&builder.funcs, i.0);
            builder.funcs.push(e);
        }
        SortIdx::Value(i) => {
            let e = inherit_origin(&builder.values, i.0);
            builder.values.push(e);
        }
        SortIdx::Type(i) => {
            let e = inherit_origin(&builder.types_by_idx, i.0);
            builder.types_by_idx.push(e);
        }
        SortIdx::Component(i) => {
            let e = inherit_origin(&builder.components_by_idx, i.0);
            builder.components_by_idx.push(e);
        }
        SortIdx::Instance(i) => {
            let e = inherit_origin(&builder.instances_by_idx, i.0);
            builder.instances_by_idx.push(e);
        }
    }
}

/// Look up a `target_idx`-th entry in a per-sort resolution table,
/// or synthesise a fresh `Origin::Definition(target_idx)` entry when
/// the target hasn't been populated. Used by `absorb_export` to make
/// the re-projected entry point at the same underlying producer slot.
fn inherit_origin(table: &[ResolvedRef], target_idx: u32) -> ResolvedRef {
    table
        .get(target_idx as usize)
        .copied()
        .unwrap_or_else(|| ResolvedRef::new(Origin::Definition(target_idx)))
}

/// Build a component-level [`SortIdx`] from a (`ComponentExternalKind`, `u32`) pair.
pub(crate) fn component_extern_to_sortidx(
    k: wasmparser::ComponentExternalKind,
    idx: u32,
) -> SortIdx {
    match k {
        wasmparser::ComponentExternalKind::Module => {
            SortIdx::CoreModule(wasmcm_ir::CoreModuleIdx(idx))
        }
        wasmparser::ComponentExternalKind::Func => SortIdx::Func(wasmcm_ir::FuncIdx(idx)),
        wasmparser::ComponentExternalKind::Value => SortIdx::Value(wasmcm_ir::ValueIdx(idx)),
        wasmparser::ComponentExternalKind::Type => SortIdx::Type(TypeIdx(idx)),
        wasmparser::ComponentExternalKind::Instance => {
            SortIdx::Instance(wasmcm_ir::InstanceIdx(idx))
        }
        wasmparser::ComponentExternalKind::Component => {
            SortIdx::Component(wasmcm_ir::ComponentIdx(idx))
        }
    }
}

/// Build a core-level [`SortIdx`] from a (`ExternalKind`, `u32`) pair.
pub(crate) fn core_extern_to_sortidx(k: wasmparser::ExternalKind, idx: u32) -> SortIdx {
    match k {
        wasmparser::ExternalKind::Func | wasmparser::ExternalKind::FuncExact => {
            SortIdx::CoreFunc(wasmcm_ir::CoreFuncIdx(idx))
        }
        wasmparser::ExternalKind::Table => SortIdx::CoreTable(wasmcm_ir::CoreTableIdx(idx)),
        wasmparser::ExternalKind::Memory => SortIdx::CoreMem(wasmcm_ir::CoreMemIdx(idx)),
        wasmparser::ExternalKind::Global => SortIdx::CoreGlobal(wasmcm_ir::CoreGlobalIdx(idx)),
        wasmparser::ExternalKind::Tag => SortIdx::CoreTag(wasmcm_ir::CoreTagIdx(idx)),
    }
}

// Suppress unused-import warning if the helper migrates later.
#[allow(dead_code)]
fn _keep_core_valtype_symbol() -> fn(wasmparser::ValType) -> wasmcm_ir::CoreValType {
    translate_core_valtype
}
