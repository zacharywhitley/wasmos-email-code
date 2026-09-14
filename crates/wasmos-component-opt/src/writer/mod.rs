//! IR → component binary emitter.
//!
//! Assigns binary indices from stable IR IDs and drives
//! `wasm-encoder::ComponentBuilder`. See §13 and §14 of the project
//! spec — output is deterministic in a canonical order.
//!
//! Emission strategy: for every index-space entity we iterate the
//! backing arena in insertion order and dispatch on the variant to
//! call the right `ComponentBuilder` method. Section positioning in
//! the output binary is decided by the builder from the sequence of
//! calls; because IR insertion order was set by the reader in binary
//! order, it already respects dependency order.

use std::cell::RefCell;
use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use wasm_encoder::{
    CanonicalOption as EncCanonicalOption, ComponentBuilder, ComponentExportKind,
    ComponentTypeRef as EncComponentTypeRef, ComponentValType as EncComponentValType,
    ExportKind as EncExportKind, ModuleArg, PrimitiveValType as EncPrimitiveValType,
    TypeBounds as EncTypeBounds,
};

use crate::ir::{
    Alias, ArenaId, CanonicalOption, Component, ComponentExportTarget, ComponentExternKind,
    ComponentFunc, ComponentFuncId, ComponentInstance as IrComponentInstance,
    ComponentInstanceItem, ComponentInstanceItemRef, ComponentType, ComponentTypeId,
    ComponentTypeRef, ComponentValType, CoreExportItem, CoreExternKind, CoreFunc, CoreFuncId,
    CoreInstance, CoreInstanceId, CoreModuleId, CoreType, CoreTypeId, CoreValType, DefinedType,
    ImportId, InstanceId,
    NestedComponentId, PassThroughKind, PassThroughType, PrimitiveValType, ResourceType,
    TypeBounds,
};

/// Diagnostic counters recording how the structural writer paths
/// resolved each Instance-type / NestedComponent-type entry it
/// emitted. Read via `take_writer_stats()` after `encode()`.
/// Per-thread; call `reset_writer_stats()` before an `encode()`
/// whose counters you want to inspect.
///
/// The raw-body fallback was removed 2026-09-12 after the corpus
/// sweep confirmed it was unreachable across every fixture and
/// downstream artifact, so today's stats only report structural
/// emit counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WriterStats {
    pub instance_structural: u64,
    pub component_structural: u64,
    /// Per-inner-decl counters. Track how often each variant of
    /// `InnerComponentType` gets emitted via the structural path
    /// vs falls back to the captured `raw` bytes. Complements
    /// the top-level structural/raw ratio with per-decl detail —
    /// useful for verifying the writer flip for `Func` / `Defined`
    /// stays on the structural path in practice.
    pub inner_func_structural: u64,
    pub inner_func_raw_fallback: u64,
    pub inner_defined_structural: u64,
    pub inner_defined_raw_fallback: u64,
    pub inner_resource_structural: u64,
    pub inner_instance_structural: u64,
    pub inner_instance_raw_fallback: u64,
    pub inner_component_structural: u64,
    pub inner_component_raw_fallback: u64,
}

thread_local! {
    static WRITER_STATS: RefCell<WriterStats> = const { RefCell::new(WriterStats {
        instance_structural: 0,
        component_structural: 0,
        inner_func_structural: 0,
        inner_func_raw_fallback: 0,
        inner_defined_structural: 0,
        inner_defined_raw_fallback: 0,
        inner_resource_structural: 0,
        inner_instance_structural: 0,
        inner_instance_raw_fallback: 0,
        inner_component_structural: 0,
        inner_component_raw_fallback: 0,
    }) };
}

fn bump_instance_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().instance_structural += 1);
}
fn bump_component_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().component_structural += 1);
}
pub(crate) fn bump_inner_func_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_func_structural += 1);
}
pub(crate) fn bump_inner_func_raw_fallback() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_func_raw_fallback += 1);
}
pub(crate) fn bump_inner_defined_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_defined_structural += 1);
}
pub(crate) fn bump_inner_defined_raw_fallback() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_defined_raw_fallback += 1);
}
pub(crate) fn bump_inner_resource_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_resource_structural += 1);
}
pub(crate) fn bump_inner_instance_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_instance_structural += 1);
}
pub(crate) fn bump_inner_instance_raw_fallback() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_instance_raw_fallback += 1);
}
pub(crate) fn bump_inner_component_structural() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_component_structural += 1);
}
pub(crate) fn bump_inner_component_raw_fallback() {
    WRITER_STATS.with(|s| s.borrow_mut().inner_component_raw_fallback += 1);
}

/// Reset the per-thread writer stats to zero. Call before an
/// `encode()` whose counters you want to inspect.
pub fn reset_writer_stats() {
    WRITER_STATS.with(|s| *s.borrow_mut() = WriterStats::default());
}

/// Snapshot the per-thread writer stats without resetting.
pub fn writer_stats() -> WriterStats {
    WRITER_STATS.with(|s| *s.borrow())
}

/// Reset and return the previous stats value — one-shot API for
/// tests. Equivalent to `let s = writer_stats(); reset_writer_stats(); s`.
pub fn take_writer_stats() -> WriterStats {
    WRITER_STATS.with(|s| {
        let prev = *s.borrow();
        *s.borrow_mut() = WriterStats::default();
        prev
    })
}

