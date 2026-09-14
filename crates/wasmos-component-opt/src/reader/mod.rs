//! Component binary → IR importer.
//!
//! Translates `wasmparser` payloads into the stable-ID IR defined in
//! `crate::ir`. See §12 of the project spec.
//!
//! This importer only covers the Phase 1 synthetic-component subset
//! (embedded core modules as opaque bytes, core-module instantiation,
//! core-instance-export aliases, component function types, canonical
//! lifts, and component function exports). Every other Component
//! Model construct fails safely with a precise diagnostic per §2.4.
//! The set of supported constructs grows one shape at a time as the
//! corpus (§46) expands.

use anyhow::{Context, Result, bail};
use wasmparser::{
    CanonicalFunction, CanonicalOption as WpCanonicalOption, ComponentAlias,
    ComponentDefinedType as WpComponentDefinedType, ComponentExternalKind,
    ComponentOuterAliasKind as WpComponentOuterAliasKind, ComponentType as WpComponentType,
    ComponentTypeRef as WpComponentTypeRef, ComponentValType as WpComponentValType, Encoding,
    ExternalKind, Instance, InstanceTypeDeclaration as WpInstanceTypeDeclaration,
    InstantiationArgKind, Parser, Payload, PrimitiveValType as WpPrimitiveValType,
    TypeBounds as WpTypeBounds, ValType as WpValType,
};

use crate::ir::{
    Alias, AliasId, CanonicalLift, CanonicalLower, CanonicalOp, CanonicalOption, Component,
    ComponentExportTarget, ComponentExternKind, ComponentFunc, ComponentFuncId, ComponentFuncParam,
    ComponentFuncType, ComponentType, ComponentTypeId, ComponentTypeRef, ComponentValType,
    CoreExportItem, CoreExternKind, CoreFunc, CoreFuncId, CoreInstance, CoreInstanceId,
    CoreInstantiateArg, CoreModule, CoreModuleId, CoreType, CoreTypeId, CoreValType, DefinedType, Export,
    ExportId, Import, InstanceDecl, InstanceExportDecl, InstanceType, OuterAliasKind,
    PrimitiveValType, RecordField, ResourceType, SectionItem, TypeBounds, VariantCase,
};

/// Root-level wasmparser index-space tracking for the component we're
/// currently reading. Every entry maps a binary index (position in
/// the wasmparser index space) to the IR ID we've assigned. Nested
/// components maintain their own contexts; we don't recurse yet.
///
/// For core-instance-export aliases of non-Func kinds we don't yet
/// materialize typed IR entities, but we do track their aliases so
/// index-space counts stay coherent. This is what lets a component
/// that aliases out a memory + a func from the same core instance
/// round-trip cleanly.
#[derive(Debug, Default)]
struct ImportContext {
    core_modules: Vec<CoreModuleId>,
    core_instances: Vec<CoreInstanceId>,
    core_funcs: Vec<CoreFuncId>,
    core_memories: Vec<AliasId>,
    core_tables: Vec<AliasId>,
    core_globals: Vec<AliasId>,
    core_tags: Vec<AliasId>,
    /// Component-scope core-type index space. Populated by
    /// `Payload::CoreTypeSection` entries once the reader stops
    /// bailing on that section. The `CanonicalOption::CoreType`
    /// arm resolves through this tracker.
    #[allow(dead_code)]
    core_types: Vec<CoreTypeId>,
    component_types: Vec<ComponentTypeId>,
    component_funcs: Vec<ComponentFuncId>,
    /// Component-space binary index → NestedComponentId. Enables
    /// structural decomposition of
    /// `ComponentInstance::Instantiate` in the reader (the IR
    /// variant targets a `NestedComponentId`, so we can only
    /// decompose when the wasmparser `component_index` resolves
    /// to a nested component — imported / outer-aliased
    /// components stay as `PassThrough`).
    components: Vec<crate::ir::NestedComponentId>,
    /// Component-instance space binary index → IR `InstanceId`.
    /// Populated alongside `c.instances.push(…)` so structural
    /// export/alias resolution can point at the correct IR entry.
    instances: Vec<crate::ir::InstanceId>,
    /// Component-value space binary index → IR `ValueId` (§60).
    /// Populated by Value-kind imports and Value-kind instance-
    /// export aliases so `ComponentInstance` decomposition can
    /// resolve Value-kind args / items structurally.
    values: Vec<crate::ir::ValueId>,
    #[allow(dead_code)]
    exports: Vec<ExportId>,
}

pub fn parse(bytes: &[u8]) -> Result<Component> {
    let mut c = Component::new();
    let mut ctx = ImportContext::default();
    let mut depth: usize = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.context("wasmparser failed while decoding component")?;

        match &payload {
            Payload::Version { encoding, .. } => {
                depth += 1;
                if depth == 1 {
                    if !matches!(encoding, Encoding::Component) {
                        bail!(
                            "expected a WebAssembly component at the root, got a core module"
                        );
                    }
                }
                continue;
            }
            Payload::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .context("unbalanced End payload while reading component")?;
                continue;
            }
            _ => {}
        }

        // Sub-component/module contents pass through untranslated. Their bytes
        // are captured whole via ModuleSection / ComponentSection at depth 1.
        if depth != 1 {
            continue;
        }

        translate_root_payload(&mut c, &mut ctx, payload, bytes)?;
    }

    if depth != 0 {
        bail!("reader finished with unbalanced depth (unclosed unit)");
    }
    Ok(c)
}

