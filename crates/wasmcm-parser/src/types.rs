//! Component type-section decoder — section id 7.
//!
//! Translates `wasmparser::ComponentType` (and its nested
//! `ComponentDefinedType`, `ComponentFuncType`, ..) into the
//! [`wasmcm_ir::TypeDef`] family. String vocabulary (record fields,
//! variant cases, flags, enums, param names) is interned into the
//! enclosing [`wasmcm_ir::StringTable`]; the wire's raw `&str` never
//! escapes this module.

use alloc::boxed::Box;
use alloc::vec::Vec;

use wasmcm_ir::{
    Alias, ComponentTypeBody, ComponentTypeDecl, ComponentTypeExtern, CoreType, CoreTypeIdx,
    CoreValType, DefValType, DefinedResource, Feature, FuncType, InstanceTypeBody,
    InstanceTypeDecl, OuterSortTag, PrimValType, RecordField, ResourceId, ResourceType, StringId,
    StringTable, TypeBound, TypeDef, TypeIdx, ValueBound,
};
use wasmparser::{
    ComponentAlias, ComponentDefinedType, ComponentFuncType, ComponentOuterAliasKind,
    ComponentType, ComponentTypeDeclaration, ComponentTypeRef, ComponentValType,
    CompositeInnerType, CoreType as WpCoreType, InstanceTypeDeclaration, PrimitiveValType,
    TypeBounds, ValType as CoreWpValType,
};

use crate::decoder::ComponentBuilder;

/// Decode a single `ComponentType` into a [`TypeDef`].
///
/// `scope` is the enclosing component's `resource_scope`; used only to
/// mint the [`ResourceId`] on a resource type. `next_resource_slot` is
/// the slot number to assign (the caller — the type-section driver —
/// keeps a monotonic counter across resource declarations in this
/// component).
pub(crate) fn translate_component_type(
    ty: &ComponentType<'_>,
    builder: &mut ComponentBuilder,
) -> TypeDef {
    match ty {
        ComponentType::Defined(def) => TypeDef::Defined(translate_defined(
            def,
            &mut builder.strings,
            &mut builder.features_used,
        )),
        ComponentType::Func(func) => TypeDef::Func(translate_func_type(
            func,
            &mut builder.strings,
            &mut builder.features_used,
        )),
        ComponentType::Component(decls) => {
            let decls = decls
                .iter()
                .map(|d| translate_component_type_decl(d, builder))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            TypeDef::Component(ComponentTypeBody { decls })
        }
        ComponentType::Instance(decls) => {
            let decls = decls
                .iter()
                .map(|d| translate_instance_type_decl(d, builder))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            TypeDef::Instance(InstanceTypeBody { decls })
        }
        ComponentType::Resource { rep, dtor } => {
            let slot = builder.next_resource_slot;
            builder.next_resource_slot = builder.next_resource_slot.saturating_add(1);
            let rep = translate_core_valtype(*rep);
            // Per CM spec `resourcetype = valtype core:funcidx?`, the
            // destructor lives in the local core module's func space.
            let dtor = dtor.map(wasmcm_ir::CoreFuncIdx);
            TypeDef::Resource(ResourceType::Defined(DefinedResource {
                id: ResourceId::new(builder.resource_scope, slot),
                rep,
                dtor,
            }))
        }
    }
}

/// Translate a wasmparser `CoreType` body into the IR's [`CoreType`].
///
/// Shared between the top-level `Payload::CoreTypeSection` handler
/// (finding #6) and the inline `CoreType(_)` variants of
/// `ComponentTypeDeclaration` / `InstanceTypeDeclaration` (finding #1).
///
/// Only functype rec-group entries decode verbatim; module types,
/// array/struct/cont rec-group entries collapse to
/// [`CoreType::Other`] — the M1 IR does not need to walk their bodies
/// (the runtime hands core-module bytes off to its core engine).
pub(crate) fn translate_core_type(ct: &WpCoreType<'_>) -> CoreType {
    match ct {
        WpCoreType::Rec(rec) => {
            // Rec groups with a single func subtype cover the common
            // case (core imports/exports, canon-lift/lower targets).
            let mut types = rec.types();
            if types.len() == 1 {
                let sub = types.next().expect("len==1 has one element");
                if let CompositeInnerType::Func(ft) = &sub.composite_type.inner {
                    let params: Vec<CoreValType> = ft
                        .params()
                        .iter()
                        .copied()
                        .map(translate_core_valtype)
                        .collect();
                    let results: Vec<CoreValType> = ft
                        .results()
                        .iter()
                        .copied()
                        .map(translate_core_valtype)
                        .collect();
                    return CoreType::Func {
                        params: params.into_boxed_slice(),
                        results: results.into_boxed_slice(),
                    };
                }
            }
            CoreType::Other
        }
        WpCoreType::Module(_decls) => CoreType::Other,
    }
}

