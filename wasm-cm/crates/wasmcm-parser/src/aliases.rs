//! Component alias-section decoder — section id 6.
//!
//! Translates `wasmparser::ComponentAlias` into [`wasmcm_ir::Alias`].
//! The `Outer` variant stays symbolic — see critique #2 in
//! `docs/milestones/m1-artifacts/critique-ir-own-types.md`.

use wasmcm_ir::{Alias, SortTag};
use wasmparser::{ComponentAlias, ComponentExternalKind, ExternalKind};

use crate::decoder::ComponentBuilder;
use crate::types::translate_outer_kind;

/// Translate a wasmparser alias into [`Alias`], interning any names
/// through the component's string table.
pub(crate) fn translate_alias(a: &ComponentAlias<'_>, builder: &mut ComponentBuilder) -> Alias {
    match a {
        ComponentAlias::InstanceExport {
            kind,
            instance_index,
            name,
        } => Alias::InstanceExport {
            sort: translate_component_external_kind(*kind),
            instance: *instance_index,
            name: builder.strings.intern(name),
        },
        ComponentAlias::CoreInstanceExport {
            kind,
            instance_index,
            name,
        } => Alias::CoreInstanceExport {
            sort: translate_core_external_kind(*kind),
            instance: *instance_index,
            name: builder.strings.intern(name),
        },
        ComponentAlias::Outer { kind, count, index } => Alias::Outer {
            sort: translate_outer_kind(*kind),
            count: *count,
            index: *index,
        },
    }
}

/// The sort an alias projects into, for a component-instance export.
pub(crate) fn translate_component_external_kind(k: ComponentExternalKind) -> SortTag {
    match k {
        ComponentExternalKind::Module => SortTag::CoreModule,
        ComponentExternalKind::Func => SortTag::Func,
        ComponentExternalKind::Value => SortTag::Value,
        ComponentExternalKind::Type => SortTag::Type,
        ComponentExternalKind::Instance => SortTag::Instance,
        ComponentExternalKind::Component => SortTag::Component,
    }
}

/// The core sort an alias projects into, for a core-instance export.
pub(crate) fn translate_core_external_kind(k: ExternalKind) -> SortTag {
    match k {
        ExternalKind::Table => SortTag::CoreTable,
        ExternalKind::Memory => SortTag::CoreMem,
        ExternalKind::Global => SortTag::CoreGlobal,
        ExternalKind::Tag => SortTag::CoreTag,
        // `FuncExact` never appears in an alias projection (validator
        // rejects it in exports; only reachable via the same
        // path). Fall back to Func — the validator layer catches it.
        ExternalKind::Func | ExternalKind::FuncExact => SortTag::CoreFunc,
    }
}