fn translate_root_payload(
    c: &mut Component,
    ctx: &mut ImportContext,
    payload: Payload<'_>,
    bytes: &[u8],
) -> Result<()> {
    match payload {
        Payload::ModuleSection {
            unchecked_range, ..
        } => {
            let start = unchecked_range.start as usize;
            let end = unchecked_range.end as usize;
            if end > bytes.len() {
                bail!(
                    "nested module byte range 0x{start:x}..0x{end:x} exceeds input length 0x{:x}",
                    bytes.len()
                );
            }
            let module_bytes = bytes[start..end].to_vec();
            let id = c.core_modules.push(CoreModule {
                bytes: module_bytes,
            });
            ctx.core_modules.push(id);
            c.section_order.push(SectionItem::CoreModule(id));
        }

        Payload::ComponentSection {
            unchecked_range, ..
        } => {
            let start = unchecked_range.start as usize;
            let end = unchecked_range.end as usize;
            if end > bytes.len() {
                bail!(
                    "nested component byte range 0x{start:x}..0x{end:x} exceeds input length 0x{:x}",
                    bytes.len()
                );
            }
            let component_bytes = bytes[start..end].to_vec();
            let id = c.nested_components.push(crate::ir::NestedComponent {
                bytes: component_bytes,
            });
            ctx.components.push(id);
            c.section_order.push(SectionItem::NestedComponent(id));
        }

        Payload::InstanceSection(rdr) => {
            for entry in rdr {
                let entry = entry.context("failed to decode core instance entry")?;
                match entry {
                    Instance::Instantiate { module_index, args } => {
                        let module = *ctx
                            .core_modules
                            .get(module_index as usize)
                            .with_context(|| {
                                format!(
                                    "core instance references unknown module index {module_index}"
                                )
                            })?;
                        let mut ir_args = Vec::with_capacity(args.len());
                        for arg in args.iter() {
                            match arg.kind {
                                InstantiationArgKind::Instance => {
                                    let instance = *ctx
                                        .core_instances
                                        .get(arg.index as usize)
                                        .with_context(|| {
                                            format!(
                                                "core instance arg {:?} references unknown core \
                                                 instance index {}",
                                                arg.name, arg.index
                                            )
                                        })?;
                                    ir_args.push(CoreInstantiateArg {
                                        name: arg.name.to_string(),
                                        instance,
                                    });
                                }
                            }
                        }
                        let id = c.core_instances.push(CoreInstance::Instantiate {
                            module,
                            args: ir_args,
                        });
                        ctx.core_instances.push(id);
                        c.section_order.push(SectionItem::CoreInstance(id));
                    }
                    Instance::FromExports(exports) => {
                        let mut items = Vec::with_capacity(exports.len());
                        for e in exports.iter() {
                            items.push(CoreExportItem {
                                name: e.name.to_string(),
                                kind: translate_core_extern_kind(e.kind)?,
                                index: e.index,
                            });
                        }
                        let id = c.core_instances.push(CoreInstance::FromExports { items });
                        ctx.core_instances.push(id);
                        c.section_order.push(SectionItem::CoreInstance(id));
                    }
                }
            }
        }

        Payload::ComponentAliasSection(rdr) => {
            for entry in rdr {
                let alias = entry.context("failed to decode component alias entry")?;
                match alias {
                    ComponentAlias::CoreInstanceExport {
                        kind,
                        instance_index,
                        name,
                    } => {
                        let instance = *ctx
                            .core_instances
                            .get(instance_index as usize)
                            .with_context(|| {
                                format!(
                                    "core-instance-export alias references unknown core \
                                     instance index {instance_index}"
                                )
                            })?;
                        let kind = translate_core_extern_kind(kind)?;
                        let alias_id = c.aliases.push(Alias::CoreInstanceExport {
                            instance,
                            kind,
                            name: name.to_string(),
                        });
                        c.section_order.push(SectionItem::Alias(alias_id));
                        match kind {
                            CoreExternKind::Func => {
                                let cf = c.core_funcs.push(CoreFunc::Alias(alias_id));
                                ctx.core_funcs.push(cf);
                            }
                            CoreExternKind::Memory => ctx.core_memories.push(alias_id),
                            CoreExternKind::Table => ctx.core_tables.push(alias_id),
                            CoreExternKind::Global => ctx.core_globals.push(alias_id),
                            CoreExternKind::Tag => ctx.core_tags.push(alias_id),
                        }
                    }
                    ComponentAlias::InstanceExport {
                        kind,
                        instance_index,
                        name,
                    } => {
                        let ir_kind = translate_component_extern_kind(kind);
                        let alias_id = c.aliases.push(Alias::InstanceExport {
                            kind: ir_kind,
                            instance_index,
                            name: name.to_string(),
                        });
                        c.section_order.push(SectionItem::Alias(alias_id));
                        // Every instance-export alias populates its
                        // target kind's component index space. Track
                        // typed component-func / component-type slots
                        // so subsequent canonicals / imports that
                        // reference them by binary index resolve.
                        match ir_kind {
                            ComponentExternKind::Type => {
                                let ct = c
                                    .component_types
                                    .push(ComponentType::AliasSlot(alias_id));
                                ctx.component_types.push(ct);
                            }
                            ComponentExternKind::Func => {
                                let cf =
                                    c.component_funcs.push(ComponentFunc::Alias(alias_id));
                                ctx.component_funcs.push(cf);
                            }
                            ComponentExternKind::Value => {
                                let vid = c
                                    .component_values
                                    .push(crate::ir::ComponentValue::Alias(alias_id));
                                ctx.values.push(vid);
                            }
                            _ => {}
                        }
                    }
                    ComponentAlias::Outer { kind, count, index } => {
                        let ir_kind = match kind {
                            WpComponentOuterAliasKind::CoreModule => OuterAliasKind::CoreModule,
                            WpComponentOuterAliasKind::CoreType => OuterAliasKind::CoreType,
                            WpComponentOuterAliasKind::Type => OuterAliasKind::Type,
                            WpComponentOuterAliasKind::Component => OuterAliasKind::Component,
                        };
                        let alias_id = c.aliases.push(Alias::Outer {
                            kind: ir_kind,
                            count,
                            index,
                        });
                        c.section_order.push(SectionItem::Alias(alias_id));
                        // Outer aliases of kind Type populate the
                        // component-type index space at this scope.
                        if ir_kind == OuterAliasKind::Type {
                            let ct = c.component_types.push(ComponentType::AliasSlot(alias_id));
                            ctx.component_types.push(ct);
                        }
                    }
                }
            }
        }

        Payload::ComponentTypeSection(rdr) => {
            let section_end = rdr.range().end;
            // Collect (offset, wp_ty) pairs first so we can compute
            // each entry's byte range as `[this_offset .. next_offset)`.
            let mut entries: Vec<(usize, WpComponentType<'_>)> = Vec::new();
            for entry in rdr.into_iter_with_offsets() {
                let (offset, ty) = entry.context("failed to decode component type entry")?;
                entries.push((offset, ty));
            }
            for i in 0..entries.len() {
                let (offset, ref ty) = entries[i];
                let end = if i + 1 < entries.len() {
                    entries[i + 1].0
                } else {
                    section_end
                };
                let ir_ty = match ty {
                    WpComponentType::Func(ft) => {
                        let mut params = Vec::with_capacity(ft.params.len());
                        for (name, wp_ty) in ft.params.iter() {
                            params.push(ComponentFuncParam {
                                name: (*name).to_string(),
                                ty: translate_component_val_type_ctx(wp_ty, ctx)?,
                            });
                        }
                        let result = ft
                            .result
                            .as_ref()
                            .map(|t| translate_component_val_type_ctx(t, ctx))
                            .transpose()?;
                        ComponentType::Func(ComponentFuncType {
                            params,
                            result,
                            async_: ft.async_,
                        })
                    }
                    // Defined types: full structural decomposition —
                    // every inner ref is an IR-level ComponentValType
                    // (or ComponentTypeId for Own/Borrow), so
                    // type-dedup / cross-component-dedup can walk
                    // and remap through them.
                    WpComponentType::Defined(d) => {
                        ComponentType::Defined(Box::new(translate_defined_type(d, ctx)?))
                    }
                    // Instance types: decompose the body into
                    // structural `InstanceDecl`s AND keep the raw
                    // body bytes for verbatim round-trip. Decls
                    // are for cross-scope fingerprinting; the
                    // writer still uses body bytes.
                    WpComponentType::Instance(wp_decls) => {
                        let body_slice = &bytes[offset..end];
                        let decl_ranges = compute_instance_decl_ranges(body_slice);
                        let local_type_map =
                            build_instance_local_type_map(wp_decls, ctx, &[]);
                        let mut decls: Vec<InstanceDecl> = Vec::with_capacity(wp_decls.len());
                        let mut exports: Vec<InstanceExportDecl> = Vec::new();
                        for (i, d) in wp_decls.iter().enumerate() {
                            let raw_for = |i: usize| -> Vec<u8> {
                                decl_ranges
                                    .get(i)
                                    .map(|(s, e)| body_slice[*s..*e].to_vec())
                                    .unwrap_or_default()
                            };
                            match d {
                                WpInstanceTypeDeclaration::CoreType(inner_ct) => {
                                    decls.push(InstanceDecl::CoreType {
                                        body_hash: hash_core_type(inner_ct),
                                        raw: raw_for(i),
                                    });
                                }
                                WpInstanceTypeDeclaration::Type(inner_ty) => {
                                    let is_resource =
                                        matches!(inner_ty, WpComponentType::Resource { .. });
                                    let inner = try_decompose_inner_component_type(
                                        inner_ty,
                                        ctx,
                                        &local_type_map,
                                        &[],
                                    )?;
                                    decls.push(InstanceDecl::Type {
                                        body_hash: hash_component_type(inner_ty),
                                        is_resource,
                                        raw: raw_for(i),
                                        inner,
                                    });
                                }
                                WpInstanceTypeDeclaration::Alias(a) => {
                                    let ir_decl = match a {
                                        wasmparser::ComponentAlias::Outer {
                                            kind,
                                            count,
                                            index,
                                        } => {
                                            let ir_kind = match kind {
                                                WpComponentOuterAliasKind::CoreModule => {
                                                    OuterAliasKind::CoreModule
                                                }
                                                WpComponentOuterAliasKind::CoreType => {
                                                    OuterAliasKind::CoreType
                                                }
                                                WpComponentOuterAliasKind::Type => {
                                                    OuterAliasKind::Type
                                                }
                                                WpComponentOuterAliasKind::Component => {
                                                    OuterAliasKind::Component
                                                }
                                            };
                                            let resolved_type_id = if matches!(
                                                kind,
                                                WpComponentOuterAliasKind::Type
                                            ) {
                                                resolve_outer_alias_type(
                                                    *count, *index, ctx, &[],
                                                )
                                            } else {
                                                None
                                            };
                                            InstanceDecl::OuterAlias {
                                                kind: ir_kind,
                                                count: *count,
                                                index: *index,
                                                resolved_type_id,
                                            }
                                        }
                                        wasmparser::ComponentAlias::InstanceExport {
                                            kind,
                                            instance_index,
                                            name,
                                        } => InstanceDecl::InstanceExportAlias {
                                            kind: translate_component_extern_kind(*kind),
                                            instance_index: *instance_index,
                                            name: name.to_string(),
                                        },
                                        wasmparser::ComponentAlias::CoreInstanceExport {
                                            ..
                                        } => {
                                            // Core-instance-export aliases aren't
                                            // legal inside a component-level
                                            // instance-type body per the
                                            // component model spec; if we see
                                            // one, fall back to a coarse
                                            // marker instead of failing.
                                            InstanceDecl::CoreType {
                                                body_hash: 0,
                                                raw: Vec::new(),
                                            }
                                        }
                                    };
                                    decls.push(ir_decl);
                                }
                                WpInstanceTypeDeclaration::Export { name, ty } => {
                                    let ir_kind = type_ref_kind(ty);
                                    let local_target = type_ref_local_index(ty);
                                    let type_bounds_sub_resource =
                                        type_ref_is_sub_resource(ty);
                                    exports.push(InstanceExportDecl {
                                        name: name.name.to_string(),
                                        kind: ir_kind,
                                    });
                                    decls.push(InstanceDecl::Export {
                                        name: name.name.to_string(),
                                        kind: ir_kind,
                                        local_target,
                                        type_bounds_sub_resource,
                                    });
                                }
                            }
                        }
                        let has_outer_alias_refs = wp_decls
                            .iter()
                            .any(instance_decl_has_outer_alias);
                        let has_deep_outer_alias_refs = wp_decls
                            .iter()
                            .any(instance_decl_has_deep_outer_alias);
                        ComponentType::Instance(InstanceType {
                            decls,
                            exports,
                            has_outer_alias_refs,
                            has_deep_outer_alias_refs,
                        })
                    }
                    // Full nested component-type entry: decompose the
                    // decl stream structurally for fingerprinting
                    // (mirrors the InstanceType shape but adds
                    // Import decls). Body bytes still round-trip
                    // via the reencoder.
                    WpComponentType::Component(decls) => {
                        let body_slice = &bytes[offset..end];
                        let decl_ranges = compute_component_decl_ranges(body_slice);
                        let local_type_map =
                            build_component_local_type_map(decls, ctx, &[]);
                        let mut imports_flat = Vec::new();
                        let mut exports_flat = Vec::new();
                        let mut ir_decls: Vec<crate::ir::ComponentTypeDecl> =
                            Vec::with_capacity(decls.len());
                        for (i, d) in decls.iter().enumerate() {
                            let raw_for = |i: usize| -> Vec<u8> {
                                decl_ranges
                                    .get(i)
                                    .map(|(s, e)| body_slice[*s..*e].to_vec())
                                    .unwrap_or_default()
                            };
                            match d {
                                wasmparser::ComponentTypeDeclaration::CoreType(inner_ct) => {
                                    ir_decls.push(crate::ir::ComponentTypeDecl::CoreType {
                                        body_hash: hash_core_type(inner_ct),
                                        raw: raw_for(i),
                                    });
                                }
                                wasmparser::ComponentTypeDeclaration::Type(inner_ty) => {
                                    let is_resource = matches!(
                                        inner_ty,
                                        WpComponentType::Resource { .. }
                                    );
                                    let inner = try_decompose_inner_component_type(
                                        inner_ty,
                                        ctx,
                                        &local_type_map,
                                        &[],
                                    )?;
                                    ir_decls.push(crate::ir::ComponentTypeDecl::Type {
                                        body_hash: hash_component_type(inner_ty),
                                        is_resource,
                                        raw: raw_for(i),
                                        inner,
                                    });
                                }
                                wasmparser::ComponentTypeDeclaration::Alias(a) => {
                                    let ir_decl = match a {
                                        wasmparser::ComponentAlias::Outer {
                                            kind,
                                            count,
                                            index,
                                        } => {
                                            let ir_kind = match kind {
                                                WpComponentOuterAliasKind::CoreModule => {
                                                    OuterAliasKind::CoreModule
                                                }
                                                WpComponentOuterAliasKind::CoreType => {
                                                    OuterAliasKind::CoreType
                                                }
                                                WpComponentOuterAliasKind::Type => {
                                                    OuterAliasKind::Type
                                                }
                                                WpComponentOuterAliasKind::Component => {
                                                    OuterAliasKind::Component
                                                }
                                            };
                                            let resolved_type_id = if matches!(
                                                kind,
                                                WpComponentOuterAliasKind::Type
                                            ) {
                                                resolve_outer_alias_type(
                                                    *count, *index, ctx, &[],
                                                )
                                            } else {
                                                None
                                            };
                                            crate::ir::ComponentTypeDecl::OuterAlias {
                                                kind: ir_kind,
                                                count: *count,
                                                index: *index,
                                                resolved_type_id,
                                            }
                                        }
                                        wasmparser::ComponentAlias::InstanceExport {
                                            kind,
                                            instance_index,
                                            name,
                                        } => crate::ir::ComponentTypeDecl::InstanceExportAlias {
                                            kind: translate_component_extern_kind(*kind),
                                            instance_index: *instance_index,
                                            name: name.to_string(),
                                        },
                                        wasmparser::ComponentAlias::CoreInstanceExport {
                                            ..
                                        } => crate::ir::ComponentTypeDecl::CoreType {
                                            body_hash: 0,
                                            raw: Vec::new(),
                                        },
                                    };
                                    ir_decls.push(ir_decl);
                                }
                                wasmparser::ComponentTypeDeclaration::Import(imp) => {
                                    let ir_kind = type_ref_kind(&imp.ty);
                                    let local_target = type_ref_local_index(&imp.ty);
                                    let type_bounds_sub_resource =
                                        type_ref_is_sub_resource(&imp.ty);
                                    imports_flat.push(crate::ir::NestedComponentImportDecl {
                                        name: imp.name.name.to_string(),
                                        kind: ir_kind,
                                    });
                                    ir_decls.push(crate::ir::ComponentTypeDecl::Import {
                                        name: imp.name.name.to_string(),
                                        kind: ir_kind,
                                        local_target,
                                        type_bounds_sub_resource,
                                    });
                                }
                                wasmparser::ComponentTypeDeclaration::Export { name, ty } => {
                                    let ir_kind = type_ref_kind(ty);
                                    let local_target = type_ref_local_index(ty);
                                    let type_bounds_sub_resource =
                                        type_ref_is_sub_resource(ty);
                                    exports_flat.push(InstanceExportDecl {
                                        name: name.name.to_string(),
                                        kind: ir_kind,
                                    });
                                    ir_decls.push(crate::ir::ComponentTypeDecl::Export {
                                        name: name.name.to_string(),
                                        kind: ir_kind,
                                        local_target,
                                        type_bounds_sub_resource,
                                    });
                                }
                            }
                        }
                        let has_outer_alias_refs = decls
                            .iter()
                            .any(component_decl_has_outer_alias);
                        let has_deep_outer_alias_refs = decls
                            .iter()
                            .any(component_decl_has_deep_outer_alias);
                        ComponentType::Component(crate::ir::NestedComponentType {
                            imports: imports_flat,
                            exports: exports_flat,
                            decls: ir_decls,
                            has_outer_alias_refs,
                            has_deep_outer_alias_refs,
                        })
                    }
                    // Resource types: capture rep + dtor
                    // structurally. Nominal identity is enforced by
                    // `type-dedup` (never merges Resource entries).
                    WpComponentType::Resource { rep, dtor } => {
                        ComponentType::Resource(ResourceType {
                            rep: translate_core_val_type(*rep)?,
                            dtor: *dtor,
                        })
                    }
                };
                let id = c.component_types.push(ir_ty);
                ctx.component_types.push(id);
                c.section_order.push(SectionItem::ComponentType(id));
            }
        }

        Payload::ComponentCanonicalSection(rdr) => {
            for entry in rdr {
                let cf = entry.context("failed to decode canonical function entry")?;
                match &cf {
                    CanonicalFunction::Lift {
                        core_func_index,
                        type_index,
                        options,
                    } => {
                        let core_func = *ctx
                            .core_funcs
                            .get(*core_func_index as usize)
                            .with_context(|| {
                                format!(
                                    "canonical lift references unknown core function \
                                     index {core_func_index}"
                                )
                            })?;
                        let ty = *ctx
                            .component_types
                            .get(*type_index as usize)
                            .with_context(|| {
                                format!(
                                    "canonical lift references unknown component type \
                                     index {type_index}"
                                )
                            })?;
                        let ir_options = translate_canonical_options(options, ctx)?;
                        let id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
                            core_func,
                            ty,
                            options: ir_options,
                        }));
                        ctx.component_funcs.push(id);
                        c.section_order.push(SectionItem::CanonicalLift(id));
                    }
                    CanonicalFunction::Lower {
                        func_index,
                        options,
                    } => {
                        let func = *ctx.component_funcs.get(*func_index as usize).with_context(
                            || {
                                format!(
                                    "canonical lower references unknown component function \
                                     index {func_index}"
                                )
                            },
                        )?;
                        let ir_options = translate_canonical_options(options, ctx)?;
                        let id = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
                            func,
                            options: ir_options,
                        }));
                        ctx.core_funcs.push(id);
                        c.section_order.push(SectionItem::CanonicalLower(id));
                    }
                    CanonicalFunction::ResourceNew { resource }
                    | CanonicalFunction::ResourceDrop { resource }
                    | CanonicalFunction::ResourceRep { resource } => {
                        let ty = *ctx.component_types.get(*resource as usize).with_context(
                            || {
                                format!(
                                    "resource canonical references unknown component type {resource}"
                                )
                            },
                        )?;
                        let ir_variant = match &cf {
                            CanonicalFunction::ResourceNew { .. } => CoreFunc::ResourceNew(ty),
                            CanonicalFunction::ResourceDrop { .. } => CoreFunc::ResourceDrop(ty),
                            CanonicalFunction::ResourceRep { .. } => CoreFunc::ResourceRep(ty),
                            _ => unreachable!(),
                        };
                        let id = c.core_funcs.push(ir_variant);
                        ctx.core_funcs.push(id);
                        c.section_order.push(SectionItem::CanonicalLower(id));
                    }
                    // Everything else — every intrinsic canonical
                    // op — maps 1:1 to a CanonicalOp variant.
                    other => {
                        let op = translate_canonical_op(other, ctx)?;
                        let id = c.core_funcs.push(CoreFunc::Canonical(op));
                        ctx.core_funcs.push(id);
                        c.section_order.push(SectionItem::CanonicalLower(id));
                    }
                }
            }
        }

        Payload::ComponentExportSection(rdr) => {
            for entry in rdr {
                let e = entry.context("failed to decode component export entry")?;
                let kind = translate_component_external_kind(e.kind);
                // Optional ascribed type — round-tripped through
                // the IR when it targets a component-type slot the
                // reader can resolve; skipped verbatim otherwise
                // (a follow-on lands full structural coverage).
                let ascribed_type = match &e.ty {
                    Some(ty_ref) => translate_component_type_ref(ty_ref, ctx).ok(),
                    None => None,
                };
                let target = match kind {
                    ComponentExternKind::Func => {
                        let id = *ctx.component_funcs.get(e.index as usize).with_context(
                            || {
                                format!(
                                    "component export references unknown component function \
                                     index {}",
                                    e.index
                                )
                            },
                        )?;
                        // An export projects the item into the current
                        // component's index space, so subsequent references
                        // to the next index resolve to the same underlying
                        // entity. Shadow the target ID accordingly.
                        ctx.component_funcs.push(id);
                        ComponentExportTarget::Func(id)
                    }
                    ComponentExternKind::Type => {
                        // Resolve to the source ComponentTypeId in
                        // the current component-type space. The
                        // export ALSO projects a fresh nominal
                        // slot; that goes into the outer as an
                        // `ExportSlot` right after we create the
                        // Export (below).
                        match ctx.component_types.get(e.index as usize) {
                            Some(&id) => ComponentExportTarget::Type(id),
                            None => ComponentExportTarget::Raw {
                                kind: ComponentExternKind::Type,
                                index: e.index,
                            },
                        }
                    }
                    ComponentExternKind::Module => {
                        match ctx.core_modules.get(e.index as usize) {
                            Some(&id) => ComponentExportTarget::Module(id),
                            None => ComponentExportTarget::Raw {
                                kind: ComponentExternKind::Module,
                                index: e.index,
                            },
                        }
                    }
                    ComponentExternKind::Instance => {
                        match ctx.instances.get(e.index as usize) {
                            Some(&id) => ComponentExportTarget::Instance(id),
                            None => ComponentExportTarget::Raw {
                                kind: ComponentExternKind::Instance,
                                index: e.index,
                            },
                        }
                    }
                    ComponentExternKind::Component => {
                        match ctx.components.get(e.index as usize) {
                            Some(&id) => ComponentExportTarget::Component(id),
                            None => ComponentExportTarget::Raw {
                                kind: ComponentExternKind::Component,
                                index: e.index,
                            },
                        }
                    }
                    // Value kind stays Raw — the IR does not
                    // model the value index space yet.
                    other => ComponentExportTarget::Raw {
                        kind: other,
                        index: e.index,
                    },
                };
                let export_id = c.exports.push(Export {
                    name: e.name.name.to_string(),
                    kind,
                    target,
                    ascribed_type,
                });
                c.section_order.push(SectionItem::Export(export_id));
                // Type-kind exports project a new
                // component-type-space slot with distinct
                // identity. Track it via an ExportSlot placeholder
                // so subsequent refs to the exported binary index
                // resolve correctly.
                if kind == ComponentExternKind::Type {
                    let ct = c.component_types.push(ComponentType::ExportSlot(export_id));
                    ctx.component_types.push(ct);
                }
            }
        }

        Payload::ComponentImportSection(rdr) => {
            for entry in rdr {
                let imp = entry.context("failed to decode component import entry")?;
                let type_ref = translate_component_type_ref(&imp.ty, ctx)?;
                let import_id = c.imports.push(Import {
                    name: imp.name.name.to_string(),
                    type_ref: type_ref.clone(),
                });
                c.section_order.push(SectionItem::Import(import_id));
                // Populate the appropriate index space for the imported entity.
                match &type_ref {
                    ComponentTypeRef::Func(_) => {
                        let id = c.component_funcs.push(ComponentFunc::Import(import_id));
                        ctx.component_funcs.push(id);
                    }
                    // Type-kind imports produce a new entry in the
                    // component-type index space. Register a
                    // placeholder in c.component_types + ctx so
                    // subsequent references (canonicals, other
                    // imports/exports, instance-type bodies, ...)
                    // resolve. The writer emits the import via the
                    // imports arena and skips the ImportSlot
                    // placeholder from the type-emission path.
                    ComponentTypeRef::Type(_) => {
                        let ct = c.component_types.push(ComponentType::ImportSlot(import_id));
                        ctx.component_types.push(ct);
                    }
                    // Value imports populate the component-value
                    // index space (§60). Register the produced
                    // ValueId so subsequent structural refs
                    // (ComponentInstance items, downstream passes)
                    // resolve.
                    ComponentTypeRef::Value(_) => {
                        let vid = c
                            .component_values
                            .push(crate::ir::ComponentValue::Import(import_id));
                        ctx.values.push(vid);
                    }
                    // Instance / Module / Component imports
                    // populate their own index spaces (not
                    // component-type), which we don't model
                    // structurally today; the writer re-emits them
                    // verbatim via b.import().
                    ComponentTypeRef::Instance(_)
                    | ComponentTypeRef::Module(_)
                    | ComponentTypeRef::Component(_) => {}
                }
            }
        }

        Payload::CoreTypeSection(rdr) => {
            // §10 reader-side close: component-scope core-type
            // sections populate the component's binary core-type
            // index space. Try to structurally decompose each
            // entry into `CoreType::Func { params, results }`;
            // fall back to `CoreType::PassThrough { encoded }`
            // for shapes the structural variant doesn't yet
            // cover (rec groups with GC types, sub/supertype
            // chains, core module types). PassThrough captures
            // the exact byte range of the entry, so the writer
            // round-trips verbatim via wasm-encoder's
            // reencoder utility.
            let section_end = rdr.range().end;
            let mut entries: Vec<(usize, wasmparser::CoreType<'_>)> = Vec::new();
            for entry in rdr.into_iter_with_offsets() {
                let (offset, ct) = entry
                    .context("failed to decode component-scope core type entry")?;
                entries.push((offset, ct));
            }
            for i in 0..entries.len() {
                let (offset, wp_ct) = &entries[i];
                let end = if i + 1 < entries.len() {
                    entries[i + 1].0
                } else {
                    section_end
                };
                let entry_bytes = &bytes[*offset..end];
                let ir_ct = match try_decompose_core_type(wp_ct, entry_bytes) {
                    Some(s) => s,
                    None => CoreType::PassThrough {
                        encoded: entry_bytes.to_vec(),
                    },
                };
                let id = c.core_types.push(ir_ct);
                ctx.core_types.push(id);
                c.section_order.push(SectionItem::CoreType(id));
            }
        }
        Payload::ComponentInstanceSection(rdr) => {
            // Attempt structural decomposition: `FromExports` with
            // typed Func items resolves to `ComponentInstance::
            // FromExports` in the IR so the CBE-6 alias-through-
            // FromExports resolver can walk it. Anything the
            // decomposer can't classify (Instantiate; non-Func
            // items) falls back to `PassThrough` verbatim.
            let section_end = rdr.range().end;
            let mut entries: Vec<(usize, wasmparser::ComponentInstance<'_>)> = Vec::new();
            for entry in rdr.into_iter_with_offsets() {
                let (offset, inst) = entry
                    .context("failed to decode component instance entry")?;
                entries.push((offset, inst));
            }
            for i in 0..entries.len() {
                let (offset, wp_inst) = &entries[i];
                let end = if i + 1 < entries.len() {
                    entries[i + 1].0
                } else {
                    section_end
                };
                let ir_inst = match try_decompose_component_instance(wp_inst, &ctx) {
                    Some(s) => s,
                    None => crate::ir::ComponentInstance::PassThrough(
                        bytes[*offset..end].to_vec(),
                    ),
                };
                let id = c.instances.push(ir_inst);
                ctx.instances.push(id);
                c.section_order.push(SectionItem::ComponentInstance(id));
            }
        }
        Payload::ComponentStartSection { start, .. } => {
            // §60 extension: structurally decompose the start entry.
            // A start section names a component-func (nullary result
            // arity implied by `results`), a list of argument values
            // drawn from the current value index space, and a count
            // of result values it pushes back into that space.
            let func = *ctx
                .component_funcs
                .get(start.func_index as usize)
                .with_context(|| {
                    format!(
                        "component start references unknown component func \
                         index {}",
                        start.func_index
                    )
                })?;
            let arguments: Vec<crate::ir::ValueId> = start
                .arguments
                .iter()
                .enumerate()
                .map(|(pos, arg_idx)| {
                    ctx.values
                        .get(*arg_idx as usize)
                        .copied()
                        .with_context(|| {
                            format!(
                                "component start argument #{pos} references \
                                 unknown value index {arg_idx}"
                            )
                        })
                })
                .collect::<Result<_>>()?;
            let start_id = c.component_starts.push(crate::ir::ComponentStart {
                func,
                arguments,
                results: start.results,
            });
            // Each produced result claims the next slot in the
            // component-value index space.
            for i in 0..start.results {
                let vid = c
                    .component_values
                    .push(crate::ir::ComponentValue::Start {
                        start: start_id,
                        result_index: i,
                    });
                ctx.values.push(vid);
            }
            c.section_order.push(SectionItem::ComponentStart(start_id));
        }

        // Preserve every root-level custom section verbatim (§41).
        // Strip flags in the writer, not here.
        Payload::CustomSection(r) => {
            let idx = c.custom_sections.len() as u32;
            c.custom_sections.push(crate::ir::CustomSection {
                name: r.name().to_string(),
                data: r.data().to_vec(),
            });
            c.section_order.push(SectionItem::CustomSection(idx));
        }

        Payload::UnknownSection { id, .. } => {
            bail!("unknown section id 0x{id:02x} — refusing to lose it silently")
        }

        _ => {}
    }
    Ok(())
}