/// Translate a `PrimitiveValType` into [`PrimValType`], marking
/// `error-context` as a deferred feature reference.
pub(crate) fn translate_prim(
    ty: PrimitiveValType,
    features: &mut wasmcm_ir::FeatureSet,
) -> PrimValType {
    match ty {
        PrimitiveValType::Bool => PrimValType::Bool,
        PrimitiveValType::S8 => PrimValType::S8,
        PrimitiveValType::U8 => PrimValType::U8,
        PrimitiveValType::S16 => PrimValType::S16,
        PrimitiveValType::U16 => PrimValType::U16,
        PrimitiveValType::S32 => PrimValType::S32,
        PrimitiveValType::U32 => PrimValType::U32,
        PrimitiveValType::S64 => PrimValType::S64,
        PrimitiveValType::U64 => PrimValType::U64,
        PrimitiveValType::F32 => PrimValType::F32,
        PrimitiveValType::F64 => PrimValType::F64,
        PrimitiveValType::Char => PrimValType::Char,
        PrimitiveValType::String => PrimValType::String,
        PrimitiveValType::ErrorContext => {
            features.mark(Feature::ErrorContext);
            PrimValType::ErrorContext
        }
    }
}

pub(crate) fn translate_valtype(
    vt: ComponentValType,
    features: &mut wasmcm_ir::FeatureSet,
) -> wasmcm_ir::ValType {
    match vt {
        ComponentValType::Primitive(p) => wasmcm_ir::ValType::Prim(translate_prim(p, features)),
        ComponentValType::Type(idx) => wasmcm_ir::ValType::Ref(TypeIdx(idx)),
    }
}

fn translate_defined(
    def: &ComponentDefinedType<'_>,
    strings: &mut StringTable,
    features: &mut wasmcm_ir::FeatureSet,
) -> DefValType {
    match def {
        ComponentDefinedType::Primitive(p) => DefValType::Prim(translate_prim(*p, features)),
        ComponentDefinedType::Record(fields) => {
            let out: Vec<RecordField> = fields
                .iter()
                .map(|(name, ty)| RecordField {
                    name: strings.intern(name),
                    ty: translate_valtype(*ty, features),
                })
                .collect();
            DefValType::Record(out.into_boxed_slice())
        }
        ComponentDefinedType::Variant(cases) => {
            let out: Vec<wasmcm_ir::types::VariantCase> = cases
                .iter()
                .map(|c| wasmcm_ir::types::VariantCase {
                    name: strings.intern(c.name),
                    ty: c.ty.map(|t| translate_valtype(t, features)),
                    refines: None,
                })
                .collect();
            DefValType::Variant(out.into_boxed_slice())
        }
        ComponentDefinedType::List(t) => {
            DefValType::List(Box::new(translate_valtype(*t, features)))
        }
        ComponentDefinedType::Map(k, v) => {
            features.mark(Feature::MapType);
            DefValType::Map {
                key: Box::new(translate_valtype(*k, features)),
                val: Box::new(translate_valtype(*v, features)),
            }
        }
        ComponentDefinedType::FixedLengthList(t, len) => {
            features.mark(Feature::FixedLengthList);
            DefValType::FixedLengthList {
                elem: Box::new(translate_valtype(*t, features)),
                len: *len,
            }
        }
        ComponentDefinedType::Tuple(elems) => {
            let out: Vec<wasmcm_ir::ValType> = elems
                .iter()
                .map(|t| translate_valtype(*t, features))
                .collect();
            DefValType::Tuple(out.into_boxed_slice())
        }
        ComponentDefinedType::Flags(labels) => {
            let out: Vec<StringId> = labels.iter().map(|s| strings.intern(s)).collect();
            DefValType::Flags(out.into_boxed_slice())
        }
        ComponentDefinedType::Enum(labels) => {
            let out: Vec<StringId> = labels.iter().map(|s| strings.intern(s)).collect();
            DefValType::Enum(out.into_boxed_slice())
        }
        ComponentDefinedType::Option(t) => {
            DefValType::Option(Box::new(translate_valtype(*t, features)))
        }
        ComponentDefinedType::Result { ok, err } => DefValType::Result {
            ok: ok.map(|t| Box::new(translate_valtype(t, features))),
            err: err.map(|t| Box::new(translate_valtype(t, features))),
        },
        ComponentDefinedType::Own(idx) => DefValType::Own(TypeIdx(*idx)),
        ComponentDefinedType::Borrow(idx) => DefValType::Borrow(TypeIdx(*idx)),
        ComponentDefinedType::Future(t) => {
            features.mark(Feature::Future);
            DefValType::Future(t.map(|t| Box::new(translate_valtype(t, features))))
        }
        ComponentDefinedType::Stream(t) => {
            features.mark(Feature::Stream);
            DefValType::Stream(t.map(|t| Box::new(translate_valtype(t, features))))
        }
    }
}