pub fn encode(c: &Component) -> Result<Vec<u8>> {
    // Two modes:
    //   * If `c.section_order` was populated by the reader, we walk it
    //     and emit items in source-binary order — required whenever
    //     type sections, import sections, and alias sections
    //     interleave (i.e. any WIT-generated composed component).
    //   * Otherwise we fall through to the per-arena flow — backwards
    //     compatibility with hand-built IRs and the synthetic tests.
    if !c.section_order.is_empty() {
        return encode_ordered(c);
    }

    let mut b = ComponentBuilder::default();

    let mut core_module_idx: HashMap<CoreModuleId, u32> = HashMap::new();
    let mut core_instance_idx: HashMap<CoreInstanceId, u32> = HashMap::new();
    let mut core_func_idx: HashMap<CoreFuncId, u32> = HashMap::new();
    let mut component_type_idx: HashMap<ComponentTypeId, u32> = HashMap::new();
    let mut component_func_idx: HashMap<ComponentFuncId, u32> = HashMap::new();
    let mut nested_component_idx: HashMap<NestedComponentId, u32> = HashMap::new();
    let mut instance_idx: HashMap<InstanceId, u32> = HashMap::new();
    let mut value_idx: HashMap<crate::ir::ValueId, u32> = HashMap::new();
    let mut core_memory_idx: HashMap<crate::ir::AliasId, u32> = HashMap::new();
    let mut import_produced_func_idx: HashMap<ImportId, u32> = HashMap::new();

    // Component types come first — imports and canonical operations reference them.
    for (id, ty) in c.component_types.iter() {
        match ty {
            ComponentType::Func(ft) => {
                let (idx, mut enc) = b.type_function(None);
                // `async_(bool)` must be called before params/result
                // per wasm-encoder — encodes the 0x40/0x43 sync/async
                // discriminant into the function-type body.
                enc.async_(ft.async_);
                let params: Vec<(&str, EncComponentValType)> = ft
                    .params
                    .iter()
                    .map(|p| {
                        Ok::<_, anyhow::Error>((
                            p.name.as_str(),
                            translate_val_type_via_map(&p.ty, &component_type_idx)?,
                        ))
                    })
                    .collect::<Result<_>>()?;
                let result = ft
                    .result
                    .as_ref()
                    .map(|r| translate_val_type_via_map(r, &component_type_idx))
                    .transpose()?;
                enc.params(params).result(result);
                component_type_idx.insert(id, idx);
            }
            ComponentType::PassThrough(pt) => {
                let idx = emit_pass_through_type(&mut b, pt).with_context(|| {
                    format!(
                        "re-emitting pass-through component type {:?} ({:?})",
                        id, pt.kind
                    )
                })?;
                component_type_idx.insert(id, idx);
            }
            ComponentType::AliasSlot(_) => {
                // The alias itself is emitted later in the aliases
                // loop. Skip here; the index-space bookkeeping is
                // handled by ComponentBuilder when the alias lands.
            }
            ComponentType::ImportSlot(_) => {
                // The import itself is emitted via the imports
                // loop / section_order Import branch. Skip here;
                // component_type_idx for this slot is populated
                // when the corresponding Import emits.
            }
            ComponentType::ExportSlot(_) => {
                // The export itself is emitted via the exports
                // loop / section_order Export branch. Skip here;
                // component_type_idx is populated when it emits.
            }
            ComponentType::Instance(it) => {
                let idx = emit_instance_type_structural_or_fallback(
                    &mut b,
                    it,
                    &component_type_idx,
                )
                .with_context(|| {
                    format!("emitting structural instance type {:?}", id)
                })?;
                component_type_idx.insert(id, idx);
            }
            ComponentType::Defined(dt) => {
                let idx = emit_defined_type(&mut b, dt, &component_type_idx).with_context(
                    || format!("emitting structural defined type {:?}", id),
                )?;
                component_type_idx.insert(id, idx);
            }
            ComponentType::Resource(r) => {
                let idx = emit_resource_type(&mut b, r).with_context(|| {
                    format!("emitting structural resource type {:?}", id)
                })?;
                component_type_idx.insert(id, idx);
            }
            ComponentType::Component(ct) => {
                let idx = emit_component_type_structural_or_fallback(
                    &mut b,
                    ct,
                    &component_type_idx,
                )
                .with_context(|| {
                    format!("emitting structural component type {:?}", id)
                })?;
                component_type_idx.insert(id, idx);
            }
        }
    }

    // Component-scope core types (§10) — canonical Memory/CoreType
    // options resolve through the produced binary indices. Fixed-
    // order writer only fires when `section_order` is empty; the
    // section-ordered path emits these via `SectionItem::CoreType`.
    let mut core_type_idx: HashMap<CoreTypeId, u32> = HashMap::new();
    for (id, ty) in c.core_types.iter() {
        let idx = emit_core_type(&mut b, ty)?;
        core_type_idx.insert(id, idx);
    }
    let _ = &core_type_idx;

    // Imports next: they produce entries in various index spaces.
    // Pre-populate `component_func_idx` for any ComponentFunc::Import
    // entries so later core-func lowers can resolve their target.
    for (id, import) in c.imports.iter() {
        let type_ref = translate_type_ref(&import.type_ref, &component_type_idx)?;
        let produced = b.import(import.name.as_str(), type_ref);
        match &import.type_ref {
            ComponentTypeRef::Func(_) => {
                import_produced_func_idx.insert(id, produced);
                for (cf_id, cf) in c.component_funcs.iter() {
                    if let ComponentFunc::Import(iid) = cf {
                        if *iid == id {
                            component_func_idx.insert(cf_id, produced);
                        }
                    }
                }
            }
            // Type-kind imports produce a new entry in the
            // component-type index space. Wire the produced
            // binary index into component_type_idx so downstream
            // refs to the corresponding ImportSlot resolve.
            ComponentTypeRef::Type(_) => {
                for (ct_id, ty) in c.component_types.iter() {
                    if let ComponentType::ImportSlot(iid) = ty {
                        if *iid == id {
                            component_type_idx.insert(ct_id, produced);
                        }
                    }
                }
            }
            // Value imports populate the value index space (§60).
            // Wire the produced binary index into value_idx so
            // downstream `ComponentInstanceItemRef::Value(vid)`
            // consumers resolve.
            ComponentTypeRef::Value(_) => {
                for (vid, cv) in c.component_values.iter() {
                    if let crate::ir::ComponentValue::Import(iid) = cv {
                        if *iid == id {
                            value_idx.insert(vid, produced);
                        }
                    }
                }
            }
            // Instance / Module / Component imports produce
            // entries in their own index spaces which aren't
            // referenced structurally by the IR today.
            ComponentTypeRef::Instance(_)
            | ComponentTypeRef::Module(_)
            | ComponentTypeRef::Component(_) => {}
        }
    }

    // Core modules and their instantiations.
    for (id, module) in c.core_modules.iter() {
        let idx = b.core_module_raw(None, &module.bytes);
        core_module_idx.insert(id, idx);
    }
    // Nested components pass through as opaque bytes.
    for (id, nested) in c.nested_components.iter() {
        let idx = b.component_raw(None, &nested.bytes);
        nested_component_idx.insert(id, idx);
    }
    for (id, inst) in c.core_instances.iter() {
        match inst {
            CoreInstance::Instantiate { module, args } => {
                let module_idx = *core_module_idx.get(module).with_context(|| {
                    format!("core instance {id:?} references unknown module {module:?}")
                })?;
                let encoded_args: Vec<(&str, ModuleArg)> = args
                    .iter()
                    .map(|a| {
                        let inst_idx = *core_instance_idx.get(&a.instance).with_context(|| {
                            format!(
                                "core instance {id:?} arg {:?} references unknown core \
                                 instance {:?}",
                                a.name, a.instance
                            )
                        })?;
                        Ok((a.name.as_str(), ModuleArg::Instance(inst_idx)))
                    })
                    .collect::<Result<_>>()?;
                let idx = b.core_instantiate(None, module_idx, encoded_args);
                core_instance_idx.insert(id, idx);
            }
            CoreInstance::FromExports { items } => {
                let idx = emit_core_instantiate_exports(&mut b, items);
                core_instance_idx.insert(id, idx);
            }
        }
    }

    // Component-level instances. PassThrough round-trips via
    // wasmparser; Instantiate / FromExports emit structurally by
    // resolving typed IR targets to binary indices.
    for (id, inst) in c.instances.iter() {
        let produced = emit_component_instance(
            &mut b,
            id,
            inst,
            &core_module_idx,
            &component_type_idx,
            &component_func_idx,
            &nested_component_idx,
            &instance_idx,
            &value_idx,
        )?;
        if let Some(idx) = produced {
            instance_idx.insert(id, idx);
        }
    }

    // Emit non-Func core-instance-export aliases first — the reader
    // sees them in their original order but the IR doesn't materialize
    // typed entities for them, so the writer has to walk the aliases
    // arena and emit any alias that isn't already backed by a CoreFunc.
    let mut aliases_emitted_by_core_func: std::collections::HashSet<crate::ir::AliasId> =
        std::collections::HashSet::new();
    for (_id, cf) in c.core_funcs.iter() {
        if let CoreFunc::Alias(a) = cf {
            aliases_emitted_by_core_func.insert(*a);
        }
    }
    for (aid, alias) in c.aliases.iter() {
        if aliases_emitted_by_core_func.contains(&aid) {
            continue;
        }
        match alias {
            Alias::CoreInstanceExport {
                instance,
                kind,
                name,
            } => {
                if *kind == CoreExternKind::Func {
                    // A Func-kind alias without a CoreFunc backing
                    // it is dead — skip so we don't leave an
                    // unreferenced index-space entry.
                    continue;
                }
                let inst_idx = *core_instance_idx.get(instance).with_context(|| {
                    format!("alias {aid:?} references unknown core instance {instance:?}")
                })?;
                let enc_kind = match kind {
                    CoreExternKind::Func => EncExportKind::Func,
                    CoreExternKind::Table => EncExportKind::Table,
                    CoreExternKind::Memory => EncExportKind::Memory,
                    CoreExternKind::Global => EncExportKind::Global,
                    CoreExternKind::Tag => EncExportKind::Tag,
                };
                let created_idx = b.core_alias_export(None, inst_idx, name.as_str(), enc_kind);
                // Memory aliases populate the core-memory index
                // space (§10). Wire the produced binary index so
                // canonical Memory options resolve.
                if *kind == CoreExternKind::Memory {
                    core_memory_idx.insert(aid, created_idx);
                }
            }
            Alias::InstanceExport {
                kind,
                instance_index,
                name,
            } => {
                let enc_kind = translate_component_extern_kind(*kind);
                let created_idx = b.alias_export(*instance_index, name.as_str(), enc_kind);
                // Wire this alias's produced binary index into the
                // matching typed index-space map so downstream
                // consumers (canonicals, imports, exports) resolve.
                match *kind {
                    ComponentExternKind::Func => {
                        for (cf_id, cf) in c.component_funcs.iter() {
                            if let ComponentFunc::Alias(aid_ref) = cf {
                                if *aid_ref == aid {
                                    component_func_idx.insert(cf_id, created_idx);
                                }
                            }
                        }
                    }
                    ComponentExternKind::Type => {
                        for (ct_id, ty) in c.component_types.iter() {
                            if let ComponentType::AliasSlot(aid_ref) = ty {
                                if *aid_ref == aid {
                                    component_type_idx.insert(ct_id, created_idx);
                                }
                            }
                        }
                    }
                    ComponentExternKind::Value => {
                        for (vid, cv) in c.component_values.iter() {
                            if let crate::ir::ComponentValue::Alias(aid_ref) = cv {
                                if *aid_ref == aid {
                                    value_idx.insert(vid, created_idx);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Alias::Outer { kind, count, index } => {
                use wasm_encoder::{Alias as EncAlias, ComponentOuterAliasKind};
                let enc_kind = match kind {
                    crate::ir::OuterAliasKind::CoreModule => {
                        ComponentOuterAliasKind::CoreModule
                    }
                    crate::ir::OuterAliasKind::CoreType => ComponentOuterAliasKind::CoreType,
                    crate::ir::OuterAliasKind::Type => ComponentOuterAliasKind::Type,
                    crate::ir::OuterAliasKind::Component => ComponentOuterAliasKind::Component,
                };
                let created_idx = b.alias(
                    None,
                    EncAlias::Outer {
                        kind: enc_kind,
                        count: *count,
                        index: *index,
                    },
                );
                // Outer aliases of kind Type populate the type
                // index space; record the mapping for their
                // AliasSlot entry.
                if *kind == crate::ir::OuterAliasKind::Type {
                    for (ct_id, ty) in c.component_types.iter() {
                        if let ComponentType::AliasSlot(aid_ref) = ty {
                            if *aid_ref == aid {
                                component_type_idx.insert(ct_id, created_idx);
                            }
                        }
                    }
                }
            }
        }
    }

    fn translate_component_extern_kind(
        k: crate::ir::ComponentExternKind,
    ) -> wasm_encoder::ComponentExportKind {
        match k {
            crate::ir::ComponentExternKind::Module => ComponentExportKind::Module,
            crate::ir::ComponentExternKind::Func => ComponentExportKind::Func,
            crate::ir::ComponentExternKind::Value => ComponentExportKind::Value,
            crate::ir::ComponentExternKind::Type => ComponentExportKind::Type,
            crate::ir::ComponentExternKind::Instance => ComponentExportKind::Instance,
            crate::ir::ComponentExternKind::Component => ComponentExportKind::Component,
        }
    }

    // Core funcs — order-preserving dispatch (Alias vs Lower).
    for (id, cf) in c.core_funcs.iter() {
        match cf {
            CoreFunc::Alias(alias_id) => {
                let alias = c.aliases.get(*alias_id).with_context(|| {
                    format!("core func {id:?} references missing alias {alias_id:?}")
                })?;
                let (instance, kind, name) = match alias {
                    Alias::CoreInstanceExport {
                        instance,
                        kind,
                        name,
                    } => (instance, kind, name),
                    other => bail!(
                        "core func {id:?} sources alias {alias_id:?} but that alias is \
                         a component-level {other:?} — cross-kind sourcing is invalid"
                    ),
                };
                if *kind != CoreExternKind::Func {
                    bail!(
                        "alias {alias_id:?} feeding core func {id:?} has kind {kind:?}, \
                         expected Func"
                    );
                }
                let inst_idx = *core_instance_idx.get(instance).with_context(|| {
                    format!(
                        "alias {alias_id:?} references unknown core instance {instance:?}"
                    )
                })?;
                let produced =
                    b.core_alias_export(None, inst_idx, name.as_str(), EncExportKind::Func);
                core_func_idx.insert(id, produced);
            }
            CoreFunc::Lower(lower) => {
                let comp_func_idx_val =
                    *component_func_idx.get(&lower.func).with_context(|| {
                        format!(
                            "canonical lower feeding core func {id:?} references unknown \
                             component func {:?}",
                            lower.func
                        )
                    })?;
                let options = translate_canonical_options(
                    &lower.options,
                    &core_func_idx,
                    &core_memory_idx,
                )?;
                let produced = b.lower_func(None, comp_func_idx_val, options);
                core_func_idx.insert(id, produced);
            }
            CoreFunc::ResourceNew(ty) => {
                let ty_idx = *component_type_idx.get(ty).with_context(|| {
                    format!("resource-new {id:?} references unknown component type {ty:?}")
                })?;
                let produced = b.resource_new(ty_idx);
                core_func_idx.insert(id, produced);
            }
            CoreFunc::ResourceDrop(ty) => {
                let ty_idx = *component_type_idx.get(ty).with_context(|| {
                    format!("resource-drop {id:?} references unknown component type {ty:?}")
                })?;
                let produced = b.resource_drop(ty_idx);
                core_func_idx.insert(id, produced);
            }
            CoreFunc::ResourceRep(ty) => {
                let ty_idx = *component_type_idx.get(ty).with_context(|| {
                    format!("resource-rep {id:?} references unknown component type {ty:?}")
                })?;
                let produced = b.resource_rep(ty_idx);
                core_func_idx.insert(id, produced);
            }
            CoreFunc::Canonical(op) => {
                let produced = emit_canonical_op(
                    &mut b,
                    op,
                    &component_type_idx,
                    &core_func_idx,
                    &core_memory_idx,
                )
                .with_context(|| {
                    format!("emitting canonical op behind core func {id:?}")
                })?;
                core_func_idx.insert(id, produced);
            }
        }
    }

    // Component funcs — order-preserving dispatch (Lift vs Import).
    for (id, cf) in c.component_funcs.iter() {
        match cf {
            ComponentFunc::Lift(lift) => {
                let core_func_encoded = *core_func_idx.get(&lift.core_func).with_context(|| {
                    format!(
                        "canonical lift {id:?} references unknown core func {:?}",
                        lift.core_func
                    )
                })?;
                let ty_encoded = *component_type_idx.get(&lift.ty).with_context(|| {
                    format!(
                        "canonical lift {id:?} references unknown component type {:?}",
                        lift.ty
                    )
                })?;
                let options = translate_canonical_options(
                    &lift.options,
                    &core_func_idx,
                    &core_memory_idx,
                )?;
                let produced = b.lift_func(None, core_func_encoded, ty_encoded, options);
                component_func_idx.insert(id, produced);
            }
            ComponentFunc::Import(import_id) => {
                let produced = *import_produced_func_idx.get(import_id).with_context(|| {
                    format!(
                        "component func {id:?} claims to come from import {import_id:?} but \
                         that import was not emitted first — writer ordering is out of sync"
                    )
                })?;
                component_func_idx.insert(id, produced);
            }
            ComponentFunc::Alias(_) => {
                // Alias-produced funcs are emitted from the aliases
                // arena; their binary index is populated in the
                // aliases pass below. Skip here.
            }
        }
    }

    // Preserved custom sections (§41). Strip via passes/CLI flags, not
    // here — the writer's default is to keep everything the reader saw.
    for cs in &c.custom_sections {
        b.custom_section(&wasm_encoder::CustomSection {
            name: std::borrow::Cow::Borrowed(cs.name.as_str()),
            data: std::borrow::Cow::Borrowed(cs.data.as_slice()),
        });
    }

    // Component exports.
    for (id, export) in c.exports.iter() {
        let (kind, idx) = match export.target {
            ComponentExportTarget::Func(cf_id) => {
                let idx = *component_func_idx.get(&cf_id).with_context(|| {
                    format!(
                        "export {:?} references unknown component func {cf_id:?}",
                        export.name
                    )
                })?;
                (ComponentExportKind::Func, idx)
            }
            ComponentExportTarget::Type(ct_id) => {
                let idx = *component_type_idx.get(&ct_id).with_context(|| {
                    format!(
                        "export {:?} references unknown component type {ct_id:?}",
                        export.name
                    )
                })?;
                (ComponentExportKind::Type, idx)
            }
            ComponentExportTarget::Module(m_id) => {
                let idx = *core_module_idx.get(&m_id).with_context(|| {
                    format!(
                        "export {:?} references unknown core module {m_id:?}",
                        export.name
                    )
                })?;
                (ComponentExportKind::Module, idx)
            }
            ComponentExportTarget::Instance(i_id) => {
                let idx = *instance_idx.get(&i_id).with_context(|| {
                    format!(
                        "export {:?} references unknown component instance {i_id:?}",
                        export.name
                    )
                })?;
                (ComponentExportKind::Instance, idx)
            }
            ComponentExportTarget::Component(n_id) => {
                let idx = *nested_component_idx.get(&n_id).with_context(|| {
                    format!(
                        "export {:?} references unknown nested component {n_id:?}",
                        export.name
                    )
                })?;
                (ComponentExportKind::Component, idx)
            }
            ComponentExportTarget::Raw { kind: irk, index } => {
                let enc_kind = match irk {
                    ComponentExternKind::Module => ComponentExportKind::Module,
                    ComponentExternKind::Func => ComponentExportKind::Func,
                    ComponentExternKind::Value => ComponentExportKind::Value,
                    ComponentExternKind::Type => ComponentExportKind::Type,
                    ComponentExternKind::Instance => ComponentExportKind::Instance,
                    ComponentExternKind::Component => ComponentExportKind::Component,
                };
                (enc_kind, index)
            }
        };
        let ascribed = export
            .ascribed_type
            .as_ref()
            .map(|t| translate_type_ref(t, &component_type_idx))
            .transpose()?;
        let produced = b.export(export.name.as_str(), kind, idx, ascribed);
        // Type-kind exports create a new nominal-identity slot
        // in the component-type index space. Wire the produced
        // binary index into component_type_idx for the
        // corresponding ExportSlot placeholder so subsequent
        // types referencing this exported slot resolve.
        if kind == ComponentExportKind::Type {
            for (ct_id, ty) in c.component_types.iter() {
                if let ComponentType::ExportSlot(eid) = ty {
                    if *eid == id {
                        component_type_idx.insert(ct_id, produced);
                    }
                }
            }
        }
    }

    Ok(b.finish())
}

/// Section-order-driven writer. Walks `c.section_order` and dispatches
/// each `SectionItem` to the matching `ComponentBuilder` call. Emits
/// items in the exact order the reader saw them so binary index-space
/// bookkeeping stays coherent for artifacts where types / imports /
/// aliases / instances interleave.
fn encode_ordered(c: &Component) -> Result<Vec<u8>> {
    use crate::ir::SectionItem;
    let mut b = ComponentBuilder::default();

    let mut core_module_idx: HashMap<CoreModuleId, u32> = HashMap::new();
    let mut core_instance_idx: HashMap<CoreInstanceId, u32> = HashMap::new();
    let mut core_func_idx: HashMap<CoreFuncId, u32> = HashMap::new();
    let mut component_type_idx: HashMap<ComponentTypeId, u32> = HashMap::new();
    let mut component_func_idx: HashMap<ComponentFuncId, u32> = HashMap::new();
    let mut nested_component_idx: HashMap<NestedComponentId, u32> = HashMap::new();
    let mut instance_idx: HashMap<InstanceId, u32> = HashMap::new();
    let mut value_idx: HashMap<crate::ir::ValueId, u32> = HashMap::new();
    let mut core_memory_idx: HashMap<crate::ir::AliasId, u32> = HashMap::new();
    let mut core_type_idx: HashMap<CoreTypeId, u32> = HashMap::new();
    let mut import_produced_func_idx: HashMap<ImportId, u32> = HashMap::new();

    for item in &c.section_order {
        // Skip entries whose IR target got compacted away by a pass.
        // Passes don't update section_order today; a follow-on could
        // rewrite it, but skipping stale entries is safe here — the
        // arena `.get(id)` succeeds only for surviving items.
        match *item {
            SectionItem::CoreModule(id) => {
                let Some(module) = c.core_modules.get(id) else { continue };
                let idx = b.core_module_raw(None, &module.bytes);
                core_module_idx.insert(id, idx);
            }
            SectionItem::NestedComponent(id) => {
                let Some(nested) = c.nested_components.get(id) else { continue };
                let idx = b.component_raw(None, &nested.bytes);
                nested_component_idx.insert(id, idx);
            }
            SectionItem::CoreInstance(id) => {
                let Some(inst) = c.core_instances.get(id) else { continue };
                match inst {
                    CoreInstance::Instantiate { module, args } => {
                        let module_idx = *core_module_idx.get(module).with_context(|| {
                            format!(
                                "core instance {id:?} references unknown module {module:?}"
                            )
                        })?;
                        let encoded_args: Vec<(&str, ModuleArg)> = args
                            .iter()
                            .map(|a| {
                                let inst_idx =
                                    *core_instance_idx.get(&a.instance).with_context(|| {
                                        format!(
                                            "core instance {id:?} arg {:?} references \
                                             unknown core instance {:?}",
                                            a.name, a.instance
                                        )
                                    })?;
                                Ok((a.name.as_str(), ModuleArg::Instance(inst_idx)))
                            })
                            .collect::<Result<_>>()?;
                        let idx = b.core_instantiate(None, module_idx, encoded_args);
                        core_instance_idx.insert(id, idx);
                    }
                    CoreInstance::FromExports { items } => {
                        let idx = emit_core_instantiate_exports(&mut b, items);
                        core_instance_idx.insert(id, idx);
                    }
                }
            }
            SectionItem::ComponentType(id) => {
                let Some(ty) = c.component_types.get(id) else { continue };
                match ty {
                    ComponentType::Func(ft) => {
                        let (idx, mut enc) = b.type_function(None);
                        enc.async_(ft.async_);
                        let params: Vec<(&str, EncComponentValType)> = ft
                            .params
                            .iter()
                            .map(|p| {
                                Ok::<_, anyhow::Error>((
                                    p.name.as_str(),
                                    translate_val_type_via_map(&p.ty, &component_type_idx)?,
                                ))
                            })
                            .collect::<Result<_>>()?;
                        let result = ft
                            .result
                            .as_ref()
                            .map(|r| translate_val_type_via_map(r, &component_type_idx))
                            .transpose()?;
                        enc.params(params).result(result);
                        component_type_idx.insert(id, idx);
                    }
                    ComponentType::PassThrough(pt) => {
                        let idx =
                            emit_pass_through_type(&mut b, pt).with_context(|| {
                                format!(
                                    "re-emitting pass-through component type {:?} ({:?})",
                                    id, pt.kind
                                )
                            })?;
                        component_type_idx.insert(id, idx);
                    }
                    ComponentType::AliasSlot(_) => {
                        // Emitted by the corresponding Alias item.
                        // Skip.
                    }
                    ComponentType::ImportSlot(_) => {
                        // Emitted by the corresponding Import item.
                        // Skip.
                    }
                    ComponentType::ExportSlot(_) => {
                        // Emitted by the corresponding Export item.
                        // Skip.
                    }
                    ComponentType::Instance(it) => {
                        let idx = emit_instance_type_structural_or_fallback(
                            &mut b,
                            it,
                            &component_type_idx,
                        )
                        .with_context(|| {
                            format!("emitting structural instance type {:?}", id)
                        })?;
                        component_type_idx.insert(id, idx);
                    }
                    ComponentType::Defined(dt) => {
                        let idx = emit_defined_type(&mut b, dt, &component_type_idx)
                            .with_context(|| {
                                format!("emitting structural defined type {:?}", id)
                            })?;
                        component_type_idx.insert(id, idx);
                    }
                    ComponentType::Resource(r) => {
                        let idx = emit_resource_type(&mut b, r).with_context(|| {
                            format!("emitting structural resource type {:?}", id)
                        })?;
                        component_type_idx.insert(id, idx);
                    }
                    ComponentType::Component(ct) => {
                        let idx = emit_component_type_structural_or_fallback(
                            &mut b,
                            ct,
                            &component_type_idx,
                        )
                        .with_context(|| {
                            format!("emitting structural component type {:?}", id)
                        })?;
                        component_type_idx.insert(id, idx);
                    }
                }
            }
            SectionItem::Import(id) => {
                let Some(import) = c.imports.get(id) else { continue };
                let type_ref = translate_type_ref(&import.type_ref, &component_type_idx)?;
                let produced = b.import(import.name.as_str(), type_ref);
                match &import.type_ref {
                    ComponentTypeRef::Func(_) => {
                        import_produced_func_idx.insert(id, produced);
                        for (cf_id, cf) in c.component_funcs.iter() {
                            if let ComponentFunc::Import(iid) = cf {
                                if *iid == id {
                                    component_func_idx.insert(cf_id, produced);
                                }
                            }
                        }
                    }
                    ComponentTypeRef::Type(_) => {
                        for (ct_id, ty) in c.component_types.iter() {
                            if let ComponentType::ImportSlot(iid) = ty {
                                if *iid == id {
                                    component_type_idx.insert(ct_id, produced);
                                }
                            }
                        }
                    }
                    ComponentTypeRef::Value(_) => {
                        for (vid, cv) in c.component_values.iter() {
                            if let crate::ir::ComponentValue::Import(iid) = cv {
                                if *iid == id {
                                    value_idx.insert(vid, produced);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            SectionItem::Alias(id) => {
                let Some(alias) = c.aliases.get(id) else { continue };
                match alias {
                    Alias::CoreInstanceExport {
                        instance,
                        kind,
                        name,
                    } => {
                        let inst_idx =
                            *core_instance_idx.get(instance).with_context(|| {
                                format!(
                                    "alias {id:?} references unknown core instance {instance:?}"
                                )
                            })?;
                        let enc_kind = match kind {
                            CoreExternKind::Func => EncExportKind::Func,
                            CoreExternKind::Table => EncExportKind::Table,
                            CoreExternKind::Memory => EncExportKind::Memory,
                            CoreExternKind::Global => EncExportKind::Global,
                            CoreExternKind::Tag => EncExportKind::Tag,
                        };
                        let produced =
                            b.core_alias_export(None, inst_idx, name.as_str(), enc_kind);
                        match *kind {
                            CoreExternKind::Func => {
                                // Match a CoreFunc::Alias entry to
                                // this alias if one exists; source
                                // order guarantees the alias is
                                // emitted before its consumer.
                                for (cf_id, cf) in c.core_funcs.iter() {
                                    if let CoreFunc::Alias(aid) = cf {
                                        if *aid == id {
                                            core_func_idx.insert(cf_id, produced);
                                        }
                                    }
                                }
                            }
                            CoreExternKind::Memory => {
                                // §10 core-memory index space.
                                core_memory_idx.insert(id, produced);
                            }
                            _ => {}
                        }
                    }
                    Alias::InstanceExport {
                        kind,
                        instance_index,
                        name,
                    } => {
                        let enc_kind = translate_component_extern_kind_top(*kind);
                        let produced = b.alias_export(*instance_index, name.as_str(), enc_kind);
                        match *kind {
                            ComponentExternKind::Func => {
                                for (cf_id, cf) in c.component_funcs.iter() {
                                    if let ComponentFunc::Alias(aid_ref) = cf {
                                        if *aid_ref == id {
                                            component_func_idx.insert(cf_id, produced);
                                        }
                                    }
                                }
                            }
                            ComponentExternKind::Type => {
                                for (ct_id, ty) in c.component_types.iter() {
                                    if let ComponentType::AliasSlot(aid_ref) = ty {
                                        if *aid_ref == id {
                                            component_type_idx.insert(ct_id, produced);
                                        }
                                    }
                                }
                            }
                            ComponentExternKind::Value => {
                                for (vid, cv) in c.component_values.iter() {
                                    if let crate::ir::ComponentValue::Alias(aid_ref) = cv {
                                        if *aid_ref == id {
                                            value_idx.insert(vid, produced);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Alias::Outer { kind, count, index } => {
                        use wasm_encoder::{Alias as EncAlias, ComponentOuterAliasKind};
                        let enc_kind = match kind {
                            crate::ir::OuterAliasKind::CoreModule => {
                                ComponentOuterAliasKind::CoreModule
                            }
                            crate::ir::OuterAliasKind::CoreType => {
                                ComponentOuterAliasKind::CoreType
                            }
                            crate::ir::OuterAliasKind::Type => ComponentOuterAliasKind::Type,
                            crate::ir::OuterAliasKind::Component => {
                                ComponentOuterAliasKind::Component
                            }
                        };
                        let produced = b.alias(
                            None,
                            EncAlias::Outer {
                                kind: enc_kind,
                                count: *count,
                                index: *index,
                            },
                        );
                        if *kind == crate::ir::OuterAliasKind::Type {
                            for (ct_id, ty) in c.component_types.iter() {
                                if let ComponentType::AliasSlot(aid_ref) = ty {
                                    if *aid_ref == id {
                                        component_type_idx.insert(ct_id, produced);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            SectionItem::CanonicalLift(id) => {
                let Some(cf) = c.component_funcs.get(id) else { continue };
                match cf {
                    ComponentFunc::Lift(lift) => {
                        let core_func_encoded =
                            *core_func_idx.get(&lift.core_func).with_context(|| {
                                format!(
                                    "canonical lift {id:?} references unknown core func {:?}",
                                    lift.core_func
                                )
                            })?;
                        let ty_encoded =
                            *component_type_idx.get(&lift.ty).with_context(|| {
                                format!(
                                    "canonical lift {id:?} references unknown component type {:?}",
                                    lift.ty
                                )
                            })?;
                        let options = translate_canonical_options(
                            &lift.options,
                            &core_func_idx,
                            &core_memory_idx,
                        )?;
                        let produced =
                            b.lift_func(None, core_func_encoded, ty_encoded, options);
                        component_func_idx.insert(id, produced);
                    }
                    ComponentFunc::Import(_) => {
                        bail!(
                            "section-order says CanonicalLift at {id:?} but the IR \
                             entry is a ComponentFunc::Import"
                        );
                    }
                    ComponentFunc::Alias(_) => {
                        bail!(
                            "section-order says CanonicalLift at {id:?} but the IR \
                             entry is a ComponentFunc::Alias"
                        );
                    }
                }
            }
            SectionItem::CanonicalLower(id) => {
                let Some(cf) = c.core_funcs.get(id) else { continue };
                match cf {
                    CoreFunc::Lower(lower) => {
                        let comp_func_idx_val =
                            *component_func_idx.get(&lower.func).with_context(|| {
                                format!(
                                    "canonical lower feeding core func {id:?} references \
                                     unknown component func {:?}",
                                    lower.func
                                )
                            })?;
                        let options = translate_canonical_options(
                            &lower.options,
                            &core_func_idx,
                            &core_memory_idx,
                        )?;
                        let produced = b.lower_func(None, comp_func_idx_val, options);
                        core_func_idx.insert(id, produced);
                    }
                    CoreFunc::ResourceNew(ty) => {
                        let ty_idx = *component_type_idx.get(ty).with_context(|| {
                            format!(
                                "resource-new {id:?} references unknown component type {ty:?}"
                            )
                        })?;
                        let produced = b.resource_new(ty_idx);
                        core_func_idx.insert(id, produced);
                    }
                    CoreFunc::ResourceDrop(ty) => {
                        let ty_idx = *component_type_idx.get(ty).with_context(|| {
                            format!(
                                "resource-drop {id:?} references unknown component type {ty:?}"
                            )
                        })?;
                        let produced = b.resource_drop(ty_idx);
                        core_func_idx.insert(id, produced);
                    }
                    CoreFunc::ResourceRep(ty) => {
                        let ty_idx = *component_type_idx.get(ty).with_context(|| {
                            format!(
                                "resource-rep {id:?} references unknown component type {ty:?}"
                            )
                        })?;
                        let produced = b.resource_rep(ty_idx);
                        core_func_idx.insert(id, produced);
                    }
                    CoreFunc::Canonical(op) => {
                        let produced = emit_canonical_op(
                            &mut b,
                            op,
                            &component_type_idx,
                            &core_func_idx,
                            &core_memory_idx,
                        )
                        .with_context(|| {
                            format!("emitting canonical op behind core func {id:?}")
                        })?;
                        core_func_idx.insert(id, produced);
                    }
                    CoreFunc::Alias(_) => {
                        bail!(
                            "section-order says CanonicalLower at {id:?} but the IR \
                             entry is a CoreFunc::Alias"
                        );
                    }
                }
            }
            SectionItem::ComponentInstance(id) => {
                let Some(inst) = c.instances.get(id) else { continue };
                let produced = emit_component_instance(
                    &mut b,
                    id,
                    inst,
                    &core_module_idx,
                    &component_type_idx,
                    &component_func_idx,
                    &nested_component_idx,
                    &instance_idx,
                    &value_idx,
                )?;
                if let Some(idx) = produced {
                    instance_idx.insert(id, idx);
                }
            }
            SectionItem::Export(id) => {
                let Some(export) = c.exports.get(id) else { continue };
                let (kind, idx) = match export.target {
                    ComponentExportTarget::Func(cf_id) => {
                        let idx = *component_func_idx.get(&cf_id).with_context(|| {
                            format!(
                                "export {:?} references unknown component func {cf_id:?}",
                                export.name
                            )
                        })?;
                        (ComponentExportKind::Func, idx)
                    }
                    ComponentExportTarget::Type(ct_id) => {
                        let idx = *component_type_idx.get(&ct_id).with_context(|| {
                            format!(
                                "export {:?} references unknown component type {ct_id:?}",
                                export.name
                            )
                        })?;
                        (ComponentExportKind::Type, idx)
                    }
                    ComponentExportTarget::Module(m_id) => {
                        let idx = *core_module_idx.get(&m_id).with_context(|| {
                            format!(
                                "export {:?} references unknown core module {m_id:?}",
                                export.name
                            )
                        })?;
                        (ComponentExportKind::Module, idx)
                    }
                    ComponentExportTarget::Instance(i_id) => {
                        let idx = *instance_idx.get(&i_id).with_context(|| {
                            format!(
                                "export {:?} references unknown component instance {i_id:?}",
                                export.name
                            )
                        })?;
                        (ComponentExportKind::Instance, idx)
                    }
                    ComponentExportTarget::Component(n_id) => {
                        let idx = *nested_component_idx.get(&n_id).with_context(|| {
                            format!(
                                "export {:?} references unknown nested component {n_id:?}",
                                export.name
                            )
                        })?;
                        (ComponentExportKind::Component, idx)
                    }
                    ComponentExportTarget::Raw { kind: irk, index } => {
                        (translate_component_extern_kind_top(irk), index)
                    }
                };
                let ascribed = export
                    .ascribed_type
                    .as_ref()
                    .map(|t| translate_type_ref(t, &component_type_idx))
                    .transpose()?;
                let produced = b.export(export.name.as_str(), kind, idx, ascribed);
                if kind == ComponentExportKind::Type {
                    for (ct_id, ty) in c.component_types.iter() {
                        if let ComponentType::ExportSlot(eid) = ty {
                            if *eid == id {
                                component_type_idx.insert(ct_id, produced);
                            }
                        }
                    }
                }
            }
            SectionItem::CustomSection(idx) => {
                let Some(cs) = c.custom_sections.get(idx as usize) else { continue };
                b.custom_section(&wasm_encoder::CustomSection {
                    name: std::borrow::Cow::Borrowed(cs.name.as_str()),
                    data: std::borrow::Cow::Borrowed(cs.data.as_slice()),
                });
            }
            SectionItem::CoreType(id) => {
                let Some(ty) = c.core_types.get(id) else { continue };
                let idx = emit_core_type(&mut b, ty)?;
                core_type_idx.insert(id, idx);
            }
            SectionItem::ComponentStart(id) => {
                let Some(s) = c.component_starts.get(id) else { continue };
                let func_bin = *component_func_idx.get(&s.func).with_context(|| {
                    format!(
                        "component-start references unknown component func {:?}",
                        s.func
                    )
                })?;
                let args: Vec<u32> = s
                    .arguments
                    .iter()
                    .map(|vid| {
                        value_idx.get(vid).copied().with_context(|| {
                            format!(
                                "component-start argument references unknown value {vid:?}"
                            )
                        })
                    })
                    .collect::<Result<_>>()?;
                // b.start() returns the binary-index of the first
                // produced value; subsequent produced values occupy
                // contiguous indices from `base` to `base + results
                // - 1`. Register each produced value_idx slot for
                // downstream consumers.
                let base = b.start(func_bin, args, s.results);
                for (vid, cv) in c.component_values.iter() {
                    if let crate::ir::ComponentValue::Start {
                        start: sid,
                        result_index,
                    } = cv
                    {
                        if *sid == id {
                            value_idx.insert(vid, base + result_index);
                        }
                    }
                }
            }
        }
    }

    Ok(b.finish())
}

fn translate_component_extern_kind_top(
    k: crate::ir::ComponentExternKind,
) -> ComponentExportKind {
    match k {
        crate::ir::ComponentExternKind::Module => ComponentExportKind::Module,
        crate::ir::ComponentExternKind::Func => ComponentExportKind::Func,
        crate::ir::ComponentExternKind::Value => ComponentExportKind::Value,
        crate::ir::ComponentExternKind::Type => ComponentExportKind::Type,
        crate::ir::ComponentExternKind::Instance => ComponentExportKind::Instance,
        crate::ir::ComponentExternKind::Component => ComponentExportKind::Component,
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn translate_val_type(t: &ComponentValType) -> EncComponentValType {
    match t {
        ComponentValType::Primitive(p) => EncComponentValType::Primitive(translate_primitive(*p)),
        ComponentValType::Ref(id) => EncComponentValType::Type(id.index()),
        ComponentValType::LocalRef(_) => unreachable!(
            "LocalRef only appears inside InnerComponentType::{{Func,Defined}} \
             payloads; outer arena entries must resolve refs to ComponentTypeId \
             — this call site is walking an outer entry",
        ),
    }
}

fn translate_primitive(p: PrimitiveValType) -> EncPrimitiveValType {
    match p {
        PrimitiveValType::Bool => EncPrimitiveValType::Bool,
        PrimitiveValType::S8 => EncPrimitiveValType::S8,
        PrimitiveValType::U8 => EncPrimitiveValType::U8,
        PrimitiveValType::S16 => EncPrimitiveValType::S16,
        PrimitiveValType::U16 => EncPrimitiveValType::U16,
        PrimitiveValType::S32 => EncPrimitiveValType::S32,
        PrimitiveValType::U32 => EncPrimitiveValType::U32,
        PrimitiveValType::S64 => EncPrimitiveValType::S64,
        PrimitiveValType::U64 => EncPrimitiveValType::U64,
        PrimitiveValType::F32 => EncPrimitiveValType::F32,
        PrimitiveValType::F64 => EncPrimitiveValType::F64,
        PrimitiveValType::Char => EncPrimitiveValType::Char,
        PrimitiveValType::String => EncPrimitiveValType::String,
        PrimitiveValType::ErrorContext => EncPrimitiveValType::ErrorContext,
    }
}

fn translate_type_ref(
    r: &ComponentTypeRef,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<EncComponentTypeRef> {
    Ok(match r {
        ComponentTypeRef::Module(_) => {
            bail!("core-module type refs are not yet supported by the writer")
        }
        ComponentTypeRef::Func(ty) => EncComponentTypeRef::Func(
            *component_type_idx
                .get(ty)
                .with_context(|| format!("type ref points at unknown component type {ty:?}"))?,
        ),
        ComponentTypeRef::Value(v) => EncComponentTypeRef::Value(translate_val_type(v)),
        ComponentTypeRef::Type(TypeBounds::Eq(ty)) => {
            let idx = *component_type_idx.get(ty).with_context(|| {
                format!("type-bound Eq ref points at unknown component type {ty:?}")
            })?;
            EncComponentTypeRef::Type(EncTypeBounds::Eq(idx))
        }
        ComponentTypeRef::Type(TypeBounds::SubResource) => {
            EncComponentTypeRef::Type(EncTypeBounds::SubResource)
        }
        ComponentTypeRef::Instance(ty) => EncComponentTypeRef::Instance(
            *component_type_idx.get(ty).with_context(|| {
                format!("instance type ref points at unknown component type {ty:?}")
            })?,
        ),
        ComponentTypeRef::Component(ty) => EncComponentTypeRef::Component(
            *component_type_idx.get(ty).with_context(|| {
                format!("component type ref points at unknown component type {ty:?}")
            })?,
        ),
    })
}

/// Reconstruct a pass-through component-type entry back into the output
/// component via `ComponentBuilder`.
///
/// The reader captured the raw entry bytes (starting with the variant
/// tag byte) from the source binary. We build a synthetic single-entry
/// component-type section body (`count=1` LEB + `entry_bytes`), feed
/// that back through `wasmparser` to recover a `WpComponentType`, then
/// use `wasm-encoder`'s `RoundtripReencoder` to re-emit into the
/// builder's type space. Returns the type index the builder assigned.
fn emit_pass_through_type(
    b: &mut wasm_encoder::ComponentBuilder,
    pt: &PassThroughType,
) -> Result<u32> {
    use wasm_encoder::reencode::{Reencode, RoundtripReencoder, component_utils};
    use wasmparser::{BinaryReader, ComponentTypeSectionReader};

    // Prepend a `count=1` LEB byte so wasmparser's section reader
    // accepts the payload. Single-byte 0x01 is the LEB128 encoding
    // of 1.
    let mut synth = Vec::with_capacity(pt.encoded.len() + 1);
    synth.push(0x01);
    synth.extend_from_slice(&pt.encoded);

    let reader = ComponentTypeSectionReader::new(BinaryReader::new(&synth, 0))
        .map_err(|e| anyhow::anyhow!("re-reading pass-through type entry: {e}"))?;
    let mut iter = reader.into_iter();
    let wp_ty = iter
        .next()
        .context("pass-through type entry produced no items on re-read")?
        .map_err(|e| anyhow::anyhow!("re-reading pass-through type entry: {e}"))?;
    if iter.next().is_some() {
        bail!("pass-through type entry produced more than one item on re-read");
    }

    let mut reencoder = RoundtripReencoder;
    match pt.kind {
        PassThroughKind::Defined => {
            let (idx, encoder) = b.type_defined(None);
            let wp_defined = match wp_ty {
                wasmparser::ComponentType::Defined(d) => d,
                other => bail!(
                    "pass-through kind Defined but wasmparser reparsed {:?}",
                    other_kind_label(&other)
                ),
            };
            component_utils::parse_component_defined_type(&mut reencoder, encoder, wp_defined)
                .map_err(|e| anyhow::anyhow!("reencode defined type: {e:?}"))?;
            Ok(idx)
        }
        PassThroughKind::Instance => {
            let wp_decls = match wp_ty {
                wasmparser::ComponentType::Instance(d) => d,
                other => bail!(
                    "pass-through kind Instance but wasmparser reparsed {:?}",
                    other_kind_label(&other)
                ),
            };
            let it = component_utils::component_instance_type(&mut reencoder, wp_decls)
                .map_err(|e| anyhow::anyhow!("reencode instance type: {e:?}"))?;
            Ok(b.type_instance(None, &it))
        }
        PassThroughKind::Component => {
            let wp_decls = match wp_ty {
                wasmparser::ComponentType::Component(d) => d,
                other => bail!(
                    "pass-through kind Component but wasmparser reparsed {:?}",
                    other_kind_label(&other)
                ),
            };
            let ct = component_utils::component_type(&mut reencoder, wp_decls)
                .map_err(|e| anyhow::anyhow!("reencode component type: {e:?}"))?;
            Ok(b.type_component(None, &ct))
        }
        PassThroughKind::Resource => {
            let (rep, dtor) = match wp_ty {
                wasmparser::ComponentType::Resource { rep, dtor } => (rep, dtor),
                other => bail!(
                    "pass-through kind Resource but wasmparser reparsed {:?}",
                    other_kind_label(&other)
                ),
            };
            let rep_enc = reencoder
                .val_type(rep)
                .map_err(|e| anyhow::anyhow!("reencode resource rep type: {e:?}"))?;
            let dtor_enc = dtor
                .map(|i| reencoder.function_index(i))
                .transpose()
                .map_err(|e| anyhow::anyhow!("reencode resource dtor index: {e:?}"))?;
            Ok(b.type_resource(None, rep_enc, dtor_enc))
        }
    }
}

/// Emit one `ComponentInstance` entry. `PassThrough` returns `None`
/// (the pass-through emitter re-parses via wasmparser and drives the
/// builder itself; no local index-space bookkeeping needed).
/// `Instantiate` / `FromExports` return `Some(binary_idx)` so the
/// caller records the produced component-instance index.
fn emit_component_instance(
    b: &mut wasm_encoder::ComponentBuilder,
    id: InstanceId,
    inst: &IrComponentInstance,
    core_module_idx: &HashMap<CoreModuleId, u32>,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
    component_func_idx: &HashMap<ComponentFuncId, u32>,
    nested_component_idx: &HashMap<NestedComponentId, u32>,
    instance_idx: &HashMap<InstanceId, u32>,
    value_idx: &HashMap<crate::ir::ValueId, u32>,
) -> Result<Option<u32>> {
    match inst {
        IrComponentInstance::PassThrough(encoded) => {
            emit_pass_through_instance(b, encoded)?;
            Ok(None)
        }
        IrComponentInstance::Instantiate { component, args } => {
            let comp_bin = *nested_component_idx.get(component).with_context(|| {
                format!(
                    "component instance {id:?} references unknown nested component \
                     {component:?}"
                )
            })?;
            let mapped: Vec<(String, ComponentExportKind, u32)> = args
                .iter()
                .map(|item| resolve_instance_item(
                    id,
                    item,
                    core_module_idx,
                    component_type_idx,
                    component_func_idx,
                    nested_component_idx,
                    instance_idx,
                    value_idx,
                ))
                .collect::<Result<_>>()?;
            let iter = mapped
                .iter()
                .map(|(name, kind, i)| (name.as_str(), *kind, *i));
            Ok(Some(b.instantiate(None, comp_bin, iter)))
        }
        IrComponentInstance::FromExports(items) => {
            let mapped: Vec<(String, ComponentExportKind, u32)> = items
                .iter()
                .map(|item| resolve_instance_item(
                    id,
                    item,
                    core_module_idx,
                    component_type_idx,
                    component_func_idx,
                    nested_component_idx,
                    instance_idx,
                    value_idx,
                ))
                .collect::<Result<_>>()?;
            let iter = mapped
                .iter()
                .map(|(name, kind, i)| (name.as_str(), *kind, *i));
            Ok(Some(b.instantiate_exports(None, iter)))
        }
    }
}

fn resolve_instance_item(
    inst_id: InstanceId,
    item: &ComponentInstanceItem,
    core_module_idx: &HashMap<CoreModuleId, u32>,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
    component_func_idx: &HashMap<ComponentFuncId, u32>,
    nested_component_idx: &HashMap<NestedComponentId, u32>,
    instance_idx: &HashMap<InstanceId, u32>,
    value_idx: &HashMap<crate::ir::ValueId, u32>,
) -> Result<(String, ComponentExportKind, u32)> {
    let (kind, idx) = match item.target {
        ComponentInstanceItemRef::Func(fid) => (
            ComponentExportKind::Func,
            *component_func_idx.get(&fid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     component func {fid:?}",
                    item.name
                )
            })?,
        ),
        ComponentInstanceItemRef::Module(mid) => (
            ComponentExportKind::Module,
            *core_module_idx.get(&mid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     core module {mid:?}",
                    item.name
                )
            })?,
        ),
        ComponentInstanceItemRef::Type(tid) => (
            ComponentExportKind::Type,
            *component_type_idx.get(&tid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     component type {tid:?}",
                    item.name
                )
            })?,
        ),
        ComponentInstanceItemRef::Component(nid) => (
            ComponentExportKind::Component,
            *nested_component_idx.get(&nid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     nested component {nid:?}",
                    item.name
                )
            })?,
        ),
        ComponentInstanceItemRef::Instance(iid) => (
            ComponentExportKind::Instance,
            *instance_idx.get(&iid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     component instance {iid:?}",
                    item.name
                )
            })?,
        ),
        ComponentInstanceItemRef::Value(vid) => (
            ComponentExportKind::Value,
            *value_idx.get(&vid).with_context(|| {
                format!(
                    "component instance {inst_id:?} item {:?} references unknown \
                     component value {vid:?}",
                    item.name
                )
            })?,
        ),
    };
    Ok((item.name.clone(), kind, idx))
}

/// Emit one IR `CoreType` entry into the output component. Shared
/// by the fixed-order and section-ordered writer paths.
///
/// `Func` and `Rec` emit structurally through
/// `ComponentCoreTypeEncoder::core()`; `Module` and `PassThrough`
/// re-encode through the raw-byte reencoder helper (both classify
/// as byte-level round-trip today).
fn emit_core_type(
    b: &mut wasm_encoder::ComponentBuilder,
    ty: &CoreType,
) -> Result<u32> {
    match ty {
        CoreType::Func { params, results } => {
            let enc_params: Vec<wasm_encoder::ValType> =
                params.iter().map(|v| translate_core_val_type_writer(*v)).collect();
            let enc_results: Vec<wasm_encoder::ValType> =
                results.iter().map(|v| translate_core_val_type_writer(*v)).collect();
            let (idx, encoder) = b.core_type(None);
            encoder
                .core()
                .func_type(&wasm_encoder::FuncType::new(enc_params, enc_results));
            Ok(idx)
        }
        CoreType::Rec { types } => {
            let sub_types: Vec<wasm_encoder::SubType> =
                types.iter().map(build_encoder_sub_type).collect();
            let (idx, encoder) = b.core_type(None);
            encoder.core().rec(sub_types);
            Ok(idx)
        }
        CoreType::Module { encoded } | CoreType::PassThrough { encoded } => {
            emit_pass_through_core_type(b, encoded)
        }
    }
}

/// Translate an IR `CoreSubType` into a `wasm_encoder::SubType`
/// suitable for `CoreTypeEncoder::rec`.
fn build_encoder_sub_type(sub: &crate::ir::CoreSubType) -> wasm_encoder::SubType {
    use wasm_encoder::{
        CompositeInnerType as EncCompositeInnerType, CompositeType as EncCompositeType,
        FuncType as EncFuncType, SubType as EncSubType,
    };
    let inner = match &sub.composite {
        crate::ir::CoreCompositeType::Func(sig) => {
            let params: Vec<wasm_encoder::ValType> =
                sig.params.iter().map(|v| translate_core_val_type_writer(*v)).collect();
            let results: Vec<wasm_encoder::ValType> =
                sig.results.iter().map(|v| translate_core_val_type_writer(*v)).collect();
            EncCompositeInnerType::Func(EncFuncType::new(params, results))
        }
        crate::ir::CoreCompositeType::Struct(st) => {
            let fields: Box<[wasm_encoder::FieldType]> = st
                .fields
                .iter()
                .map(build_encoder_field_type)
                .collect();
            EncCompositeInnerType::Struct(wasm_encoder::StructType { fields })
        }
        crate::ir::CoreCompositeType::Array(field) => {
            EncCompositeInnerType::Array(wasm_encoder::ArrayType(build_encoder_field_type(field)))
        }
        crate::ir::CoreCompositeType::Cont(idx) => {
            EncCompositeInnerType::Cont(wasm_encoder::ContType(core_type_index_to_u32(*idx)))
        }
    };
    EncSubType {
        is_final: sub.is_final,
        supertype_idx: sub.supertype_idx.map(core_type_index_to_u32),
        composite_type: EncCompositeType {
            inner,
            shared: sub.shared,
            descriptor: None,
            describes: None,
        },
    }
}

/// The binary encoding for module-scope and rec-group-relative
/// core-type indices is the same u32 slot; the distinction is
/// context-determined by the surrounding rec group. Extract the
/// raw index for `wasm_encoder` consumption.
fn core_type_index_to_u32(idx: crate::ir::CoreTypeIndex) -> u32 {
    match idx {
        crate::ir::CoreTypeIndex::Module(m) => m,
        crate::ir::CoreTypeIndex::RecGroup(r) => r,
    }
}

fn build_encoder_field_type(
    ft: &crate::ir::CoreFieldType,
) -> wasm_encoder::FieldType {
    let element_type = match ft.element_type {
        crate::ir::CoreStorageType::I8 => wasm_encoder::StorageType::I8,
        crate::ir::CoreStorageType::I16 => wasm_encoder::StorageType::I16,
        crate::ir::CoreStorageType::Val(v) => {
            wasm_encoder::StorageType::Val(translate_core_val_type_writer(v))
        }
    };
    wasm_encoder::FieldType {
        element_type,
        mutable: ft.mutable,
    }
}

/// Reconstruct a pass-through component-scope core-type entry back
/// into the output component. Prepends a `count=1` LEB, feeds
/// through wasmparser as a single-entry section, and re-emits via
/// wasm-encoder's `RoundtripReencoder::parse_component_core_type`.
/// Used for shapes the structural `CoreType::Func` variant doesn't
/// cover (rec groups with GC types, sub/supertype chains, core
/// module types).
fn emit_pass_through_core_type(
    b: &mut wasm_encoder::ComponentBuilder,
    encoded: &[u8],
) -> Result<u32> {
    use wasm_encoder::reencode::{RoundtripReencoder, ReencodeComponent};
    use wasmparser::{BinaryReader, CoreTypeSectionReader};

    let mut synth = Vec::with_capacity(encoded.len() + 1);
    synth.push(0x01);
    synth.extend_from_slice(encoded);
    let reader = CoreTypeSectionReader::new(BinaryReader::new(&synth, 0))
        .map_err(|e| anyhow::anyhow!("re-reading pass-through core-type entry: {e}"))?;
    let mut iter = reader.into_iter();
    let wp_ty = iter
        .next()
        .context("pass-through core-type entry produced no items on re-read")?
        .map_err(|e| anyhow::anyhow!("re-reading core-type entry: {e}"))?;
    if iter.next().is_some() {
        bail!("pass-through core-type entry produced more than one item on re-read");
    }

    let (idx, encoder) = b.core_type(None);
    let mut reencoder = RoundtripReencoder;
    <RoundtripReencoder as ReencodeComponent>::parse_component_core_type(
        &mut reencoder,
        encoder,
        wp_ty,
    )
    .map_err(|e| anyhow::anyhow!("reencode core-type entry: {e:?}"))?;
    Ok(idx)
}

/// Reconstruct a pass-through component-instance entry back into the
/// output component. Same shape as `emit_pass_through_type`:
/// prepend a `count=1` LEB, feed through wasmparser as a single-
/// entry section, dispatch on Instantiate vs FromExports, and
/// re-emit via ComponentBuilder.
fn emit_pass_through_instance(
    b: &mut wasm_encoder::ComponentBuilder,
    encoded: &[u8],
) -> Result<u32> {
    use wasmparser::{BinaryReader, ComponentInstanceSectionReader};
    let mut synth = Vec::with_capacity(encoded.len() + 1);
    synth.push(0x01);
    synth.extend_from_slice(encoded);
    let reader = ComponentInstanceSectionReader::new(BinaryReader::new(&synth, 0))
        .map_err(|e| anyhow::anyhow!("re-reading pass-through component instance: {e}"))?;
    let mut iter = reader.into_iter();
    let wp_inst = iter
        .next()
        .context("pass-through component instance entry produced no items on re-read")?
        .map_err(|e| anyhow::anyhow!("re-reading component instance: {e}"))?;
    if iter.next().is_some() {
        bail!("pass-through component instance entry produced more than one item on re-read");
    }
    match wp_inst {
        wasmparser::ComponentInstance::Instantiate {
            component_index,
            args,
        } => {
            let mapped_args: Vec<(String, ComponentExportKind, u32)> = args
                .iter()
                .map(|a| {
                    let kind = match a.kind {
                        wasmparser::ComponentExternalKind::Module => ComponentExportKind::Module,
                        wasmparser::ComponentExternalKind::Func => ComponentExportKind::Func,
                        wasmparser::ComponentExternalKind::Value => ComponentExportKind::Value,
                        wasmparser::ComponentExternalKind::Type => ComponentExportKind::Type,
                        wasmparser::ComponentExternalKind::Instance => {
                            ComponentExportKind::Instance
                        }
                        wasmparser::ComponentExternalKind::Component => {
                            ComponentExportKind::Component
                        }
                    };
                    (a.name.to_string(), kind, a.index)
                })
                .collect();
            let args_iter = mapped_args
                .iter()
                .map(|(name, kind, idx)| (name.as_str(), *kind, *idx));
            Ok(b.instantiate(None, component_index, args_iter))
        }
        wasmparser::ComponentInstance::FromExports(exports) => {
            let mapped: Vec<(wasm_encoder::ComponentExternName<'_>, ComponentExportKind, u32)> =
                exports
                    .iter()
                    .map(|e| {
                        let kind = match e.kind {
                            wasmparser::ComponentExternalKind::Module => {
                                ComponentExportKind::Module
                            }
                            wasmparser::ComponentExternalKind::Func => ComponentExportKind::Func,
                            wasmparser::ComponentExternalKind::Value => {
                                ComponentExportKind::Value
                            }
                            wasmparser::ComponentExternalKind::Type => ComponentExportKind::Type,
                            wasmparser::ComponentExternalKind::Instance => {
                                ComponentExportKind::Instance
                            }
                            wasmparser::ComponentExternalKind::Component => {
                                ComponentExportKind::Component
                            }
                        };
                        (translate_extern_name(&e.name), kind, e.index)
                    })
                    .collect();
            Ok(b.instantiate_exports(None, mapped))
        }
    }
}

/// Translate a `wasmparser::ComponentExternName` (name + optional
/// `implements` / `version_suffix` / `external_id` metadata) to the
/// matching `wasm_encoder::ComponentExternName`. Component-instance
/// FromExports items in practice ship a plain name, but preserve the
/// richer form for artifacts that do carry it.
fn translate_extern_name<'a>(
    name: &wasmparser::ComponentExternName<'a>,
) -> wasm_encoder::ComponentExternName<'a> {
    wasm_encoder::ComponentExternName {
        name: std::borrow::Cow::Borrowed(name.name),
        implements: name.implements.map(std::borrow::Cow::Borrowed),
        version_suffix: name.version_suffix.map(std::borrow::Cow::Borrowed),
        external_id: name.external_id.map(std::borrow::Cow::Borrowed),
    }
}

/// Emit a `CoreInstance::FromExports` entry via
/// `ComponentBuilder::core_instantiate_exports`. Items reference
/// the appropriate core index spaces by binary index at the point
/// of emission — preserved by the writer when `section_order`
/// drives emission (the default regime for reader-parsed inputs).
fn emit_core_instantiate_exports(
    b: &mut wasm_encoder::ComponentBuilder,
    items: &[CoreExportItem],
) -> u32 {
    let mapped: Vec<(&str, EncExportKind, u32)> = items
        .iter()
        .map(|it| {
            let kind = match it.kind {
                CoreExternKind::Func => EncExportKind::Func,
                CoreExternKind::Table => EncExportKind::Table,
                CoreExternKind::Memory => EncExportKind::Memory,
                CoreExternKind::Global => EncExportKind::Global,
                CoreExternKind::Tag => EncExportKind::Tag,
            };
            (it.name.as_str(), kind, it.index)
        })
        .collect();
    b.core_instantiate_exports(None, mapped)
}

/// Emit an `InstanceType` decl-by-decl from the structural
/// `decls` field, using the raw byte ranges the reader captured on
/// each `CoreType` / `Type` sub-decl. Structural error propagates
/// as an explicit failure (the whole-body raw fallback was removed
/// after the 2026-09-12 corpus sweep confirmed it was unreachable).
///
/// See `docs/deferred.md` — this path unblocks passes that mutate
/// individual decls (arena compaction on Instance/Component types,
/// cross-nested promotion).
fn emit_instance_type_structural_or_fallback(
    b: &mut wasm_encoder::ComponentBuilder,
    it: &crate::ir::InstanceType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<u32> {
    // Structural per-decl emission is the only path. The
    // whole-body raw-fallback was removed after the corpus
    // sweep confirmed it was unreachable across every fixture
    // and downstream artifact (2026-09-12). Any structural
    // error propagates as an explicit failure rather than a
    // silent byte-copy round-trip that could hide logic
    // regressions.
    let idx = try_emit_instance_type_from_decls(b, it, outer_type_idx)?;
    bump_instance_structural();
    Ok(idx)
}

fn try_emit_instance_type_from_decls(
    b: &mut wasm_encoder::ComponentBuilder,
    it: &crate::ir::InstanceType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<u32> {
    let enc = build_encoded_instance_type(it, outer_type_idx)?;
    Ok(b.type_instance(None, &enc))
}

/// Build a `wasm_encoder::InstanceType` from an IR
/// `InstanceType` by walking its `decls` and driving each
/// sub-decl through structural encoders. Shared by the
/// top-level emitter and the nested-inner-Instance emitter —
/// the latter passes the result to
/// `ComponentTypeEncoder::instance(&enc)` so nested Instance
/// bodies survive compaction just like top-level ones.
fn build_encoded_instance_type(
    it: &crate::ir::InstanceType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<wasm_encoder::InstanceType> {
    use crate::ir::InstanceDecl;
    use wasm_encoder::{Alias as EncAlias, InstanceType as EncInstanceType};
    let mut enc = EncInstanceType::new();
    // Build the outer-binary-index → outer-IR-ID reverse map so
    // we can translate `alias outer 1 <bin_idx>` decls to the
    // outer IR IDs that inner Func/Defined refs use.
    let outer_binary_to_ir: HashMap<u32, ComponentTypeId> = outer_type_idx
        .iter()
        .map(|(&id, &bin)| (bin, id))
        .collect();
    // Track local component-type-space position as we walk decls
    // and record IR-ID → local-slot for each outer-alias
    // populating the local type space. Later Func/Defined
    // sub-decls translate their inner refs through this map.
    let mut outer_ir_to_local: HashMap<ComponentTypeId, u32> = HashMap::new();
    let mut local_type_counter: u32 = 0;
    for decl in &it.decls {
        match decl {
            InstanceDecl::CoreType { raw, .. } => {
                if raw.is_empty() {
                    bail!("CoreType decl missing raw bytes");
                }
                let wp_core = parse_single_inner_core_type(raw)?;
                let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
                use wasm_encoder::reencode::ReencodeComponent as _;
                reencoder
                    .parse_component_core_type(enc.core_type(), wp_core)
                    .map_err(|e| anyhow::anyhow!("reencode instance-type inner core-type: {e:?}"))?;
                // CoreType occupies the local core-type space,
                // not component-type space — no local counter
                // bump.
            }
            InstanceDecl::Type { raw, inner, .. } => {
                // Resource: structural emit — no typed refs.
                if let Some(boxed) = inner.as_deref() {
                    if let crate::ir::InnerComponentType::Resource(r) = boxed {
                        let rep = translate_core_val_type_writer(r.rep);
                        enc.ty().resource(rep, r.dtor);
                        bump_inner_resource_structural();
                        local_type_counter += 1;
                        continue;
                    }
                    // Func / Defined / Instance / Component:
                    // attempt structural emit. Instance/Component
                    // recurse via build_encoded_* so their nested
                    // OuterAlias decls survive compaction.
                    let mut structural_kind: Option<&'static str> = None;
                    match boxed {
                        crate::ir::InnerComponentType::Func(ft) => {
                            structural_kind = Some("func");
                            if let Some(()) = try_emit_inner_func_structural(
                                enc.ty(),
                                ft,
                                &outer_ir_to_local,
                            ) {
                                bump_inner_func_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Defined(dt) => {
                            structural_kind = Some("defined");
                            if let Some(()) = try_emit_inner_defined_structural(
                                enc.ty(),
                                dt,
                                &outer_ir_to_local,
                            ) {
                                bump_inner_defined_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Instance(nested_it) => {
                            structural_kind = Some("instance");
                            if let Some(()) = try_emit_inner_instance_structural(
                                enc.ty(),
                                nested_it,
                                outer_type_idx,
                            ) {
                                bump_inner_instance_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Component(nested_ct) => {
                            structural_kind = Some("component");
                            if let Some(()) = try_emit_inner_component_structural(
                                enc.ty(),
                                nested_ct,
                                outer_type_idx,
                            ) {
                                bump_inner_component_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        _ => {}
                    }
                    // Structural attempt didn't succeed — count the
                    // fallback per kind before we drop through to the
                    // reencoder path.
                    match structural_kind {
                        Some("func") => bump_inner_func_raw_fallback(),
                        Some("defined") => bump_inner_defined_raw_fallback(),
                        Some("instance") => bump_inner_instance_raw_fallback(),
                        Some("component") => bump_inner_component_raw_fallback(),
                        _ => {}
                    }
                }
                if raw.is_empty() {
                    bail!("Type decl missing raw bytes");
                }
                let wp_ty = parse_single_inner_component_type(raw)?;
                let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
                use wasm_encoder::reencode::ReencodeComponent as _;
                reencoder
                    .parse_component_type(enc.ty(), wp_ty)
                    .map_err(|e| anyhow::anyhow!("reencode instance-type inner component-type: {e:?}"))?;
                local_type_counter += 1;
            }
            InstanceDecl::OuterAlias {
                kind,
                count,
                index,
                resolved_type_id,
            } => {
                let enc_kind = translate_outer_alias_kind(*kind);
                // Prefer the resolved IR ID over the raw binary
                // index — under compaction / dedup the raw
                // `index` becomes stale, while the IR ID is
                // remapped by the compacting pass and re-looked-
                // up here via `outer_type_idx`.
                let effective_index = resolved_type_id
                    .as_ref()
                    .and_then(|id| outer_type_idx.get(id).copied())
                    .unwrap_or(*index);
                enc.alias(EncAlias::Outer {
                    kind: enc_kind,
                    count: *count,
                    index: effective_index,
                });
                // Only Type-kind outer aliases contribute to the
                // local component-type space; other kinds
                // populate their own spaces.
                if matches!(kind, crate::ir::OuterAliasKind::Type) {
                    // Record IR-ID → local-slot so future Func /
                    // Defined refs emit structurally against this
                    // slot. For count == 1 we can also fall back
                    // to binary-index lookup; for count > 1
                    // (nested bodies reaching enclosing scopes)
                    // only the reader-resolved IR ID works —
                    // outer_binary_to_ir is scoped to the
                    // outermost arena.
                    let outer_id_for_local = resolved_type_id.or_else(|| {
                        if *count == 1 {
                            outer_binary_to_ir.get(&effective_index).copied()
                        } else {
                            None
                        }
                    });
                    if let Some(outer_id) = outer_id_for_local {
                        outer_ir_to_local.insert(outer_id, local_type_counter);
                    }
                    local_type_counter += 1;
                }
            }
            InstanceDecl::InstanceExportAlias {
                kind,
                instance_index,
                name,
            } => {
                let ck = translate_component_extern_kind_writer(*kind);
                enc.alias(EncAlias::InstanceExport {
                    kind: ck,
                    instance: *instance_index,
                    name: name.as_str(),
                });
                if matches!(kind, crate::ir::ComponentExternKind::Type) {
                    local_type_counter += 1;
                }
            }
            InstanceDecl::Export {
                name,
                kind,
                local_target,
                type_bounds_sub_resource,
            } => {
                let ty_ref = extern_kind_to_type_ref(
                    *kind,
                    *local_target,
                    *type_bounds_sub_resource,
                );
                enc.export(name.as_str(), ty_ref);
                if matches!(kind, crate::ir::ComponentExternKind::Type) {
                    local_type_counter += 1;
                }
            }
        }
    }
    Ok(enc)
}

/// Structural emit of a nested `InnerComponentType::Instance`.
/// Builds the nested `wasm_encoder::InstanceType` via
/// `build_encoded_instance_type` and drives it into the
/// enclosing decl's type encoder via `.instance(&enc)`.
/// Returns `None` when the nested build fails so the caller
/// can fall back to raw bytes.
fn try_emit_inner_instance_structural(
    ty_enc: wasm_encoder::ComponentTypeEncoder<'_>,
    it: &crate::ir::InstanceType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Option<()> {
    match build_encoded_instance_type(it, outer_type_idx) {
        Ok(enc) => {
            ty_enc.instance(&enc);
            Some(())
        }
        Err(_) => None,
    }
}

/// Try structural emit of an inner Func type. Returns `Some(())`
/// on success; `None` when a typed ref can't route through
/// `outer_ir_to_local` (caller falls back to raw bytes).
/// Accepts a `ComponentTypeEncoder` so both Instance-side and
/// Component-side callers can reuse this helper.
fn try_emit_inner_func_structural(
    ty_enc: wasm_encoder::ComponentTypeEncoder<'_>,
    ft: &crate::ir::ComponentFuncType,
    outer_ir_to_local: &HashMap<ComponentTypeId, u32>,
) -> Option<()> {
    let params_vec = ft
        .params
        .iter()
        .map(|p| {
            translate_ir_val_to_local(&p.ty, outer_ir_to_local)
                .map(|v| (p.name.as_str(), v))
        })
        .collect::<Option<Vec<_>>>()?;
    let result_opt = match ft.result.as_ref() {
        None => None,
        Some(r) => Some(translate_ir_val_to_local(r, outer_ir_to_local)?),
    };
    let mut fn_enc = ty_enc.function();
    fn_enc.async_(ft.async_);
    fn_enc.params(params_vec).result(result_opt);
    Some(())
}

/// Try structural emit of an inner Defined type. Returns
/// `Some(())` on success; `None` when a typed ref can't route.
/// Accepts a `ComponentTypeEncoder` so both Instance-side and
/// Component-side callers can reuse this helper.
fn try_emit_inner_defined_structural(
    ty_enc: wasm_encoder::ComponentTypeEncoder<'_>,
    dt: &DefinedType,
    outer_ir_to_local: &HashMap<ComponentTypeId, u32>,
) -> Option<()> {
    let d_enc = ty_enc.defined_type();
    match dt {
        DefinedType::Primitive(p) => {
            d_enc.primitive(translate_primitive(*p));
            Some(())
        }
        DefinedType::Own(id) => {
            let local = *outer_ir_to_local.get(id)?;
            d_enc.own(local);
            Some(())
        }
        DefinedType::Borrow(id) => {
            let local = *outer_ir_to_local.get(id)?;
            d_enc.borrow(local);
            Some(())
        }
        DefinedType::Flags(names) => {
            d_enc.flags(names.iter().map(|s| s.as_str()));
            Some(())
        }
        DefinedType::Enum(cases) => {
            d_enc.enum_type(cases.iter().map(|s| s.as_str()));
            Some(())
        }
        // For every other shape (Record / Variant / List / Tuple
        // / Option / Result / Map / FixedLengthList / Stream /
        // Future) the payload has inner ComponentValType refs;
        // route each through `translate_ir_val_to_local` and
        // bail if any fails. Kept sequential because the
        // wasm-encoder defined-type encoder is single-shot.
        DefinedType::List(t) => {
            let vt = translate_ir_val_to_local(t, outer_ir_to_local)?;
            d_enc.list(vt);
            Some(())
        }
        DefinedType::FixedLengthList(t, n) => {
            let vt = translate_ir_val_to_local(t, outer_ir_to_local)?;
            d_enc.fixed_length_list(vt, *n);
            Some(())
        }
        DefinedType::Option(t) => {
            let vt = translate_ir_val_to_local(t, outer_ir_to_local)?;
            d_enc.option(vt);
            Some(())
        }
        DefinedType::Tuple(elems) => {
            let vec = elems
                .iter()
                .map(|t| translate_ir_val_to_local(t, outer_ir_to_local))
                .collect::<Option<Vec<_>>>()?;
            d_enc.tuple(vec);
            Some(())
        }
        DefinedType::Record(fields) => {
            let vec = fields
                .iter()
                .map(|f| {
                    translate_ir_val_to_local(&f.ty, outer_ir_to_local)
                        .map(|vt| (f.name.as_str(), vt))
                })
                .collect::<Option<Vec<_>>>()?;
            d_enc.record(vec);
            Some(())
        }
        DefinedType::Variant(cases) => {
            let vec = cases
                .iter()
                .map(|c| {
                    let inner = match c.ty.as_ref() {
                        None => None,
                        Some(t) => {
                            Some(translate_ir_val_to_local(t, outer_ir_to_local)?)
                        }
                    };
                    Some((c.name.as_str(), inner))
                })
                .collect::<Option<Vec<_>>>()?;
            d_enc.variant(vec);
            Some(())
        }
        DefinedType::Result { ok, err } => {
            let ok_v = match ok {
                None => None,
                Some(t) => Some(translate_ir_val_to_local(t, outer_ir_to_local)?),
            };
            let err_v = match err {
                None => None,
                Some(t) => Some(translate_ir_val_to_local(t, outer_ir_to_local)?),
            };
            d_enc.result(ok_v, err_v);
            Some(())
        }
        DefinedType::Map(k, v) => {
            let kv = translate_ir_val_to_local(k, outer_ir_to_local)?;
            let vv = translate_ir_val_to_local(v, outer_ir_to_local)?;
            d_enc.map(kv, vv);
            Some(())
        }
        DefinedType::Stream(t) => {
            let vt = match t {
                None => None,
                Some(t) => Some(translate_ir_val_to_local(t, outer_ir_to_local)?),
            };
            d_enc.stream(vt);
            Some(())
        }
        DefinedType::Future(t) => {
            let vt = match t {
                None => None,
                Some(t) => Some(translate_ir_val_to_local(t, outer_ir_to_local)?),
            };
            d_enc.future(vt);
            Some(())
        }
    }
}

fn translate_ir_val_to_local(
    v: &crate::ir::ComponentValType,
    outer_ir_to_local: &HashMap<ComponentTypeId, u32>,
) -> Option<wasm_encoder::ComponentValType> {
    match v {
        crate::ir::ComponentValType::Primitive(p) => Some(
            wasm_encoder::ComponentValType::Primitive(translate_primitive(*p)),
        ),
        crate::ir::ComponentValType::Ref(id) => {
            let local = *outer_ir_to_local.get(id)?;
            Some(wasm_encoder::ComponentValType::Type(local))
        }
        crate::ir::ComponentValType::LocalRef(n) => {
            // Sibling reference — emit at the same binary slot the
            // reader observed. The writer walks decls in order and
            // preserves 1:1 slot alignment.
            Some(wasm_encoder::ComponentValType::Type(*n))
        }
    }
}

fn parse_single_inner_core_type(raw: &[u8]) -> Result<wasmparser::CoreType<'_>> {
    use wasmparser::{BinaryReader, FromReader, InstanceTypeDeclaration};
    let mut reader = BinaryReader::new(raw, 0);
    let decl = InstanceTypeDeclaration::from_reader(&mut reader)
        .map_err(|e| anyhow::anyhow!("re-reading inner core-type decl: {e}"))?;
    match decl {
        InstanceTypeDeclaration::CoreType(ct) => Ok(ct),
        other => bail!("expected CoreType decl but got {:?}", other_decl_label(&other)),
    }
}

fn parse_single_inner_component_type(raw: &[u8]) -> Result<wasmparser::ComponentType<'_>> {
    use wasmparser::{BinaryReader, FromReader, InstanceTypeDeclaration};
    let mut reader = BinaryReader::new(raw, 0);
    let decl = InstanceTypeDeclaration::from_reader(&mut reader)
        .map_err(|e| anyhow::anyhow!("re-reading inner component-type decl: {e}"))?;
    match decl {
        InstanceTypeDeclaration::Type(ct) => Ok(ct),
        other => bail!("expected Type decl but got {:?}", other_decl_label(&other)),
    }
}

fn other_decl_label(d: &wasmparser::InstanceTypeDeclaration<'_>) -> &'static str {
    use wasmparser::InstanceTypeDeclaration as D;
    match d {
        D::CoreType(_) => "CoreType",
        D::Type(_) => "Type",
        D::Alias(_) => "Alias",
        D::Export { .. } => "Export",
    }
}

fn translate_outer_alias_kind(k: crate::ir::OuterAliasKind) -> wasm_encoder::ComponentOuterAliasKind {
    match k {
        crate::ir::OuterAliasKind::CoreModule => wasm_encoder::ComponentOuterAliasKind::CoreModule,
        crate::ir::OuterAliasKind::CoreType => wasm_encoder::ComponentOuterAliasKind::CoreType,
        crate::ir::OuterAliasKind::Type => wasm_encoder::ComponentOuterAliasKind::Type,
        crate::ir::OuterAliasKind::Component => wasm_encoder::ComponentOuterAliasKind::Component,
    }
}

fn translate_component_extern_kind_writer(
    k: crate::ir::ComponentExternKind,
) -> wasm_encoder::ComponentExportKind {
    use crate::ir::ComponentExternKind as K;
    match k {
        K::Module => wasm_encoder::ComponentExportKind::Module,
        K::Func => wasm_encoder::ComponentExportKind::Func,
        K::Value => wasm_encoder::ComponentExportKind::Value,
        K::Type => wasm_encoder::ComponentExportKind::Type,
        K::Instance => wasm_encoder::ComponentExportKind::Instance,
        K::Component => wasm_encoder::ComponentExportKind::Component,
    }
}

fn extern_kind_to_type_ref(
    k: crate::ir::ComponentExternKind,
    index: u32,
    type_bounds_sub_resource: bool,
) -> wasm_encoder::ComponentTypeRef {
    use crate::ir::ComponentExternKind as K;
    use wasm_encoder::{ComponentTypeRef as R, TypeBounds};
    match k {
        K::Module => R::Module(index),
        K::Func => R::Func(index),
        K::Value => R::Value(wasm_encoder::ComponentValType::Type(index)),
        // Reader captures `TypeBounds::SubResource` explicitly on
        // Type-kind Export/Import decls whose source declares a
        // fresh resource type. Default to `Eq(index)` when the
        // marker is absent (the common case).
        K::Type => {
            if type_bounds_sub_resource {
                R::Type(TypeBounds::SubResource)
            } else {
                R::Type(TypeBounds::Eq(index))
            }
        }
        K::Instance => R::Instance(index),
        K::Component => R::Component(index),
    }
}

/// Structural component-type emitter — symmetric to
/// `try_emit_instance_type_from_decls`. Component-type bodies add
/// the `Import` decl to the instance-type surface; everything else
/// mirrors.
fn emit_component_type_structural_or_fallback(
    b: &mut wasm_encoder::ComponentBuilder,
    ct: &crate::ir::NestedComponentType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<u32> {
    // Symmetric to `emit_instance_type_structural_or_fallback`.
    // The structural path now attempts Func/Defined inner-decl
    // emission through the outer-IR-to-local-slot map; any decl
    // that can't route falls back to raw bytes on that decl (and
    // the whole helper still falls back to raw body on structural
    // error).
    let idx = try_emit_component_type_from_decls(b, ct, outer_type_idx)?;
    bump_component_structural();
    Ok(idx)
}

fn try_emit_component_type_from_decls(
    b: &mut wasm_encoder::ComponentBuilder,
    ct: &crate::ir::NestedComponentType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<u32> {
    let enc = build_encoded_component_type(ct, outer_type_idx)?;
    Ok(b.type_component(None, &enc))
}

/// Build a `wasm_encoder::ComponentType` from an IR
/// `NestedComponentType`. Symmetric to
/// `build_encoded_instance_type`. Shared by the top-level
/// emitter and the nested-inner-Component emitter.
fn build_encoded_component_type(
    ct: &crate::ir::NestedComponentType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<wasm_encoder::ComponentType> {
    use crate::ir::ComponentTypeDecl;
    use wasm_encoder::{Alias as EncAlias, ComponentType as EncCT};
    let mut enc = EncCT::new();
    // Mirror the Instance-side outer-alias tracking so inner
    // Func/Defined decls can route their ComponentTypeId refs
    // back to the local component-type-space slots this body
    // establishes via `alias outer 1 <bin_idx>` decls.
    let outer_binary_to_ir: HashMap<u32, ComponentTypeId> = outer_type_idx
        .iter()
        .map(|(&id, &bin)| (bin, id))
        .collect();
    let mut outer_ir_to_local: HashMap<ComponentTypeId, u32> = HashMap::new();
    let mut local_type_counter: u32 = 0;
    for decl in &ct.decls {
        match decl {
            ComponentTypeDecl::CoreType { raw, .. } => {
                if raw.is_empty() {
                    bail!("CoreType decl missing raw bytes");
                }
                let wp_core = parse_single_component_inner_core_type(raw)?;
                let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
                use wasm_encoder::reencode::ReencodeComponent as _;
                reencoder
                    .parse_component_core_type(enc.core_type(), wp_core)
                    .map_err(|e| anyhow::anyhow!("reencode component-type inner core-type: {e:?}"))?;
                // CoreType occupies the local core-type space, not
                // component-type space.
            }
            ComponentTypeDecl::Type { raw, inner, .. } => {
                if let Some(boxed) = inner.as_deref() {
                    if let crate::ir::InnerComponentType::Resource(r) = boxed {
                        let rep = translate_core_val_type_writer(r.rep);
                        enc.ty().resource(rep, r.dtor);
                        bump_inner_resource_structural();
                        local_type_counter += 1;
                        continue;
                    }
                    let mut structural_kind: Option<&'static str> = None;
                    match boxed {
                        crate::ir::InnerComponentType::Func(ft) => {
                            structural_kind = Some("func");
                            if let Some(()) = try_emit_inner_func_structural(
                                enc.ty(),
                                ft,
                                &outer_ir_to_local,
                            ) {
                                bump_inner_func_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Defined(dt) => {
                            structural_kind = Some("defined");
                            if let Some(()) = try_emit_inner_defined_structural(
                                enc.ty(),
                                dt,
                                &outer_ir_to_local,
                            ) {
                                bump_inner_defined_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Instance(nested_it) => {
                            structural_kind = Some("instance");
                            if let Some(()) = try_emit_inner_instance_structural(
                                enc.ty(),
                                nested_it,
                                outer_type_idx,
                            ) {
                                bump_inner_instance_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        crate::ir::InnerComponentType::Component(nested_ct) => {
                            structural_kind = Some("component");
                            if let Some(()) = try_emit_inner_component_structural(
                                enc.ty(),
                                nested_ct,
                                outer_type_idx,
                            ) {
                                bump_inner_component_structural();
                                local_type_counter += 1;
                                continue;
                            }
                        }
                        _ => {}
                    }
                    match structural_kind {
                        Some("func") => bump_inner_func_raw_fallback(),
                        Some("defined") => bump_inner_defined_raw_fallback(),
                        Some("instance") => bump_inner_instance_raw_fallback(),
                        Some("component") => bump_inner_component_raw_fallback(),
                        _ => {}
                    }
                }
                if raw.is_empty() {
                    bail!("Type decl missing raw bytes");
                }
                let wp_ty = parse_single_component_inner_component_type(raw)?;
                let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
                use wasm_encoder::reencode::ReencodeComponent as _;
                reencoder
                    .parse_component_type(enc.ty(), wp_ty)
                    .map_err(|e| anyhow::anyhow!("reencode component-type inner component-type: {e:?}"))?;
                local_type_counter += 1;
            }
            ComponentTypeDecl::OuterAlias {
                kind,
                count,
                index,
                resolved_type_id,
            } => {
                let enc_kind = translate_outer_alias_kind(*kind);
                let effective_index = resolved_type_id
                    .as_ref()
                    .and_then(|id| outer_type_idx.get(id).copied())
                    .unwrap_or(*index);
                enc.alias(EncAlias::Outer {
                    kind: enc_kind,
                    count: *count,
                    index: effective_index,
                });
                if matches!(kind, crate::ir::OuterAliasKind::Type) {
                    let outer_id_for_local = resolved_type_id.or_else(|| {
                        if *count == 1 {
                            outer_binary_to_ir.get(&effective_index).copied()
                        } else {
                            None
                        }
                    });
                    if let Some(outer_id) = outer_id_for_local {
                        outer_ir_to_local.insert(outer_id, local_type_counter);
                    }
                    local_type_counter += 1;
                }
            }
            ComponentTypeDecl::InstanceExportAlias {
                kind,
                instance_index,
                name,
            } => {
                let ck = translate_component_extern_kind_writer(*kind);
                enc.alias(EncAlias::InstanceExport {
                    kind: ck,
                    instance: *instance_index,
                    name: name.as_str(),
                });
                if matches!(kind, crate::ir::ComponentExternKind::Type) {
                    local_type_counter += 1;
                }
            }
            ComponentTypeDecl::Import {
                name,
                kind,
                local_target,
                type_bounds_sub_resource,
            } => {
                let ty_ref = extern_kind_to_type_ref(
                    *kind,
                    *local_target,
                    *type_bounds_sub_resource,
                );
                enc.import(name.as_str(), ty_ref);
                if matches!(kind, crate::ir::ComponentExternKind::Type) {
                    local_type_counter += 1;
                }
            }
            ComponentTypeDecl::Export {
                name,
                kind,
                local_target,
                type_bounds_sub_resource,
            } => {
                let ty_ref = extern_kind_to_type_ref(
                    *kind,
                    *local_target,
                    *type_bounds_sub_resource,
                );
                enc.export(name.as_str(), ty_ref);
                if matches!(kind, crate::ir::ComponentExternKind::Type) {
                    local_type_counter += 1;
                }
            }
        }
    }
    // Silence dead_code lint: `local_type_counter` may go unread
    // after the last iteration if no subsequent inner decl consults
    // `outer_ir_to_local`; the arm above still needs it to keep
    // the map's slot numbering aligned.
    let _ = local_type_counter;
    Ok(enc)
}

/// Structural emit of a nested `InnerComponentType::Component`.
/// Builds the nested `wasm_encoder::ComponentType` via
/// `build_encoded_component_type` and drives it into the
/// enclosing decl's type encoder via `.component(&enc)`.
fn try_emit_inner_component_structural(
    ty_enc: wasm_encoder::ComponentTypeEncoder<'_>,
    ct: &crate::ir::NestedComponentType,
    outer_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Option<()> {
    match build_encoded_component_type(ct, outer_type_idx) {
        Ok(enc) => {
            ty_enc.component(&enc);
            Some(())
        }
        Err(_) => None,
    }
}

fn parse_single_component_inner_core_type(raw: &[u8]) -> Result<wasmparser::CoreType<'_>> {
    use wasmparser::{BinaryReader, ComponentTypeDeclaration, FromReader};
    let mut reader = BinaryReader::new(raw, 0);
    let decl = ComponentTypeDeclaration::from_reader(&mut reader)
        .map_err(|e| anyhow::anyhow!("re-reading inner core-type decl: {e}"))?;
    match decl {
        ComponentTypeDeclaration::CoreType(ct) => Ok(ct),
        _ => bail!("expected CoreType decl inside component-type body"),
    }
}

fn parse_single_component_inner_component_type(raw: &[u8]) -> Result<wasmparser::ComponentType<'_>> {
    use wasmparser::{BinaryReader, ComponentTypeDeclaration, FromReader};
    let mut reader = BinaryReader::new(raw, 0);
    let decl = ComponentTypeDeclaration::from_reader(&mut reader)
        .map_err(|e| anyhow::anyhow!("re-reading inner component-type decl: {e}"))?;
    match decl {
        ComponentTypeDeclaration::Type(ct) => Ok(ct),
        _ => bail!("expected Type decl inside component-type body"),
    }
}

/// Emit a structural `ComponentType::Defined` via
/// `ComponentBuilder::type_defined` + the sum-type-specific
/// method on `ComponentDefinedTypeEncoder`.
fn emit_defined_type(
    b: &mut wasm_encoder::ComponentBuilder,
    dt: &DefinedType,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<u32> {
    let (idx, encoder) = b.type_defined(None);
    match dt {
        DefinedType::Primitive(p) => encoder.primitive(translate_primitive(*p)),
        DefinedType::Record(fields) => {
            let mapped: Vec<(&str, wasm_encoder::ComponentValType)> = fields
                .iter()
                .map(|f| {
                    Ok::<_, anyhow::Error>((
                        f.name.as_str(),
                        translate_val_type_via_map(&f.ty, component_type_idx)?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            encoder.record(mapped);
        }
        DefinedType::Variant(cases) => {
            let mapped: Vec<(&str, Option<wasm_encoder::ComponentValType>)> = cases
                .iter()
                .map(|c| {
                    Ok::<_, anyhow::Error>((
                        c.name.as_str(),
                        c.ty.as_ref()
                            .map(|t| translate_val_type_via_map(t, component_type_idx))
                            .transpose()?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            encoder.variant(mapped);
        }
        DefinedType::List(t) => {
            encoder.list(translate_val_type_via_map(t, component_type_idx)?)
        }
        DefinedType::Map(k, v) => encoder.map(
            translate_val_type_via_map(k, component_type_idx)?,
            translate_val_type_via_map(v, component_type_idx)?,
        ),
        DefinedType::FixedLengthList(t, n) => encoder
            .fixed_length_list(translate_val_type_via_map(t, component_type_idx)?, *n),
        DefinedType::Tuple(elems) => {
            let mapped: Vec<wasm_encoder::ComponentValType> = elems
                .iter()
                .map(|t| translate_val_type_via_map(t, component_type_idx))
                .collect::<Result<Vec<_>>>()?;
            encoder.tuple(mapped);
        }
        DefinedType::Flags(names) => {
            encoder.flags(names.iter().map(|s| s.as_str()));
        }
        DefinedType::Enum(cases) => {
            encoder.enum_type(cases.iter().map(|s| s.as_str()));
        }
        DefinedType::Option(t) => {
            encoder.option(translate_val_type_via_map(t, component_type_idx)?)
        }
        DefinedType::Result { ok, err } => encoder.result(
            ok.as_ref()
                .map(|t| translate_val_type_via_map(t, component_type_idx))
                .transpose()?,
            err.as_ref()
                .map(|t| translate_val_type_via_map(t, component_type_idx))
                .transpose()?,
        ),
        DefinedType::Own(ty) => {
            let idx = *component_type_idx.get(ty).with_context(|| {
                format!("own defined type references unknown component type {ty:?}")
            })?;
            encoder.own(idx);
        }
        DefinedType::Borrow(ty) => {
            let idx = *component_type_idx.get(ty).with_context(|| {
                format!("borrow defined type references unknown component type {ty:?}")
            })?;
            encoder.borrow(idx);
        }
        DefinedType::Stream(t) => encoder.stream(
            t.as_ref()
                .map(|t| translate_val_type_via_map(t, component_type_idx))
                .transpose()?,
        ),
        DefinedType::Future(t) => encoder.future(
            t.as_ref()
                .map(|t| translate_val_type_via_map(t, component_type_idx))
                .transpose()?,
        ),
    }
    Ok(idx)
}

/// Like `translate_val_type` but resolves `Ref` refs through the
/// component_type_idx map so they emit the correct binary
/// index. Needed inside `emit_defined_type` where the plain
/// `translate_val_type` uses raw `id.index()` for refs — which
/// diverges after arena compaction or alias-slot merges.
fn translate_val_type_via_map(
    t: &ComponentValType,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
) -> Result<wasm_encoder::ComponentValType> {
    Ok(match t {
        ComponentValType::Primitive(p) => {
            wasm_encoder::ComponentValType::Primitive(translate_primitive(*p))
        }
        ComponentValType::Ref(id) => {
            let idx = *component_type_idx.get(id).with_context(|| {
                format!("defined-type inner ref points at unknown component type {id:?}")
            })?;
            wasm_encoder::ComponentValType::Type(idx)
        }
        ComponentValType::LocalRef(_) => unreachable!(
            "LocalRef only appears inside InnerComponentType payloads; \
             outer DefinedType entries must not carry sibling refs",
        ),
    })
}

/// Emit a structural `ComponentType::Resource` from its parsed
/// rep-valtype + optional dtor index.
fn emit_resource_type(b: &mut wasm_encoder::ComponentBuilder, r: &ResourceType) -> Result<u32> {
    Ok(b.type_resource(None, translate_core_val_type_writer(r.rep), r.dtor))
}

fn translate_core_val_type_writer(t: CoreValType) -> wasm_encoder::ValType {
    use wasm_encoder::ValType as EncValType;
    match t {
        CoreValType::I32 => EncValType::I32,
        CoreValType::I64 => EncValType::I64,
        CoreValType::F32 => EncValType::F32,
        CoreValType::F64 => EncValType::F64,
        CoreValType::V128 => EncValType::V128,
        CoreValType::FuncRef => EncValType::FUNCREF,
        CoreValType::ExternRef => EncValType::EXTERNREF,
        CoreValType::Ref(r) => EncValType::Ref(build_encoder_ref_type(r)),
    }
}

fn build_encoder_ref_type(r: crate::ir::CoreRefType) -> wasm_encoder::RefType {
    wasm_encoder::RefType {
        nullable: r.nullable,
        heap_type: build_encoder_heap_type(r.heap_type),
    }
}

fn build_encoder_heap_type(h: crate::ir::CoreHeapType) -> wasm_encoder::HeapType {
    match h {
        crate::ir::CoreHeapType::Abstract { shared, ty } => wasm_encoder::HeapType::Abstract {
            shared,
            ty: build_encoder_abstract_heap_type(ty),
        },
        crate::ir::CoreHeapType::Concrete(idx) => {
            wasm_encoder::HeapType::Concrete(core_type_index_to_u32(idx))
        }
        crate::ir::CoreHeapType::Exact(idx) => {
            wasm_encoder::HeapType::Exact(core_type_index_to_u32(idx))
        }
    }
}

fn build_encoder_abstract_heap_type(
    ah: crate::ir::CoreAbstractHeapType,
) -> wasm_encoder::AbstractHeapType {
    use crate::ir::CoreAbstractHeapType as Ir;
    use wasm_encoder::AbstractHeapType as Enc;
    match ah {
        Ir::Func => Enc::Func,
        Ir::Extern => Enc::Extern,
        Ir::Any => Enc::Any,
        Ir::None => Enc::None,
        Ir::NoExtern => Enc::NoExtern,
        Ir::NoFunc => Enc::NoFunc,
        Ir::Eq => Enc::Eq,
        Ir::Struct => Enc::Struct,
        Ir::Array => Enc::Array,
        Ir::I31 => Enc::I31,
        Ir::Exn => Enc::Exn,
        Ir::NoExn => Enc::NoExn,
        Ir::Cont => Enc::Cont,
        Ir::NoCont => Enc::NoCont,
    }
}

fn other_kind_label(t: &wasmparser::ComponentType<'_>) -> &'static str {
    match t {
        wasmparser::ComponentType::Func(_) => "Func",
        wasmparser::ComponentType::Defined(_) => "Defined",
        wasmparser::ComponentType::Instance(_) => "Instance",
        wasmparser::ComponentType::Component(_) => "Component",
        wasmparser::ComponentType::Resource { .. } => "Resource",
    }
}

fn translate_canonical_options(
    options: &[CanonicalOption],
    core_func_idx: &HashMap<CoreFuncId, u32>,
    core_memory_idx: &HashMap<crate::ir::AliasId, u32>,
) -> Result<Vec<EncCanonicalOption>> {
    let mut out = Vec::with_capacity(options.len());
    for o in options {
        out.push(match o {
            CanonicalOption::Utf8 => EncCanonicalOption::UTF8,
            CanonicalOption::Utf16 => EncCanonicalOption::UTF16,
            CanonicalOption::CompactUtf16 => EncCanonicalOption::CompactUTF16,
            CanonicalOption::Memory(aid) => EncCanonicalOption::Memory(
                *core_memory_idx.get(aid).with_context(|| {
                    format!(
                        "memory option references core-memory alias {aid:?} that never \
                         landed in the core-memory index space (missing / dropped \
                         core-instance-export alias?)"
                    )
                })?,
            ),
            CanonicalOption::Realloc(cf) => EncCanonicalOption::Realloc(
                *core_func_idx.get(cf).with_context(|| {
                    format!("realloc option references unknown core func {cf:?}")
                })?,
            ),
            CanonicalOption::PostReturn(cf) => EncCanonicalOption::PostReturn(
                *core_func_idx.get(cf).with_context(|| {
                    format!("post-return option references unknown core func {cf:?}")
                })?,
            ),
            CanonicalOption::Async => EncCanonicalOption::Async,
            CanonicalOption::Callback(cf) => EncCanonicalOption::Callback(
                *core_func_idx.get(cf).with_context(|| {
                    format!("callback option references unknown core func {cf:?}")
                })?,
            ),
            CanonicalOption::CoreType(ct) => EncCanonicalOption::CoreType(
                // Core-type index space isn't yet threaded through
                // the writer's counter set — populate this reverse
                // map when the reader lands core-type sections.
                <crate::ir::CoreTypeId as crate::ir::ArenaId>::index(*ct),
            ),
            CanonicalOption::Gc => EncCanonicalOption::Gc,
        });
    }
    Ok(out)
}

fn emit_canonical_op(
    b: &mut wasm_encoder::ComponentBuilder,
    op: &crate::ir::CanonicalOp,
    component_type_idx: &HashMap<ComponentTypeId, u32>,
    core_func_idx: &HashMap<CoreFuncId, u32>,
    core_memory_idx: &HashMap<crate::ir::AliasId, u32>,
) -> Result<u32> {
    use crate::ir::CanonicalOp as O;
    use wasm_encoder::ValType as EncValType;

    let ty = |t: &ComponentTypeId| -> Result<u32> {
        component_type_idx
            .get(t)
            .copied()
            .with_context(|| format!("canonical op refs unknown component type {t:?}"))
    };
    let val = |v: &ComponentValType| translate_val_type(v);
    let opts = |o: &[CanonicalOption]| {
        translate_canonical_options(o, core_func_idx, core_memory_idx)
    };
    let core_val = |cv: CoreValType| -> EncValType { translate_core_val_type_writer(cv) };

    Ok(match op {
        O::ThreadSpawnRef(t) => b.thread_spawn_ref(ty(t)?),
        O::ThreadSpawnIndirect { func_ty, table_index } => {
            b.thread_spawn_ref(ty(func_ty)?);
            // wasm-encoder's public API doesn't split spawn_ref/indirect
            // the same way wasmparser does; fall back to the shared
            // b.thread_new_indirect for the table-carrying variant.
            b.thread_new_indirect(ty(func_ty)?, *table_index)
        }
        O::ThreadAvailableParallelism => b.thread_available_parallelism(),
        O::BackpressureInc => b.backpressure_inc(),
        O::BackpressureDec => b.backpressure_dec(),
        O::TaskReturn { result, options } => {
            let r = result.as_ref().map(val);
            b.task_return(r, opts(options)?)
        }
        O::TaskCancel => b.task_cancel(),
        O::ContextGet { ty: cvt, slot } => b.context_get(core_val(*cvt), *slot),
        O::ContextSet { ty: cvt, slot } => b.context_set(core_val(*cvt), *slot),
        O::ThreadYield { cancellable } => b.thread_yield(*cancellable),
        O::SubtaskDrop => b.subtask_drop(),
        O::SubtaskCancel { async_ } => b.subtask_cancel(*async_),
        O::StreamNew(t) => b.stream_new(ty(t)?),
        O::StreamRead { ty: t, options } => b.stream_read(ty(t)?, opts(options)?),
        O::StreamWrite { ty: t, options } => b.stream_write(ty(t)?, opts(options)?),
        O::StreamCancelRead { ty: t, async_ } => b.stream_cancel_read(ty(t)?, *async_),
        O::StreamCancelWrite { ty: t, async_ } => b.stream_cancel_write(ty(t)?, *async_),
        O::StreamDropReadable(t) => b.stream_drop_readable(ty(t)?),
        O::StreamDropWritable(t) => b.stream_drop_writable(ty(t)?),
        O::FutureNew(t) => b.future_new(ty(t)?),
        O::FutureRead { ty: t, options } => b.future_read(ty(t)?, opts(options)?),
        O::FutureWrite { ty: t, options } => b.future_write(ty(t)?, opts(options)?),
        O::FutureCancelRead { ty: t, async_ } => b.future_cancel_read(ty(t)?, *async_),
        O::FutureCancelWrite { ty: t, async_ } => b.future_cancel_write(ty(t)?, *async_),
        O::FutureDropReadable(t) => b.future_drop_readable(ty(t)?),
        O::FutureDropWritable(t) => b.future_drop_writable(ty(t)?),
        O::ErrorContextNew { options } => b.error_context_new(opts(options)?),
        O::ErrorContextDebugMessage { options } => b.error_context_debug_message(opts(options)?),
        O::ErrorContextDrop => b.error_context_drop(),
        O::WaitableSetNew => b.waitable_set_new(),
        O::WaitableSetWait { cancellable, memory } => b.waitable_set_wait(*cancellable, *memory),
        O::WaitableSetPoll { cancellable, memory } => b.waitable_set_poll(*cancellable, *memory),
        O::WaitableSetDrop => b.waitable_set_drop(),
        O::WaitableJoin => b.waitable_join(),
        O::ThreadIndex => b.thread_index(),
        O::ThreadNewIndirect { func_ty, table_index } => {
            b.thread_new_indirect(ty(func_ty)?, *table_index)
        }
        O::ThreadResumeLater => b.thread_resume_later(),
        O::ThreadSuspend { cancellable } => b.thread_suspend(*cancellable),
        O::ThreadSuspendThenResume { cancellable } => b.thread_suspend_then_resume(*cancellable),
        O::ThreadYieldThenResume { cancellable } => b.thread_yield_then_resume(*cancellable),
        O::ThreadSuspendThenPromote { cancellable } => b.thread_suspend_then_promote(*cancellable),
        O::ThreadYieldThenPromote { cancellable } => b.thread_yield_then_promote(*cancellable),
    })
}