// ============================================================================
// Conversions
// ============================================================================

fn translate_component_extern_kind(k: ComponentExternalKind) -> ComponentExternKind {
    match k {
        ComponentExternalKind::Module => ComponentExternKind::Module,
        ComponentExternalKind::Func => ComponentExternKind::Func,
        ComponentExternalKind::Value => ComponentExternKind::Value,
        ComponentExternalKind::Type => ComponentExternKind::Type,
        ComponentExternalKind::Instance => ComponentExternKind::Instance,
        ComponentExternalKind::Component => ComponentExternKind::Component,
    }
}

fn translate_core_extern_kind(k: ExternalKind) -> Result<CoreExternKind> {
    Ok(match k {
        ExternalKind::Func => CoreExternKind::Func,
        ExternalKind::Table => CoreExternKind::Table,
        ExternalKind::Memory => CoreExternKind::Memory,
        ExternalKind::Global => CoreExternKind::Global,
        ExternalKind::Tag => CoreExternKind::Tag,
        ExternalKind::FuncExact => bail!(
            "core extern kind FuncExact (exact-type function reference) is not yet supported"
        ),
    })
}

fn translate_component_external_kind(k: ComponentExternalKind) -> ComponentExternKind {
    match k {
        ComponentExternalKind::Module => ComponentExternKind::Module,
        ComponentExternalKind::Func => ComponentExternKind::Func,
        ComponentExternalKind::Value => ComponentExternKind::Value,
        ComponentExternalKind::Type => ComponentExternKind::Type,
        ComponentExternalKind::Instance => ComponentExternKind::Instance,
        ComponentExternalKind::Component => ComponentExternKind::Component,
    }
}