fn translate_func_type(
    ft: &ComponentFuncType<'_>,
    strings: &mut StringTable,
    features: &mut wasmcm_ir::FeatureSet,
) -> FuncType {
    let params: Vec<(StringId, wasmcm_ir::ValType)> = ft
        .params
        .iter()
        .map(|(name, ty)| (strings.intern(name), translate_valtype(*ty, features)))
        .collect();
    let result = ft.result.map(|t| translate_valtype(t, features));
    if ft.async_ {
        features.mark(Feature::Async);
    }
    FuncType {
        params: params.into_boxed_slice(),
        result,
        is_async: ft.async_,
    }
}

/// Translate a `ComponentTypeRef` (the extern-desc inside a
/// componenttype / instancetype declaration) into
/// [`ComponentTypeExtern`].
fn translate_component_type_ref(
    tr: ComponentTypeRef,
    features: &mut wasmcm_ir::FeatureSet,
) -> ComponentTypeExtern {
    match tr {
        ComponentTypeRef::Module(i) => ComponentTypeExtern::CoreModule(CoreTypeIdx(i)),
        ComponentTypeRef::Func(i) => ComponentTypeExtern::Func(TypeIdx(i)),
        ComponentTypeRef::Value(vt) => {
            let bound = ValueBound::Type(translate_valtype(vt, features));
            features.mark(Feature::Values);
            ComponentTypeExtern::Value(bound)
        }
        ComponentTypeRef::Type(TypeBounds::Eq(i)) => {
            ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(i)))
        }
        ComponentTypeRef::Type(TypeBounds::SubResource) => {
            ComponentTypeExtern::Type(TypeBound::SubResource)
        }
        ComponentTypeRef::Instance(i) => ComponentTypeExtern::Instance(TypeIdx(i)),
        ComponentTypeRef::Component(i) => ComponentTypeExtern::Component(TypeIdx(i)),
    }
}

fn translate_component_type_decl(
    decl: &ComponentTypeDeclaration<'_>,
    builder: &mut ComponentBuilder,
) -> ComponentTypeDecl {
    match decl {
        // Finding #1: previously stored `CoreTypeIdx(0)` as a sentinel;
        // now we walk the inline body and store it verbatim.
        ComponentTypeDeclaration::CoreType(ct) => {
            ComponentTypeDecl::CoreType(Box::new(translate_core_type(ct)))
        }
        // Finding #1: previously stored `TypeIdx(0)`; now we recurse
        // through `translate_component_type` — the enclosing
        // componenttype body may declare records/resources/funcs of
        // its own and every one needs to survive.
        ComponentTypeDeclaration::Type(ct) => {
            ComponentTypeDecl::Type(Box::new(translate_component_type(ct, builder)))
        }
        ComponentTypeDeclaration::Alias(a) => {
            ComponentTypeDecl::Alias(translate_alias_symbolic(a, &mut builder.strings))
        }
        ComponentTypeDeclaration::Export { name, ty } => ComponentTypeDecl::Export {
            name: builder.strings.intern(name.name),
            ty: translate_component_type_ref(*ty, &mut builder.features_used),
        },
        ComponentTypeDeclaration::Import(imp) => ComponentTypeDecl::Import {
            name: builder.strings.intern(imp.name.name),
            ty: translate_component_type_ref(imp.ty, &mut builder.features_used),
        },
    }
}

fn translate_instance_type_decl(
    decl: &InstanceTypeDeclaration<'_>,
    builder: &mut ComponentBuilder,
) -> InstanceTypeDecl {
    match decl {
        InstanceTypeDeclaration::CoreType(ct) => {
            InstanceTypeDecl::CoreType(Box::new(translate_core_type(ct)))
        }
        InstanceTypeDeclaration::Type(ct) => {
            InstanceTypeDecl::Type(Box::new(translate_component_type(ct, builder)))
        }
        InstanceTypeDeclaration::Alias(a) => {
            InstanceTypeDecl::Alias(translate_alias_symbolic(a, &mut builder.strings))
        }
        InstanceTypeDeclaration::Export { name, ty } => InstanceTypeDecl::Export {
            name: builder.strings.intern(name.name),
            ty: translate_component_type_ref(*ty, &mut builder.features_used),
        },
    }
}

/// Translate an alias appearing *inside* a component/instance-type
/// body. Outer aliases stay symbolic per critique #2; instance-export
/// aliases we translate to the same [`Alias`] shape the top-level
/// alias section uses.
fn translate_alias_symbolic(a: &ComponentAlias<'_>, strings: &mut StringTable) -> Alias {
    match a {
        ComponentAlias::InstanceExport {
            kind,
            instance_index,
            name,
        } => Alias::InstanceExport {
            sort: crate::aliases::translate_component_external_kind(*kind),
            instance: *instance_index,
            name: strings.intern(name),
        },
        ComponentAlias::CoreInstanceExport {
            kind,
            instance_index,
            name,
        } => Alias::CoreInstanceExport {
            sort: crate::aliases::translate_core_external_kind(*kind),
            instance: *instance_index,
            name: strings.intern(name),
        },
        ComponentAlias::Outer { kind, count, index } => Alias::Outer {
            sort: translate_outer_kind(*kind),
            count: *count,
            index: *index,
        },
    }
}

pub(crate) fn translate_outer_kind(k: ComponentOuterAliasKind) -> OuterSortTag {
    match k {
        ComponentOuterAliasKind::CoreType => OuterSortTag::CoreType,
        ComponentOuterAliasKind::CoreModule => OuterSortTag::CoreModule,
        ComponentOuterAliasKind::Type => OuterSortTag::Type,
        ComponentOuterAliasKind::Component => OuterSortTag::Component,
    }
}

/// Translate a core `ValType` (as it appears in a resource's `rep`)
/// into [`CoreValType`]. Everything but the small scalar set collapses
/// to `FuncRef` / `ExternRef`; a resource with a GC ref type is
/// vanishingly rare in v0.1 corpuses and the validator will reject if
/// it appears (we approximate).
pub(crate) fn translate_core_valtype(v: CoreWpValType) -> CoreValType {
    match v {
        CoreWpValType::I32 => CoreValType::I32,
        CoreWpValType::I64 => CoreValType::I64,
        CoreWpValType::F32 => CoreValType::F32,
        CoreWpValType::F64 => CoreValType::F64,
        CoreWpValType::V128 => CoreValType::V128,
        CoreWpValType::Ref(r) => {
            // Approximate: any funcref-derived reference → FuncRef,
            // otherwise ExternRef. Refined once the runtime cares.
            if r.is_func_ref() {
                CoreValType::FuncRef
            } else {
                CoreValType::ExternRef
            }
        }
    }
}