/// Translate a wasmparser `ComponentValType`. Indexed refs (into
/// this component's type space) are surfaced structurally so
/// type-dedup / DCE can walk them.
fn translate_component_val_type_ctx(
    t: &WpComponentValType,
    ctx: &ImportContext,
) -> Result<ComponentValType> {
    Ok(match t {
        WpComponentValType::Primitive(p) => ComponentValType::Primitive(translate_primitive(*p)),
        WpComponentValType::Type(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("component val type ref points at unknown component type {idx}")
            })?;
            ComponentValType::Ref(ty)
        }
    })
}


fn translate_primitive(p: WpPrimitiveValType) -> PrimitiveValType {
    match p {
        WpPrimitiveValType::Bool => PrimitiveValType::Bool,
        WpPrimitiveValType::S8 => PrimitiveValType::S8,
        WpPrimitiveValType::U8 => PrimitiveValType::U8,
        WpPrimitiveValType::S16 => PrimitiveValType::S16,
        WpPrimitiveValType::U16 => PrimitiveValType::U16,
        WpPrimitiveValType::S32 => PrimitiveValType::S32,
        WpPrimitiveValType::U32 => PrimitiveValType::U32,
        WpPrimitiveValType::S64 => PrimitiveValType::S64,
        WpPrimitiveValType::U64 => PrimitiveValType::U64,
        WpPrimitiveValType::F32 => PrimitiveValType::F32,
        WpPrimitiveValType::F64 => PrimitiveValType::F64,
        WpPrimitiveValType::Char => PrimitiveValType::Char,
        WpPrimitiveValType::String => PrimitiveValType::String,
        WpPrimitiveValType::ErrorContext => PrimitiveValType::ErrorContext,
    }
}

fn translate_canonical_options(
    options: &[WpCanonicalOption],
    ctx: &ImportContext,
) -> Result<Vec<CanonicalOption>> {
    let mut out = Vec::with_capacity(options.len());
    for o in options {
        out.push(match o {
            WpCanonicalOption::UTF8 => CanonicalOption::Utf8,
            WpCanonicalOption::UTF16 => CanonicalOption::Utf16,
            WpCanonicalOption::CompactUTF16 => CanonicalOption::CompactUtf16,
            WpCanonicalOption::Memory(idx) => {
                let aid = *ctx.core_memories.get(*idx as usize).with_context(|| {
                    format!(
                        "canonical memory option references unknown core memory {idx} \
                         (index space populated by core-instance-export aliases with \
                          kind Memory)"
                    )
                })?;
                CanonicalOption::Memory(aid)
            }
            WpCanonicalOption::Realloc(idx) => {
                let cf = *ctx.core_funcs.get(*idx as usize).with_context(|| {
                    format!("canonical realloc option references unknown core func {idx}")
                })?;
                CanonicalOption::Realloc(cf)
            }
            WpCanonicalOption::PostReturn(idx) => {
                let cf = *ctx.core_funcs.get(*idx as usize).with_context(|| {
                    format!(
                        "canonical post-return option references unknown core func {idx}"
                    )
                })?;
                CanonicalOption::PostReturn(cf)
            }
            WpCanonicalOption::Async => CanonicalOption::Async,
            WpCanonicalOption::Callback(idx) => {
                let cf = *ctx.core_funcs.get(*idx as usize).with_context(|| {
                    format!("canonical callback option references unknown core func {idx}")
                })?;
                CanonicalOption::Callback(cf)
            }
            WpCanonicalOption::CoreType(idx) => {
                let ct = *ctx.core_types.get(*idx as usize).with_context(|| {
                    format!(
                        "canonical core-type option references unknown component-scope \
                         core type {idx} (index space populated by CoreTypeSection \
                         entries — reader currently bails on that section, so this \
                         path is reachable only once the reader supports it)"
                    )
                })?;
                CanonicalOption::CoreType(ct)
            }
            WpCanonicalOption::Gc => CanonicalOption::Gc,
        });
    }
    Ok(out)
}

fn translate_component_type_ref(
    r: &WpComponentTypeRef,
    ctx: &ImportContext,
) -> Result<ComponentTypeRef> {
    Ok(match r {
        WpComponentTypeRef::Module(idx) => {
            // Core-type index space is not yet populated in ctx; refuse for now
            // so this can't silently drift.
            let _: u32 = *idx;
            bail!("component import of a core module type is not yet supported")
        }
        WpComponentTypeRef::Func(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("import type ref points at unknown component type {idx}")
            })?;
            ComponentTypeRef::Func(ty)
        }
        WpComponentTypeRef::Value(v) => {
            ComponentTypeRef::Value(translate_component_val_type_ctx(v, ctx)?)
        }
        WpComponentTypeRef::Type(WpTypeBounds::Eq(idx)) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("type-bound eq ref points at unknown component type {idx}")
            })?;
            ComponentTypeRef::Type(TypeBounds::Eq(ty))
        }
        WpComponentTypeRef::Type(WpTypeBounds::SubResource) => {
            ComponentTypeRef::Type(TypeBounds::SubResource)
        }
        WpComponentTypeRef::Instance(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("instance type ref points at unknown component type {idx}")
            })?;
            ComponentTypeRef::Instance(ty)
        }
        WpComponentTypeRef::Component(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("component type ref points at unknown component type {idx}")
            })?;
            ComponentTypeRef::Component(ty)
        }
    })
}

// Suppress unused warnings for types the reader tracks but doesn't yet fully wire.
const _: fn(CoreTypeId) = |_| {};

/// Translate a wasmparser `ComponentDefinedType` into our IR
/// sum-type. Every inner ref is resolved through the current
/// component-type index space via `ctx`.
fn translate_defined_type(
    d: &WpComponentDefinedType<'_>,
    ctx: &ImportContext,
) -> Result<DefinedType> {
    Ok(match d {
        WpComponentDefinedType::Primitive(p) => DefinedType::Primitive(translate_primitive(*p)),
        WpComponentDefinedType::Record(fields) => DefinedType::Record(
            fields
                .iter()
                .map(|(name, ty)| {
                    Ok(RecordField {
                        name: (*name).to_string(),
                        ty: translate_component_val_type_ctx(ty, ctx)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?,
        ),
        WpComponentDefinedType::Variant(cases) => DefinedType::Variant(
            cases
                .iter()
                .map(|c| {
                    Ok(VariantCase {
                        name: c.name.to_string(),
                        ty: c
                            .ty
                            .as_ref()
                            .map(|t| translate_component_val_type_ctx(t, ctx))
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<_>>>()?,
        ),
        WpComponentDefinedType::List(t) => {
            DefinedType::List(translate_component_val_type_ctx(t, ctx)?)
        }
        WpComponentDefinedType::Map(k, v) => DefinedType::Map(
            translate_component_val_type_ctx(k, ctx)?,
            translate_component_val_type_ctx(v, ctx)?,
        ),
        WpComponentDefinedType::FixedLengthList(t, n) => DefinedType::FixedLengthList(
            translate_component_val_type_ctx(t, ctx)?,
            *n,
        ),
        WpComponentDefinedType::Tuple(elems) => DefinedType::Tuple(
            elems
                .iter()
                .map(|t| translate_component_val_type_ctx(t, ctx))
                .collect::<Result<Vec<_>>>()?,
        ),
        WpComponentDefinedType::Flags(names) => {
            DefinedType::Flags(names.iter().map(|n| (*n).to_string()).collect())
        }
        WpComponentDefinedType::Enum(cases) => {
            DefinedType::Enum(cases.iter().map(|n| (*n).to_string()).collect())
        }
        WpComponentDefinedType::Option(t) => {
            DefinedType::Option(translate_component_val_type_ctx(t, ctx)?)
        }
        WpComponentDefinedType::Result { ok, err } => DefinedType::Result {
            ok: ok
                .as_ref()
                .map(|t| translate_component_val_type_ctx(t, ctx))
                .transpose()?,
            err: err
                .as_ref()
                .map(|t| translate_component_val_type_ctx(t, ctx))
                .transpose()?,
        },
        WpComponentDefinedType::Own(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("own type ref points at unknown component type {idx}")
            })?;
            DefinedType::Own(ty)
        }
        WpComponentDefinedType::Borrow(idx) => {
            let ty = *ctx.component_types.get(*idx as usize).with_context(|| {
                format!("borrow type ref points at unknown component type {idx}")
            })?;
            DefinedType::Borrow(ty)
        }
        WpComponentDefinedType::Stream(t) => DefinedType::Stream(
            t.as_ref()
                .map(|t| translate_component_val_type_ctx(t, ctx))
                .transpose()?,
        ),
        WpComponentDefinedType::Future(t) => DefinedType::Future(
            t.as_ref()
                .map(|t| translate_component_val_type_ctx(t, ctx))
                .transpose()?,
        ),
    })
}

/// Surface just the "kind" (Func/Instance/Type/…) of a wasmparser
/// component-type-ref without needing to resolve the referenced index.
/// Used by the reader when populating `InstanceExportDecl` for
/// instance-type bodies — we don't need the target index because the
/// full body bytes carry it verbatim.
fn type_ref_kind(r: &WpComponentTypeRef) -> ComponentExternKind {
    match r {
        WpComponentTypeRef::Module(_) => ComponentExternKind::Module,
        WpComponentTypeRef::Func(_) => ComponentExternKind::Func,
        WpComponentTypeRef::Value(_) => ComponentExternKind::Value,
        WpComponentTypeRef::Type(_) => ComponentExternKind::Type,
        WpComponentTypeRef::Instance(_) => ComponentExternKind::Instance,
        WpComponentTypeRef::Component(_) => ComponentExternKind::Component,
    }
}

/// Extract the raw binary index carried by a `ComponentTypeRef`.
/// For refs into an instance-type body's local index space, this
/// is a stable structural value across scopes as long as the
/// decl sequence matches. For refs whose target index space is
/// not local (Value primitives, SubResource bounds), returns 0
/// as a stable sentinel.
fn type_ref_local_index(r: &WpComponentTypeRef) -> u32 {
    match r {
        WpComponentTypeRef::Module(idx)
        | WpComponentTypeRef::Func(idx)
        | WpComponentTypeRef::Instance(idx)
        | WpComponentTypeRef::Component(idx) => *idx,
        WpComponentTypeRef::Type(WpTypeBounds::Eq(idx)) => *idx,
        WpComponentTypeRef::Type(WpTypeBounds::SubResource) => 0,
        WpComponentTypeRef::Value(_) => 0,
    }
}

/// True iff the type ref is `Type(TypeBounds::SubResource)`. Used
/// by the decl-capture path so the writer can re-emit
/// `TypeBounds::SubResource` verbatim (vs. the default
/// `TypeBounds::Eq(local_target)`) on resource-typed Export /
/// Import decls inside instance-type / component-type bodies.
fn type_ref_is_sub_resource(r: &WpComponentTypeRef) -> bool {
    matches!(r, WpComponentTypeRef::Type(WpTypeBounds::SubResource))
}

/// Recursively walk an `InstanceTypeDeclaration` and report
/// whether ANY nested `Alias::Outer` decl references an
/// enclosing scope. Passes that compact the outer's type arena
/// use this flag to decide whether it's safe to renumber
/// indices under a given Instance/Component type body.
fn instance_decl_has_outer_alias(d: &WpInstanceTypeDeclaration<'_>) -> bool {
    match d {
        WpInstanceTypeDeclaration::Alias(a) => {
            matches!(a, wasmparser::ComponentAlias::Outer { .. })
        }
        WpInstanceTypeDeclaration::Type(inner) => {
            component_type_has_outer_alias(inner)
        }
        // CoreType inner bodies use the core-type declaration
        // stream which doesn't carry outer aliases directly (the
        // component-model spec routes those through the
        // component-level Alias decl). Treat as no-outer-alias.
        WpInstanceTypeDeclaration::CoreType(_) => false,
        WpInstanceTypeDeclaration::Export { .. } => false,
    }
}

/// Like `instance_decl_has_outer_alias` but only counts DEEP
/// outer aliases — refs inside nested Type sub-decls' raw bodies.
/// Top-level `Alias(Outer{..})` decls don't count here since
/// they're structural in `decls` and can be renumbered via
/// `resolved_type_id`.
fn instance_decl_has_deep_outer_alias(d: &WpInstanceTypeDeclaration<'_>) -> bool {
    match d {
        WpInstanceTypeDeclaration::Type(inner) => {
            component_type_has_outer_alias(inner)
        }
        WpInstanceTypeDeclaration::Alias(_)
        | WpInstanceTypeDeclaration::CoreType(_)
        | WpInstanceTypeDeclaration::Export { .. } => false,
    }
}

/// Recursively walk a `ComponentTypeDeclaration` (component-type
/// body, which extends instance-type decls with `Import`).
fn component_decl_has_outer_alias(d: &wasmparser::ComponentTypeDeclaration<'_>) -> bool {
    match d {
        wasmparser::ComponentTypeDeclaration::Alias(a) => {
            matches!(a, wasmparser::ComponentAlias::Outer { .. })
        }
        wasmparser::ComponentTypeDeclaration::Type(inner) => {
            component_type_has_outer_alias(inner)
        }
        wasmparser::ComponentTypeDeclaration::CoreType(_) => false,
        wasmparser::ComponentTypeDeclaration::Import(_) => false,
        wasmparser::ComponentTypeDeclaration::Export { .. } => false,
    }
}

/// Deep-only variant of `component_decl_has_outer_alias`.
fn component_decl_has_deep_outer_alias(d: &wasmparser::ComponentTypeDeclaration<'_>) -> bool {
    match d {
        wasmparser::ComponentTypeDeclaration::Type(inner) => {
            component_type_has_outer_alias(inner)
        }
        wasmparser::ComponentTypeDeclaration::Alias(_)
        | wasmparser::ComponentTypeDeclaration::CoreType(_)
        | wasmparser::ComponentTypeDeclaration::Import(_)
        | wasmparser::ComponentTypeDeclaration::Export { .. } => false,
    }
}

/// Try to decompose a nested `wasmparser::ComponentType` into
/// a structural `InnerComponentType`. Returns `None` when the
/// inner shape has typed refs the reader would resolve against
/// the WRONG index space (inner bodies use their own local
/// type space, not the outer's `ctx.component_types`). Callers
/// that see `Some(RecursiveOpaque)` MUST route emission back
/// through the enclosing decl's `raw` bytes; only the terminal
/// variants (Func without typed refs, Resource without dtor
/// refs) are ref-safe.
///
/// Today this is inspection-only substrate — the writer keeps
/// using `raw` bytes because inner-ref resolution requires the
/// enclosing body's local index space, which the reader
/// doesn't yet track. When that substrate lands, the writer
/// can flip to structural emit here too.
/// Local component-type-space table for an enclosing type body.
/// Each entry represents one slot in the body's local type
/// space; `Some(outer_id)` means the slot resolves to an outer
/// IR ComponentTypeId (via `alias outer 1`), `None` means the
/// slot is locally-defined or resolves through a chain the
/// reader can't trace back to an outer ID.
type LocalTypeMap = Vec<Option<ComponentTypeId>>;

/// Resolve `alias outer C X` from a body whose enclosing scopes
/// are `enclosing_maps` (ordered outermost → immediate enclosing;
/// empty at top level). `ctx` is the outermost component's type
/// space; `count == enclosing_maps.len() + 1` reaches it. `None`
/// means the slot can't be routed back to an outer arena entry —
/// the caller will emit `LocalRef` for that slot.
fn resolve_outer_alias_type(
    count: u32,
    index: u32,
    ctx: &ImportContext,
    enclosing_maps: &[&LocalTypeMap],
) -> Option<ComponentTypeId> {
    let effective = count as usize;
    let depth = enclosing_maps.len();
    if effective == 0 {
        return None;
    }
    if effective == depth + 1 {
        return ctx.component_types.get(index as usize).copied();
    }
    if effective <= depth {
        let target = enclosing_maps[depth - effective];
        return target.get(index as usize).copied().flatten();
    }
    // count > depth + 1: out of range (malformed for the given
    // nesting depth) — conservative None so the caller emits
    // LocalRef.
    None
}

fn build_instance_local_type_map(
    wp_decls: &[WpInstanceTypeDeclaration<'_>],
    ctx: &ImportContext,
    enclosing_maps: &[&LocalTypeMap],
) -> LocalTypeMap {
    let mut map = Vec::new();
    for d in wp_decls {
        match d {
            WpInstanceTypeDeclaration::Type(_) => map.push(None),
            WpInstanceTypeDeclaration::Alias(a) => match a {
                wasmparser::ComponentAlias::Outer {
                    kind: WpComponentOuterAliasKind::Type,
                    count,
                    index,
                } => {
                    map.push(resolve_outer_alias_type(*count, *index, ctx, enclosing_maps));
                }
                wasmparser::ComponentAlias::InstanceExport {
                    kind: ComponentExternalKind::Type,
                    ..
                } => map.push(None),
                _ => {}
            },
            WpInstanceTypeDeclaration::Export { ty, .. } => {
                if matches!(ty, WpComponentTypeRef::Type(_)) {
                    map.push(None);
                }
            }
            _ => {}
        }
    }
    map
}

fn build_component_local_type_map(
    wp_decls: &[wasmparser::ComponentTypeDeclaration<'_>],
    ctx: &ImportContext,
    enclosing_maps: &[&LocalTypeMap],
) -> LocalTypeMap {
    let mut map = Vec::new();
    for d in wp_decls {
        match d {
            wasmparser::ComponentTypeDeclaration::Type(_) => map.push(None),
            wasmparser::ComponentTypeDeclaration::Alias(a) => match a {
                wasmparser::ComponentAlias::Outer {
                    kind: WpComponentOuterAliasKind::Type,
                    count,
                    index,
                } => {
                    map.push(resolve_outer_alias_type(*count, *index, ctx, enclosing_maps));
                }
                wasmparser::ComponentAlias::InstanceExport {
                    kind: ComponentExternalKind::Type,
                    ..
                } => map.push(None),
                _ => {}
            },
            wasmparser::ComponentTypeDeclaration::Import(imp) => {
                if matches!(imp.ty, WpComponentTypeRef::Type(_)) {
                    map.push(None);
                }
            }
            wasmparser::ComponentTypeDeclaration::Export { ty, .. } => {
                if matches!(ty, WpComponentTypeRef::Type(_)) {
                    map.push(None);
                }
            }
            _ => {}
        }
    }
    map
}

fn try_decompose_inner_component_type(
    ty: &WpComponentType<'_>,
    _ctx: &ImportContext,
    local_map: &LocalTypeMap,
    enclosing_maps: &[&LocalTypeMap],
) -> Result<Option<Box<crate::ir::InnerComponentType>>> {
    Ok(Some(Box::new(match ty {
        WpComponentType::Resource { rep, dtor } => {
            // Resource dtor is a raw core-func index. The dtor
            // lives in the outer's core-func space, not the
            // enclosing type body's local space, so this ref is
            // safe.
            crate::ir::InnerComponentType::Resource(ResourceType {
                rep: translate_core_val_type(*rep)?,
                dtor: *dtor,
            })
        }
        WpComponentType::Func(ft) => {
            // Try to translate params/result. Each typed ref
            // must resolve through `local_map`; if any ref
            // hits a `None` slot (locally-defined type we
            // can't route back to the outer arena), fall
            // back to opaque. `async_` is preserved verbatim —
            // structural inner-Func decomposition works for
            // both sync and async signatures.
            let mut ok = true;
            let mut params = Vec::with_capacity(ft.params.len());
            for (name, wp_ty) in ft.params.iter() {
                match translate_inner_val_type(wp_ty, local_map) {
                    Some(t) => params.push(ComponentFuncParam {
                        name: (*name).to_string(),
                        ty: t,
                    }),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            let mut result = None;
            if ok {
                if let Some(r) = ft.result.as_ref() {
                    match translate_inner_val_type(r, local_map) {
                        Some(t) => result = Some(t),
                        None => ok = false,
                    }
                }
            }
            if ok {
                crate::ir::InnerComponentType::Func(ComponentFuncType {
                    params,
                    result,
                    async_: ft.async_,
                })
            } else {
                crate::ir::InnerComponentType::RecursiveOpaque
            }
        }
        WpComponentType::Defined(d) => {
            match translate_inner_defined_type(d, local_map) {
                Some(dt) => crate::ir::InnerComponentType::Defined(Box::new(dt)),
                None => crate::ir::InnerComponentType::RecursiveOpaque,
            }
        }
        WpComponentType::Instance(wp_decls) => {
            // Extend the enclosing-scope stack with the current
            // body's local_map so nested `alias outer C X` decls
            // walk out through it.
            let mut new_enclosing = enclosing_maps.to_vec();
            new_enclosing.push(local_map);
            match build_nested_instance_type_from_wp_decls(wp_decls, _ctx, &new_enclosing) {
                Some(it) => crate::ir::InnerComponentType::Instance(Box::new(it)),
                None => crate::ir::InnerComponentType::RecursiveOpaque,
            }
        }
        WpComponentType::Component(wp_decls) => {
            let mut new_enclosing = enclosing_maps.to_vec();
            new_enclosing.push(local_map);
            match build_nested_component_type_from_wp_decls(wp_decls, _ctx, &new_enclosing) {
                Some(ct) => crate::ir::InnerComponentType::Component(Box::new(ct)),
                None => crate::ir::InnerComponentType::RecursiveOpaque,
            }
        }
    })))
}

/// Inspection-only builder for a nested Instance type appearing
/// inside a Type decl of an enclosing InstanceType /
/// NestedComponentType body. Produces structural decls (with
/// per-decl `raw` and top-level `body` empty — the enclosing
/// decl's `raw` bytes remain the emission source) and a
/// recursively-computed `has_outer_alias_refs`. Returns `None`
/// if any nested decl can't be classified (defensive; today the
/// walker handles all cases so `None` is unreachable, but a
/// future extension may need the fallback).
fn build_nested_instance_type_from_wp_decls(
    wp_decls: &[WpInstanceTypeDeclaration<'_>],
    ctx: &ImportContext,
    enclosing_maps: &[&LocalTypeMap],
) -> Option<crate::ir::InstanceType> {
    let local_map = build_instance_local_type_map(wp_decls, ctx, enclosing_maps);
    let mut decls: Vec<InstanceDecl> = Vec::with_capacity(wp_decls.len());
    let mut exports: Vec<InstanceExportDecl> = Vec::new();
    for d in wp_decls.iter() {
        match d {
            WpInstanceTypeDeclaration::CoreType(inner_ct) => {
                decls.push(InstanceDecl::CoreType {
                    body_hash: hash_core_type(inner_ct),
                    raw: Vec::new(),
                });
            }
            WpInstanceTypeDeclaration::Type(inner_ty) => {
                let is_resource =
                    matches!(inner_ty, WpComponentType::Resource { .. });
                let inner = try_decompose_inner_component_type(
                    inner_ty,
                    ctx,
                    &local_map,
                    enclosing_maps,
                )
                .ok()
                .flatten();
                decls.push(InstanceDecl::Type {
                    body_hash: hash_component_type(inner_ty),
                    is_resource,
                    raw: Vec::new(),
                    inner,
                });
            }
            WpInstanceTypeDeclaration::Alias(a) => match a {
                wasmparser::ComponentAlias::Outer { kind, count, index } => {
                    let ir_kind = match kind {
                        WpComponentOuterAliasKind::CoreModule => OuterAliasKind::CoreModule,
                        WpComponentOuterAliasKind::CoreType => OuterAliasKind::CoreType,
                        WpComponentOuterAliasKind::Type => OuterAliasKind::Type,
                        WpComponentOuterAliasKind::Component => OuterAliasKind::Component,
                    };
                    let resolved_type_id = if matches!(kind, WpComponentOuterAliasKind::Type) {
                        resolve_outer_alias_type(*count, *index, ctx, enclosing_maps)
                    } else {
                        None
                    };
                    decls.push(InstanceDecl::OuterAlias {
                        kind: ir_kind,
                        count: *count,
                        index: *index,
                        resolved_type_id,
                    });
                }
                wasmparser::ComponentAlias::InstanceExport {
                    kind,
                    instance_index,
                    name,
                } => decls.push(InstanceDecl::InstanceExportAlias {
                    kind: translate_component_extern_kind(*kind),
                    instance_index: *instance_index,
                    name: name.to_string(),
                }),
                wasmparser::ComponentAlias::CoreInstanceExport { .. } => {
                    decls.push(InstanceDecl::CoreType {
                        body_hash: 0,
                        raw: Vec::new(),
                    });
                }
            },
            WpInstanceTypeDeclaration::Export { name, ty } => {
                let ir_kind = type_ref_kind(ty);
                let local_target = type_ref_local_index(ty);
                let type_bounds_sub_resource = type_ref_is_sub_resource(ty);
                exports.push(InstanceExportDecl {
                    name: name.name.to_string(),
                    kind: ir_kind,
                });
                decls.push(InstanceDecl::Export {
                    name: name.name.to_string(),
                    kind: ir_kind,
                    local_target,
                    type_bounds_sub_resource,
                });
            }
        }
    }
    let has_outer_alias_refs = wp_decls.iter().any(instance_decl_has_outer_alias);
    let has_deep_outer_alias_refs = wp_decls.iter().any(instance_decl_has_deep_outer_alias);
    Some(crate::ir::InstanceType {
        decls,
        exports,
        has_outer_alias_refs,
        has_deep_outer_alias_refs,
    })
}

/// Symmetric inspection-only builder for a nested Component
/// type. See `build_nested_instance_type_from_wp_decls` for
/// contract; adds Import decl coverage.
fn build_nested_component_type_from_wp_decls(
    wp_decls: &[wasmparser::ComponentTypeDeclaration<'_>],
    ctx: &ImportContext,
    enclosing_maps: &[&LocalTypeMap],
) -> Option<crate::ir::NestedComponentType> {
    use crate::ir::ComponentTypeDecl as CTD;
    let local_map = build_component_local_type_map(wp_decls, ctx, enclosing_maps);
    let mut decls: Vec<CTD> = Vec::with_capacity(wp_decls.len());
    let mut exports: Vec<InstanceExportDecl> = Vec::new();
    let mut imports_flat: Vec<crate::ir::NestedComponentImportDecl> = Vec::new();
    for d in wp_decls.iter() {
        match d {
            wasmparser::ComponentTypeDeclaration::CoreType(inner_ct) => {
                decls.push(CTD::CoreType {
                    body_hash: hash_core_type(inner_ct),
                    raw: Vec::new(),
                });
            }
            wasmparser::ComponentTypeDeclaration::Type(inner_ty) => {
                let is_resource =
                    matches!(inner_ty, WpComponentType::Resource { .. });
                let inner = try_decompose_inner_component_type(
                    inner_ty,
                    ctx,
                    &local_map,
                    enclosing_maps,
                )
                .ok()
                    .flatten();
                decls.push(CTD::Type {
                    body_hash: hash_component_type(inner_ty),
                    is_resource,
                    raw: Vec::new(),
                    inner,
                });
            }
            wasmparser::ComponentTypeDeclaration::Alias(a) => match a {
                wasmparser::ComponentAlias::Outer { kind, count, index } => {
                    let ir_kind = match kind {
                        WpComponentOuterAliasKind::CoreModule => OuterAliasKind::CoreModule,
                        WpComponentOuterAliasKind::CoreType => OuterAliasKind::CoreType,
                        WpComponentOuterAliasKind::Type => OuterAliasKind::Type,
                        WpComponentOuterAliasKind::Component => OuterAliasKind::Component,
                    };
                    let resolved_type_id = if matches!(kind, WpComponentOuterAliasKind::Type) {
                        resolve_outer_alias_type(*count, *index, ctx, enclosing_maps)
                    } else {
                        None
                    };
                    decls.push(CTD::OuterAlias {
                        kind: ir_kind,
                        count: *count,
                        index: *index,
                        resolved_type_id,
                    });
                }
                wasmparser::ComponentAlias::InstanceExport {
                    kind,
                    instance_index,
                    name,
                } => decls.push(CTD::InstanceExportAlias {
                    kind: translate_component_extern_kind(*kind),
                    instance_index: *instance_index,
                    name: name.to_string(),
                }),
                wasmparser::ComponentAlias::CoreInstanceExport { .. } => {
                    decls.push(CTD::CoreType {
                        body_hash: 0,
                        raw: Vec::new(),
                    });
                }
            },
            wasmparser::ComponentTypeDeclaration::Import(imp) => {
                let ir_kind = type_ref_kind(&imp.ty);
                let local_target = type_ref_local_index(&imp.ty);
                let type_bounds_sub_resource = type_ref_is_sub_resource(&imp.ty);
                imports_flat.push(crate::ir::NestedComponentImportDecl {
                    name: imp.name.name.to_string(),
                    kind: ir_kind,
                });
                decls.push(CTD::Import {
                    name: imp.name.name.to_string(),
                    kind: ir_kind,
                    local_target,
                    type_bounds_sub_resource,
                });
            }
            wasmparser::ComponentTypeDeclaration::Export { name, ty } => {
                let ir_kind = type_ref_kind(ty);
                let local_target = type_ref_local_index(ty);
                let type_bounds_sub_resource = type_ref_is_sub_resource(ty);
                exports.push(InstanceExportDecl {
                    name: name.name.to_string(),
                    kind: ir_kind,
                });
                decls.push(CTD::Export {
                    name: name.name.to_string(),
                    kind: ir_kind,
                    local_target,
                    type_bounds_sub_resource,
                });
            }
        }
    }
    let has_outer_alias_refs = wp_decls.iter().any(component_decl_has_outer_alias);
    let has_deep_outer_alias_refs = wp_decls.iter().any(component_decl_has_deep_outer_alias);
    Some(crate::ir::NestedComponentType {
        imports: imports_flat,
        exports,
        decls,
        has_outer_alias_refs,
        has_deep_outer_alias_refs,
    })
}

fn val_type_has_typed_ref(t: &WpComponentValType) -> bool {
    matches!(t, WpComponentValType::Type(_))
}

#[allow(dead_code)]
fn func_type_has_typed_refs(ft: &wasmparser::ComponentFuncType<'_>) -> bool {
    ft.params.iter().any(|(_, t)| val_type_has_typed_ref(t))
        || ft
            .result
            .as_ref()
            .map(val_type_has_typed_ref)
            .unwrap_or(false)
}

#[allow(dead_code)]
fn defined_type_has_typed_refs(d: &WpComponentDefinedType<'_>) -> bool {
    use wasmparser::ComponentDefinedType as W;
    match d {
        W::Primitive(_) => false,
        W::Flags(_) | W::Enum(_) => false,
        W::Record(fields) => {
            fields.iter().any(|(_, t)| val_type_has_typed_ref(t))
        }
        W::Variant(cases) => cases.iter().any(|c| {
            c.ty.as_ref().map(val_type_has_typed_ref).unwrap_or(false)
        }),
        W::List(t)
        | W::FixedLengthList(t, _)
        | W::Option(t) => val_type_has_typed_ref(t),
        W::Map(k, v) => val_type_has_typed_ref(k) || val_type_has_typed_ref(v),
        W::Tuple(ts) => ts.iter().any(val_type_has_typed_ref),
        W::Result { ok, err } => {
            ok.as_ref().map(val_type_has_typed_ref).unwrap_or(false)
                || err.as_ref().map(val_type_has_typed_ref).unwrap_or(false)
        }
        // Own/Borrow carry a raw type index into the enclosing
        // body's LOCAL type space — count as a typed ref.
        W::Own(_) | W::Borrow(_) => true,
        // Stream/Future can carry inner val-types.
        W::Stream(t) | W::Future(t) => {
            t.as_ref().map(val_type_has_typed_ref).unwrap_or(false)
        }
    }
}

/// Fast-path val-type translator that assumes the input is
/// primitive. Panics if the caller violates the assumption —
/// it's only ever called from paths guarded by
/// `val_type_has_typed_ref == false`.
#[allow(dead_code)]
fn translate_primitive_val_type(t: &WpComponentValType) -> ComponentValType {
    match t {
        WpComponentValType::Primitive(p) => {
            ComponentValType::Primitive(translate_primitive(*p))
        }
        WpComponentValType::Type(_) => unreachable!(
            "translate_primitive_val_type invoked on a typed ref — \
             callers must gate with val_type_has_typed_ref first",
        ),
    }
}

/// Inner-scope val-type translator. Resolves typed refs through
/// the enclosing body's local-type map. Slots that route to an
/// outer IR entry become `Ref`; slots that map to `None`
/// (locally-defined sibling Type decls, or refs we can't route
/// through the outer arena) become `LocalRef(idx)` so the writer
/// can re-emit them at the same binary slot. Returns `None` only
/// when `idx` is beyond the local type space (malformed input).
fn translate_inner_val_type(
    t: &WpComponentValType,
    local_map: &LocalTypeMap,
) -> Option<ComponentValType> {
    match t {
        WpComponentValType::Primitive(p) => {
            Some(ComponentValType::Primitive(translate_primitive(*p)))
        }
        WpComponentValType::Type(idx) => {
            let slot = local_map.get(*idx as usize)?;
            match slot {
                Some(outer_id) => Some(ComponentValType::Ref(*outer_id)),
                None => Some(ComponentValType::LocalRef(*idx)),
            }
        }
    }
}

/// Inner-scope defined-type translator, mirroring
/// `translate_defined_type` but routing typed refs through
/// `local_map`. Returns `None` when any inner ref hits a
/// locally-defined slot.
fn translate_inner_defined_type(
    d: &WpComponentDefinedType<'_>,
    local_map: &LocalTypeMap,
) -> Option<DefinedType> {
    use wasmparser::ComponentDefinedType as W;
    Some(match d {
        W::Primitive(p) => DefinedType::Primitive(translate_primitive(*p)),
        W::Record(fields) => {
            let mut rf = Vec::with_capacity(fields.len());
            for (name, t) in fields.iter() {
                rf.push(RecordField {
                    name: (*name).to_string(),
                    ty: translate_inner_val_type(t, local_map)?,
                });
            }
            DefinedType::Record(rf)
        }
        W::Variant(cases) => {
            let mut vc = Vec::with_capacity(cases.len());
            for c in cases.iter() {
                let ty = match c.ty.as_ref() {
                    None => None,
                    Some(t) => Some(translate_inner_val_type(t, local_map)?),
                };
                vc.push(VariantCase {
                    name: c.name.to_string(),
                    ty,
                });
            }
            DefinedType::Variant(vc)
        }
        W::List(t) => DefinedType::List(translate_inner_val_type(t, local_map)?),
        W::Map(k, v) => DefinedType::Map(
            translate_inner_val_type(k, local_map)?,
            translate_inner_val_type(v, local_map)?,
        ),
        W::FixedLengthList(t, n) => DefinedType::FixedLengthList(
            translate_inner_val_type(t, local_map)?,
            *n,
        ),
        W::Tuple(ts) => {
            let mut out = Vec::with_capacity(ts.len());
            for t in ts.iter() {
                out.push(translate_inner_val_type(t, local_map)?);
            }
            DefinedType::Tuple(out)
        }
        W::Flags(names) => {
            DefinedType::Flags(names.iter().map(|n| (*n).to_string()).collect())
        }
        W::Enum(cases) => {
            DefinedType::Enum(cases.iter().map(|n| (*n).to_string()).collect())
        }
        W::Option(t) => DefinedType::Option(translate_inner_val_type(t, local_map)?),
        W::Result { ok, err } => DefinedType::Result {
            ok: match ok {
                Some(t) => Some(translate_inner_val_type(t, local_map)?),
                None => None,
            },
            err: match err {
                Some(t) => Some(translate_inner_val_type(t, local_map)?),
                None => None,
            },
        },
        W::Own(idx) => {
            let id = local_map.get(*idx as usize).copied().flatten()?;
            DefinedType::Own(id)
        }
        W::Borrow(idx) => {
            let id = local_map.get(*idx as usize).copied().flatten()?;
            DefinedType::Borrow(id)
        }
        W::Stream(t) => DefinedType::Stream(match t {
            Some(t) => Some(translate_inner_val_type(t, local_map)?),
            None => None,
        }),
        W::Future(t) => DefinedType::Future(match t {
            Some(t) => Some(translate_inner_val_type(t, local_map)?),
            None => None,
        }),
    })
}

/// Recursively walk a `ComponentType` and report whether ANY
/// `Alias::Outer` shows up inside its declaration streams.
fn component_type_has_outer_alias(t: &WpComponentType<'_>) -> bool {
    match t {
        WpComponentType::Defined(_) => false,
        WpComponentType::Func(_) => false,
        WpComponentType::Resource { .. } => false,
        WpComponentType::Instance(decls) => {
            decls.iter().any(instance_decl_has_outer_alias)
        }
        WpComponentType::Component(decls) => {
            decls.iter().any(component_decl_has_outer_alias)
        }
    }
}

/// Attempt to decompose a wasmparser `ComponentInstance` entry
/// into a structural IR variant. Returns None for shapes we
/// can't classify — the caller falls back to `PassThrough` in
/// that case so we never regress round-trip correctness.
///
/// Both `FromExports` and `Instantiate` decompose today via
/// `resolve_extern_kind_to_item_ref`, which handles every arg
/// kind whose index space `ImportContext` tracks (Func / Type /
/// Module / Component / Instance / Value — see 94e6acd0 and the
/// §60-value substrate close). `Instantiate` additionally
/// requires the target to be a nested component (imported /
/// outer-aliased component targets would need a separate IR
/// variant).
fn try_decompose_component_instance(
    wp: &wasmparser::ComponentInstance<'_>,
    ctx: &ImportContext,
) -> Option<crate::ir::ComponentInstance> {
    match wp {
        wasmparser::ComponentInstance::FromExports(exports) => {
            let mut items = Vec::with_capacity(exports.len());
            for e in exports.iter() {
                let target = resolve_extern_kind_to_item_ref(e.kind, e.index, ctx)?;
                items.push(crate::ir::ComponentInstanceItem {
                    name: e.name.name.to_string(),
                    target,
                });
            }
            Some(crate::ir::ComponentInstance::FromExports(items))
        }
        wasmparser::ComponentInstance::Instantiate {
            component_index,
            args,
        } => {
            // Resolve the target — only nested components resolve
            // to a NestedComponentId (the IR variant this maps to).
            // Imported / outer-aliased components would need a
            // separate IR variant to model cleanly; bail so the
            // caller keeps bytes verbatim.
            let nested_id = *ctx.components.get(*component_index as usize)?;
            let mut ir_args = Vec::with_capacity(args.len());
            for a in args.iter() {
                let target = resolve_extern_kind_to_item_ref(a.kind, a.index, ctx)?;
                ir_args.push(crate::ir::ComponentInstanceItem {
                    name: a.name.to_string(),
                    target,
                });
            }
            Some(crate::ir::ComponentInstance::Instantiate {
                component: nested_id,
                args: ir_args,
            })
        }
    }
}

/// Convert a wasmparser `(ComponentExternalKind, index)` pair to an
/// IR `ComponentInstanceItemRef`. Handles every kind whose index
/// space has an entry in `ImportContext` — Func / Type / Module /
/// Component / Instance / Value (§60). Returns `None` for indices
/// outside the tracked range so the caller falls back to
/// `PassThrough`.
fn resolve_extern_kind_to_item_ref(
    kind: ComponentExternalKind,
    index: u32,
    ctx: &ImportContext,
) -> Option<crate::ir::ComponentInstanceItemRef> {
    use crate::ir::ComponentInstanceItemRef;
    match kind {
        ComponentExternalKind::Func => {
            Some(ComponentInstanceItemRef::Func(
                *ctx.component_funcs.get(index as usize)?,
            ))
        }
        ComponentExternalKind::Type => {
            Some(ComponentInstanceItemRef::Type(
                *ctx.component_types.get(index as usize)?,
            ))
        }
        ComponentExternalKind::Module => {
            Some(ComponentInstanceItemRef::Module(
                *ctx.core_modules.get(index as usize)?,
            ))
        }
        ComponentExternalKind::Component => {
            Some(ComponentInstanceItemRef::Component(
                *ctx.components.get(index as usize)?,
            ))
        }
        ComponentExternalKind::Instance => {
            Some(ComponentInstanceItemRef::Instance(
                *ctx.instances.get(index as usize)?,
            ))
        }
        // §60 value substrate. Value imports and value instance-
        // export aliases both push a `ComponentValue` onto
        // `c.component_values` and populate `ctx.values`, so a
        // structural item ref resolves here. Other value-producing
        // constructs (component start section, canonical
        // resource.new/etc. returns) are not yet modeled — the
        // caller falls back to `PassThrough` in those cases.
        ComponentExternalKind::Value => {
            Some(ComponentInstanceItemRef::Value(
                *ctx.values.get(index as usize)?,
            ))
        }
    }
}

/// Translate a wasmparser core `ValType` onto our IR's `CoreValType`.
/// Component resource `rep` fields use the core value-type space
/// with a hard restriction to funcref / externref per the Component
/// Model spec — other GC ref shapes aren't legal `rep` types. Bails
/// on anything else.
fn translate_core_val_type(v: WpValType) -> Result<CoreValType> {
    Ok(match v {
        WpValType::I32 => CoreValType::I32,
        WpValType::I64 => CoreValType::I64,
        WpValType::F32 => CoreValType::F32,
        WpValType::F64 => CoreValType::F64,
        WpValType::V128 => CoreValType::V128,
        WpValType::Ref(r) => {
            if r.is_func_ref() {
                CoreValType::FuncRef
            } else if r.is_extern_ref() {
                CoreValType::ExternRef
            } else {
                bail!(
                    "component resource rep uses reference type {r:?} — only funcref \
                     and externref are modeled today"
                );
            }
        }
    })
}

/// GC-aware ValType translator used inside core-type structural
/// decomposition. Accepts the full RefType shape: nullable /
/// non-nullable, abstract / concrete / exact heap types, shared
/// composites, rec-group-relative indices. Returns `None` for
/// shapes we still can't structurally represent (there aren't
/// any today — every `wasmparser::HeapType` maps cleanly).
///
/// Prefer `translate_core_val_type` for contexts that spec-
/// restrict to funcref/externref (resource `rep` fields).
fn translate_core_val_type_full(v: WpValType) -> Option<CoreValType> {
    match v {
        WpValType::I32 => Some(CoreValType::I32),
        WpValType::I64 => Some(CoreValType::I64),
        WpValType::F32 => Some(CoreValType::F32),
        WpValType::F64 => Some(CoreValType::F64),
        WpValType::V128 => Some(CoreValType::V128),
        WpValType::Ref(r) => {
            // Fast-path collapse for the two common non-GC shapes.
            if r.is_func_ref() {
                return Some(CoreValType::FuncRef);
            }
            if r.is_extern_ref() {
                return Some(CoreValType::ExternRef);
            }
            let heap = translate_heap_type(r.heap_type())?;
            Some(CoreValType::Ref(crate::ir::CoreRefType {
                nullable: r.is_nullable(),
                heap_type: heap,
            }))
        }
    }
}

fn translate_heap_type(h: wasmparser::HeapType) -> Option<crate::ir::CoreHeapType> {
    use wasmparser::HeapType as WpHeapType;
    match h {
        WpHeapType::Abstract { shared, ty } => Some(crate::ir::CoreHeapType::Abstract {
            shared,
            ty: translate_abstract_heap_type(ty),
        }),
        WpHeapType::Concrete(unpacked) => {
            let idx = translate_unpacked_index(unpacked)?;
            Some(crate::ir::CoreHeapType::Concrete(idx))
        }
        WpHeapType::Exact(unpacked) => {
            let idx = translate_unpacked_index(unpacked)?;
            Some(crate::ir::CoreHeapType::Exact(idx))
        }
    }
}

fn translate_abstract_heap_type(
    ah: wasmparser::AbstractHeapType,
) -> crate::ir::CoreAbstractHeapType {
    use wasmparser::AbstractHeapType as WpAht;
    match ah {
        WpAht::Func => crate::ir::CoreAbstractHeapType::Func,
        WpAht::Extern => crate::ir::CoreAbstractHeapType::Extern,
        WpAht::Any => crate::ir::CoreAbstractHeapType::Any,
        WpAht::None => crate::ir::CoreAbstractHeapType::None,
        WpAht::NoExtern => crate::ir::CoreAbstractHeapType::NoExtern,
        WpAht::NoFunc => crate::ir::CoreAbstractHeapType::NoFunc,
        WpAht::Eq => crate::ir::CoreAbstractHeapType::Eq,
        WpAht::Struct => crate::ir::CoreAbstractHeapType::Struct,
        WpAht::Array => crate::ir::CoreAbstractHeapType::Array,
        WpAht::I31 => crate::ir::CoreAbstractHeapType::I31,
        WpAht::Exn => crate::ir::CoreAbstractHeapType::Exn,
        WpAht::NoExn => crate::ir::CoreAbstractHeapType::NoExn,
        WpAht::Cont => crate::ir::CoreAbstractHeapType::Cont,
        WpAht::NoCont => crate::ir::CoreAbstractHeapType::NoCont,
    }
}

fn translate_unpacked_index(
    ui: wasmparser::UnpackedIndex,
) -> Option<crate::ir::CoreTypeIndex> {
    if let Some(m) = ui.as_module_index() {
        return Some(crate::ir::CoreTypeIndex::Module(m));
    }
    if let Some(r) = ui.as_rec_group_index() {
        return Some(crate::ir::CoreTypeIndex::RecGroup(r));
    }
    // Runtime CoreTypeId shape — internal to wasmparser's
    // validator and never appears in decoded binaries. If we
    // ever see it, bail cleanly.
    None
}

fn translate_packed_index(
    pi: wasmparser::PackedIndex,
) -> Option<crate::ir::CoreTypeIndex> {
    translate_unpacked_index(pi.unpack())
}

/// Attempt to decompose a wasmparser component-scope core-type
/// entry into a structural `CoreType` variant. Returns `None` for
/// shapes we can't yet classify structurally — the caller falls
/// back to `PassThrough` so the raw bytes survive round-trip.
///
/// Handled today (structural):
///   * Single-entry implicit rec group with a final / non-shared /
///     no-supertype Func-composite sub-type → `CoreType::Func`
///     (fast-path collapse).
///   * Any rec group whose every sub-type has params/results
///     translatable through `translate_core_val_type` → `CoreType::
///     Rec`. Covers explicit/multi-entry rec groups, GC composite
///     kinds (Struct / Array / Cont), supertype chains, non-final
///     sub-types, and shared composites.
///   * `CoreType::Module` — classified with raw bytes captured.
///
/// Deferred (falls through to `PassThrough`):
///   * Any sub-type whose element / value types contain GC ref
///     shapes outside the modeled `CoreValType` subset (only
///     funcref and externref are structural today).
fn try_decompose_core_type(
    wp: &wasmparser::CoreType<'_>,
    encoded: &[u8],
) -> Option<CoreType> {
    use wasmparser::{CompositeInnerType, CoreType as WpCoreType};
    match wp {
        WpCoreType::Rec(rec) => {
            let mut ir_subs: Vec<crate::ir::CoreSubType> = Vec::new();
            for sub in rec.types() {
                let composite = &sub.composite_type;
                let ir_composite = match &composite.inner {
                    CompositeInnerType::Func(ft) => {
                        let params: Vec<CoreValType> = ft
                            .params()
                            .iter()
                            .map(|v| translate_core_val_type_full(*v))
                            .collect::<Option<_>>()?;
                        let results: Vec<CoreValType> = ft
                            .results()
                            .iter()
                            .map(|v| translate_core_val_type_full(*v))
                            .collect::<Option<_>>()?;
                        crate::ir::CoreCompositeType::Func(crate::ir::CoreFuncSig {
                            params,
                            results,
                        })
                    }
                    CompositeInnerType::Struct(st) => {
                        let fields: Vec<crate::ir::CoreFieldType> = st
                            .fields
                            .iter()
                            .map(translate_field_type)
                            .collect::<Option<_>>()?;
                        crate::ir::CoreCompositeType::Struct(crate::ir::CoreStructType {
                            fields,
                        })
                    }
                    CompositeInnerType::Array(at) => {
                        let field = translate_field_type(&at.0)?;
                        crate::ir::CoreCompositeType::Array(field)
                    }
                    CompositeInnerType::Cont(ct) => {
                        // Continuation types reference a func-type
                        // by index. Preserve module-scope vs.
                        // rec-group-relative distinction via
                        // `CoreTypeIndex`.
                        let idx = translate_packed_index(ct.0)?;
                        crate::ir::CoreCompositeType::Cont(idx)
                    }
                };
                // Supertype refs also come as `PackedIndex`;
                // preserve module-scope vs. rec-group-relative
                // through `CoreTypeIndex`.
                let supertype_idx = match sub.supertype_idx {
                    Some(pi) => Some(translate_packed_index(pi)?),
                    None => None,
                };
                ir_subs.push(crate::ir::CoreSubType {
                    is_final: sub.is_final,
                    supertype_idx,
                    shared: composite.shared,
                    composite: ir_composite,
                });
            }
            if ir_subs.is_empty() {
                return None;
            }
            // Fast-path: single-entry implicit rec group of a plain
            // Func composite (final / non-shared / no supertype)
            // collapses to `CoreType::Func` — the shape most passes
            // and tests expect. Anything wider stays as
            // `CoreType::Rec` for structural inspection.
            if ir_subs.len() == 1 && !rec.is_explicit_rec_group() {
                let sub = &ir_subs[0];
                if sub.is_final
                    && sub.supertype_idx.is_none()
                    && !sub.shared
                {
                    if let crate::ir::CoreCompositeType::Func(sig) = &sub.composite {
                        return Some(CoreType::Func {
                            params: sig.params.clone(),
                            results: sig.results.clone(),
                        });
                    }
                }
            }
            Some(CoreType::Rec { types: ir_subs })
        }
        WpCoreType::Module(_) => Some(CoreType::Module {
            encoded: encoded.to_vec(),
        }),
    }
}

/// Translate a wasmparser `FieldType` (GC struct / array
/// element type) into our IR shape. Bails to `None` when the
/// storage-type value can't be mapped through
/// `translate_core_val_type` (any ref shape beyond funcref /
/// externref).
fn translate_field_type(
    ft: &wasmparser::FieldType,
) -> Option<crate::ir::CoreFieldType> {
    use wasmparser::StorageType as WpStorageType;
    let element = match ft.element_type {
        WpStorageType::I8 => crate::ir::CoreStorageType::I8,
        WpStorageType::I16 => crate::ir::CoreStorageType::I16,
        WpStorageType::Val(v) => {
            crate::ir::CoreStorageType::Val(translate_core_val_type_full(v)?)
        }
    };
    Some(crate::ir::CoreFieldType {
        element_type: element,
        mutable: ft.mutable,
    })
}

/// Translate every wasmparser `CanonicalFunction` variant we
/// don't already handle explicitly (Lift, Lower, Resource*)
/// into an IR `CanonicalOp`. Bails when a type index or option
/// can't be resolved through `ctx`.
fn translate_canonical_op(
    cf: &wasmparser::CanonicalFunction,
    ctx: &ImportContext,
) -> Result<CanonicalOp> {
    use wasmparser::CanonicalFunction as W;

    let resolve_ty = |idx: u32, label: &str| -> Result<ComponentTypeId> {
        ctx.component_types
            .get(idx as usize)
            .copied()
            .with_context(|| format!("{label} references unknown component type {idx}"))
    };

    let map_val_ty = |v: &wasmparser::ComponentValType| -> Result<ComponentValType> {
        translate_component_val_type_ctx(v, ctx)
    };

    let map_core_ty = |v: wasmparser::ValType| -> Result<CoreValType> {
        translate_core_val_type(v)
    };

    Ok(match cf {
        W::Lift { .. } | W::Lower { .. } | W::ResourceNew { .. } | W::ResourceDrop { .. }
        | W::ResourceRep { .. } => {
            bail!("translate_canonical_op called on a variant handled elsewhere: {cf:?}")
        }
        W::ThreadSpawnRef { func_ty_index } => {
            CanonicalOp::ThreadSpawnRef(resolve_ty(*func_ty_index, "thread.spawn_ref func-ty")?)
        }
        W::ThreadSpawnIndirect {
            func_ty_index,
            table_index,
        } => CanonicalOp::ThreadSpawnIndirect {
            func_ty: resolve_ty(*func_ty_index, "thread.spawn_indirect func-ty")?,
            table_index: *table_index,
        },
        W::ThreadAvailableParallelism => CanonicalOp::ThreadAvailableParallelism,
        W::BackpressureInc => CanonicalOp::BackpressureInc,
        W::BackpressureDec => CanonicalOp::BackpressureDec,
        W::TaskReturn { result, options } => CanonicalOp::TaskReturn {
            result: result.as_ref().map(map_val_ty).transpose()?,
            options: translate_canonical_options(options, ctx)?,
        },
        W::TaskCancel => CanonicalOp::TaskCancel,
        W::ContextGet { ty, slot } => CanonicalOp::ContextGet {
            ty: map_core_ty(*ty)?,
            slot: *slot,
        },
        W::ContextSet { ty, slot } => CanonicalOp::ContextSet {
            ty: map_core_ty(*ty)?,
            slot: *slot,
        },
        W::ThreadYield { cancellable } => CanonicalOp::ThreadYield {
            cancellable: *cancellable,
        },
        W::SubtaskDrop => CanonicalOp::SubtaskDrop,
        W::SubtaskCancel { async_ } => CanonicalOp::SubtaskCancel { async_: *async_ },
        W::StreamNew { ty } => CanonicalOp::StreamNew(resolve_ty(*ty, "stream.new ty")?),
        W::StreamRead { ty, options } => CanonicalOp::StreamRead {
            ty: resolve_ty(*ty, "stream.read ty")?,
            options: translate_canonical_options(options, ctx)?,
        },
        W::StreamWrite { ty, options } => CanonicalOp::StreamWrite {
            ty: resolve_ty(*ty, "stream.write ty")?,
            options: translate_canonical_options(options, ctx)?,
        },
        W::StreamCancelRead { ty, async_ } => CanonicalOp::StreamCancelRead {
            ty: resolve_ty(*ty, "stream.cancel_read ty")?,
            async_: *async_,
        },
        W::StreamCancelWrite { ty, async_ } => CanonicalOp::StreamCancelWrite {
            ty: resolve_ty(*ty, "stream.cancel_write ty")?,
            async_: *async_,
        },
        W::StreamDropReadable { ty } => {
            CanonicalOp::StreamDropReadable(resolve_ty(*ty, "stream.drop_readable ty")?)
        }
        W::StreamDropWritable { ty } => {
            CanonicalOp::StreamDropWritable(resolve_ty(*ty, "stream.drop_writable ty")?)
        }
        W::FutureNew { ty } => CanonicalOp::FutureNew(resolve_ty(*ty, "future.new ty")?),
        W::FutureRead { ty, options } => CanonicalOp::FutureRead {
            ty: resolve_ty(*ty, "future.read ty")?,
            options: translate_canonical_options(options, ctx)?,
        },
        W::FutureWrite { ty, options } => CanonicalOp::FutureWrite {
            ty: resolve_ty(*ty, "future.write ty")?,
            options: translate_canonical_options(options, ctx)?,
        },
        W::FutureCancelRead { ty, async_ } => CanonicalOp::FutureCancelRead {
            ty: resolve_ty(*ty, "future.cancel_read ty")?,
            async_: *async_,
        },
        W::FutureCancelWrite { ty, async_ } => CanonicalOp::FutureCancelWrite {
            ty: resolve_ty(*ty, "future.cancel_write ty")?,
            async_: *async_,
        },
        W::FutureDropReadable { ty } => {
            CanonicalOp::FutureDropReadable(resolve_ty(*ty, "future.drop_readable ty")?)
        }
        W::FutureDropWritable { ty } => {
            CanonicalOp::FutureDropWritable(resolve_ty(*ty, "future.drop_writable ty")?)
        }
        W::ErrorContextNew { options } => CanonicalOp::ErrorContextNew {
            options: translate_canonical_options(options, ctx)?,
        },
        W::ErrorContextDebugMessage { options } => CanonicalOp::ErrorContextDebugMessage {
            options: translate_canonical_options(options, ctx)?,
        },
        W::ErrorContextDrop => CanonicalOp::ErrorContextDrop,
        W::WaitableSetNew => CanonicalOp::WaitableSetNew,
        W::WaitableSetWait { cancellable, memory } => CanonicalOp::WaitableSetWait {
            cancellable: *cancellable,
            memory: *memory,
        },
        W::WaitableSetPoll { cancellable, memory } => CanonicalOp::WaitableSetPoll {
            cancellable: *cancellable,
            memory: *memory,
        },
        W::WaitableSetDrop => CanonicalOp::WaitableSetDrop,
        W::WaitableJoin => CanonicalOp::WaitableJoin,
        W::ThreadIndex => CanonicalOp::ThreadIndex,
        W::ThreadNewIndirect {
            func_ty_index,
            table_index,
        } => CanonicalOp::ThreadNewIndirect {
            func_ty: resolve_ty(*func_ty_index, "thread.new_indirect func-ty")?,
            table_index: *table_index,
        },
        W::ThreadResumeLater => CanonicalOp::ThreadResumeLater,
        W::ThreadSuspend { cancellable } => CanonicalOp::ThreadSuspend {
            cancellable: *cancellable,
        },
        W::ThreadSuspendThenResume { cancellable } => CanonicalOp::ThreadSuspendThenResume {
            cancellable: *cancellable,
        },
        W::ThreadYieldThenResume { cancellable } => CanonicalOp::ThreadYieldThenResume {
            cancellable: *cancellable,
        },
        W::ThreadSuspendThenPromote { cancellable } => CanonicalOp::ThreadSuspendThenPromote {
            cancellable: *cancellable,
        },
        W::ThreadYieldThenPromote { cancellable } => CanonicalOp::ThreadYieldThenPromote {
            cancellable: *cancellable,
        },
    })
}

/// Cheap hash of a wasmparser `ComponentType` used for
/// content-addressable fingerprinting of inner `Type` decls
/// inside instance-type / component-type bodies. Uses the
/// Debug representation as the input — stable per wasmparser
/// version and different types produce different strings.
fn hash_component_type(t: &wasmparser::ComponentType<'_>) -> u64 {
    let s = format!("{t:?}");
    fnv1a(s.as_bytes())
}

/// Symmetric hash for inner CoreType decls.
fn hash_core_type(t: &wasmparser::CoreType<'_>) -> u64 {
    let s = format!("{t:?}");
    fnv1a(s.as_bytes())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Walk an instance-type body and return the byte range each
/// declaration occupies (relative to `body`). `body` starts at the
/// 0x42 InstanceType variant tag; after the tag comes a LEB decl
/// count followed by each `InstanceTypeDeclaration` in sequence.
///
/// Returns an empty vec on any parse failure — a future writer
/// slice consumes this best-effort (empty `raw` on a decl means
/// "fall back to whole-body re-encode"). Groundwork for the
/// per-decl emit path described in `docs/deferred.md`.
fn compute_instance_decl_ranges(body: &[u8]) -> Vec<(usize, usize)> {
    use wasmparser::{BinaryReader, FromReader};
    let mut r = BinaryReader::new(body, 0);
    // Consume the InstanceType variant tag (0x42) so subsequent
    // reads land on the decl count.
    if r.read_u8().is_err() {
        return Vec::new();
    }
    let count = match r.read_var_u32() {
        Ok(n) => n,
        Err(_) => return Vec::new(),
    };
    let mut ranges = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let start = r.current_position();
        if WpInstanceTypeDeclaration::from_reader(&mut r).is_err() {
            return Vec::new();
        }
        let end = r.current_position();
        ranges.push((start, end));
    }
    ranges
}

/// Symmetric to `compute_instance_decl_ranges`, but for a
/// component-type body (variant tag 0x41), whose inner decls follow
/// the `ComponentTypeDeclaration` shape (adds `Import`).
fn compute_component_decl_ranges(body: &[u8]) -> Vec<(usize, usize)> {
    use wasmparser::{BinaryReader, FromReader};
    let mut r = BinaryReader::new(body, 0);
    if r.read_u8().is_err() {
        return Vec::new();
    }
    let count = match r.read_var_u32() {
        Ok(n) => n,
        Err(_) => return Vec::new(),
    };
    let mut ranges = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let start = r.current_position();
        if wasmparser::ComponentTypeDeclaration::from_reader(&mut r).is_err() {
            return Vec::new();
        }
        let end = r.current_position();
        ranges.push((start, end));
    }
    ranges
}
