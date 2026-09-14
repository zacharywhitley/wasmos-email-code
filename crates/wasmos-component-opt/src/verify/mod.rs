//! Verification: binary-level validation and IR invariant checks.
//!
//! Binary validation runs `wasmparser::Validator`. IR verification
//! (§32 of the spec) walks the arenas and rejects any dangling ID,
//! type-vs-target mismatch, or duplicate export name.

use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use wasmparser::{Validator, WasmFeatures};

use crate::ir::{
    Alias, ArenaId, CanonicalOption, Component, ComponentExportTarget, ComponentExternKind,
    ComponentFunc, ComponentType, ComponentTypeRef, CoreExternKind, CoreFunc, CoreInstance,
    TypeBounds,
};

pub fn validate_binary(bytes: &[u8]) -> Result<()> {
    let mut validator = Validator::new_with_features(WasmFeatures::all());
    validator
        .validate_all(bytes)
        .context("wasmparser rejected the input")?;
    Ok(())
}

pub fn verify_ir(c: &Component) -> Result<()> {
    // Core instances must reference a known module and known instance args.
    for (id, inst) in c.core_instances.iter() {
        match inst {
            CoreInstance::Instantiate { module, args } => {
                if c.core_modules.get(*module).is_none() {
                    bail!(
                        "core instance {id:?} references missing core module {module:?}"
                    );
                }
                for arg in args {
                    if c.core_instances.get(arg.instance).is_none() {
                        bail!(
                            "core instance {id:?} instantiation arg {:?} references missing \
                             core instance {:?}",
                            arg.name,
                            arg.instance
                        );
                    }
                }
            }
            // FromExports carries binary indices into raw core
            // index spaces the IR does not model structurally.
            // wasm-encoder validates at emit time; the post-emit
            // wasmparser validator catches any residual issue.
            CoreInstance::FromExports { .. } => {}
        }
    }

    // Aliases must reference a known core instance (or, for
    // InstanceExport/Outer, external targets we trust wasm-encoder
    // to reject if bogus).
    for (id, alias) in c.aliases.iter() {
        match alias {
            Alias::CoreInstanceExport { instance, .. } => {
                if c.core_instances.get(*instance).is_none() {
                    bail!(
                        "alias {id:?} references missing core instance {instance:?}"
                    );
                }
            }
            Alias::InstanceExport { .. } | Alias::Outer { .. } => {
                // No IR-level resolution: the writer relies on
                // wasm-encoder to reject invalid outer/instance
                // references at encode time, and the post-emit
                // wasmparser validation catches any survivor.
            }
        }
    }

    // Core funcs must resolve their sources and match kinds.
    for (id, cf) in c.core_funcs.iter() {
        match cf {
            CoreFunc::Alias(a) => {
                let alias = c.aliases.get(*a).with_context(|| {
                    format!("core function {id:?} references missing alias {a:?}")
                })?;
                match alias {
                    Alias::CoreInstanceExport { kind, .. } => {
                        if *kind != CoreExternKind::Func {
                            bail!(
                                "core function {id:?} sources alias {a:?} but the alias is of \
                                 kind {kind:?}, not Func"
                            );
                        }
                    }
                    Alias::InstanceExport { .. } | Alias::Outer { .. } => {
                        bail!(
                            "core function {id:?} sources alias {a:?} but that alias is a \
                             component-level {alias:?} — cross-kind sourcing is invalid"
                        );
                    }
                }
            }
            CoreFunc::Lower(lower) => {
                if c.component_funcs.get(lower.func).is_none() {
                    bail!(
                        "core function {id:?} (lower) references unknown component func {:?}",
                        lower.func
                    );
                }
                verify_canonical_options(c, &lower.options).with_context(|| {
                    format!("canonical options for lower feeding core func {id:?}")
                })?;
            }
            CoreFunc::ResourceNew(ty)
            | CoreFunc::ResourceDrop(ty)
            | CoreFunc::ResourceRep(ty) => {
                if c.component_types.get(*ty).is_none() {
                    bail!(
                        "core function {id:?} (resource canonical) references unknown \
                         component type {ty:?}"
                    );
                }
            }
            CoreFunc::Canonical(op) => {
                verify_canonical_op(c, op, id).with_context(|| {
                    format!("verifying canonical op behind core func {id:?}")
                })?;
            }
        }
    }

    // At most one CoreFunc per Alias — the writer assumes this.
    {
        let mut seen: HashSet<u32> = HashSet::new();
        for (_id, cf) in c.core_funcs.iter() {
            if let CoreFunc::Alias(a) = cf {
                if !seen.insert(a.index()) {
                    bail!("alias {a:?} is referenced by more than one core function");
                }
            }
        }
    }

    // Component types.
    for (id, ty) in c.component_types.iter() {
        match ty {
            ComponentType::Func(ft) => {
                for p in &ft.params {
                    verify_component_val_type_ref(c, &p.ty, id)?;
                }
                if let Some(r) = &ft.result {
                    verify_component_val_type_ref(c, r, id)?;
                }
            }
            // Pass-through types are opaque bytes — their inner refs
            // are not modeled at the IR level. The writer re-parses
            // and re-encodes them through wasm-encoder's roundtrip
            // reencoder, and the final output goes through
            // wasmparser validation post-emit. Trust the round-trip.
            ComponentType::PassThrough(_) => {}
            // Alias-slot placeholders reference an alias by IR id.
            ComponentType::AliasSlot(aid) => {
                if c.aliases.get(*aid).is_none() {
                    bail!(
                        "component type {id:?} is an alias slot pointing at missing alias {aid:?}"
                    );
                }
            }
            // Import-slot placeholders reference an import by IR id.
            ComponentType::ImportSlot(iid) => {
                if c.imports.get(*iid).is_none() {
                    bail!(
                        "component type {id:?} is an import slot pointing at missing import {iid:?}"
                    );
                }
            }
            // Export-slot placeholders reference an export by IR id.
            ComponentType::ExportSlot(eid) => {
                if c.exports.get(*eid).is_none() {
                    bail!(
                        "component type {id:?} is an export slot pointing at missing export {eid:?}"
                    );
                }
            }
            // Instance / Component: bodies still round-trip via
            // raw bytes, but the recursive-decomposition
            // substrate populates `inner` on Type sub-decls
            // whenever it can resolve refs against the outer
            // arena. Verify those refs land somewhere valid so
            // a stale IR (e.g. after a pass mutates arena
            // ordering without updating `inner`) is caught here
            // rather than at emit time.
            ComponentType::Instance(it) => {
                verify_instance_decls_inner(c, id, &it.decls)?;
            }
            ComponentType::Component(ct) => {
                verify_component_decls_inner(c, id, &ct.decls)?;
            }
            ComponentType::Resource(_) => {}
            // Defined is fully structural — verify each variant's
            // inner ComponentValType / ComponentTypeId refs.
            ComponentType::Defined(dt) => {
                verify_defined_refs(c, dt, id)?;
            }
        }
    }

    // Imports must resolve any type refs.
    for (id, imp) in c.imports.iter() {
        verify_type_ref(c, &imp.type_ref).with_context(|| {
            format!("import {id:?} ({:?}) references invalid type", imp.name)
        })?;
    }

    // Component funcs must resolve their sources.
    for (id, cf) in c.component_funcs.iter() {
        match cf {
            ComponentFunc::Lift(lift) => {
                if c.core_funcs.get(lift.core_func).is_none() {
                    bail!(
                        "component function {id:?} lifts unknown core function {:?}",
                        lift.core_func
                    );
                }
                if c.component_types.get(lift.ty).is_none() {
                    bail!(
                        "component function {id:?} lifts with unknown component type {:?}",
                        lift.ty
                    );
                }
                verify_canonical_options(c, &lift.options).with_context(|| {
                    format!("canonical options for lift feeding component func {id:?}")
                })?;
            }
            ComponentFunc::Import(iid) => {
                let imp = c.imports.get(*iid).with_context(|| {
                    format!(
                        "component function {id:?} claims to come from missing import {iid:?}"
                    )
                })?;
                if !matches!(imp.type_ref, ComponentTypeRef::Func(_)) {
                    bail!(
                        "component function {id:?} sources import {iid:?} but the import's \
                         type ref is not a function"
                    );
                }
            }
            ComponentFunc::Alias(a) => {
                let alias = c.aliases.get(*a).with_context(|| {
                    format!(
                        "component function {id:?} references missing alias {a:?}"
                    )
                })?;
                match alias {
                    Alias::InstanceExport {
                        kind: ComponentExternKind::Func,
                        ..
                    }
                    | Alias::Outer { .. } => {}
                    other => bail!(
                        "component function {id:?} sources alias {a:?} but its \
                         shape is {other:?} — expected InstanceExport(kind=Func) \
                         or Outer"
                    ),
                }
            }
        }
    }

    // At most one ComponentFunc per Import — writer invariant.
    {
        let mut seen: HashSet<u32> = HashSet::new();
        for (_id, cf) in c.component_funcs.iter() {
            if let ComponentFunc::Import(iid) = cf {
                if !seen.insert(iid.index()) {
                    bail!(
                        "import {iid:?} is referenced by more than one component function"
                    );
                }
            }
        }
    }

    // Exports must resolve and export names must be unique.
    let mut export_names: HashSet<&str> = HashSet::new();
    for (id, e) in c.exports.iter() {
        if !export_names.insert(e.name.as_str()) {
            bail!("duplicate component export name {:?}", e.name);
        }
        match e.target {
            ComponentExportTarget::Func(cf_id) => {
                if c.component_funcs.get(cf_id).is_none() {
                    bail!(
                        "export {id:?} ({:?}) references unknown component function {cf_id:?}",
                        e.name
                    );
                }
            }
            ComponentExportTarget::Type(ct_id) => {
                if c.component_types.get(ct_id).is_none() {
                    bail!(
                        "export {id:?} ({:?}) references unknown component type {ct_id:?}",
                        e.name
                    );
                }
            }
            ComponentExportTarget::Module(m_id) => {
                if c.core_modules.get(m_id).is_none() {
                    bail!(
                        "export {id:?} ({:?}) references unknown core module {m_id:?}",
                        e.name
                    );
                }
            }
            ComponentExportTarget::Instance(i_id) => {
                if c.instances.get(i_id).is_none() {
                    bail!(
                        "export {id:?} ({:?}) references unknown component instance {i_id:?}",
                        e.name
                    );
                }
            }
            ComponentExportTarget::Component(n_id) => {
                if c.nested_components.get(n_id).is_none() {
                    bail!(
                        "export {id:?} ({:?}) references unknown nested component {n_id:?}",
                        e.name
                    );
                }
            }
            // Raw exports resolve against index spaces the IR does
            // not track (Value); trust wasm-encoder + post-emit
            // wasmparser validation.
            ComponentExportTarget::Raw { .. } => {}
        }
    }

    Ok(())
}

fn verify_component_val_type_ref(
    c: &Component,
    t: &crate::ir::ComponentValType,
    parent_ty_id: crate::ir::ComponentTypeId,
) -> Result<()> {
    if let crate::ir::ComponentValType::Ref(rid) = t {
        if c.component_types.get(*rid).is_none() {
            bail!(
                "component type {parent_ty_id:?} references missing component type {rid:?}"
            );
        }
    }
    Ok(())
}

/// Verify `inner` payloads on `InstanceDecl::Type` sub-decls
/// resolve their outer-scope refs. Only `Defined` currently
/// carries structural refs into the outer arena (Own/Borrow
/// especially); Func gets a shape check.
fn verify_instance_decls_inner(
    c: &Component,
    parent: crate::ir::ComponentTypeId,
    decls: &[crate::ir::InstanceDecl],
) -> Result<()> {
    use crate::ir::InstanceDecl as D;
    for d in decls {
        if let D::Type { inner: Some(inner), .. } = d {
            verify_inner_component_type(c, parent, inner)?;
        }
    }
    Ok(())
}

fn verify_component_decls_inner(
    c: &Component,
    parent: crate::ir::ComponentTypeId,
    decls: &[crate::ir::ComponentTypeDecl],
) -> Result<()> {
    use crate::ir::ComponentTypeDecl as D;
    for d in decls {
        if let D::Type { inner: Some(inner), .. } = d {
            verify_inner_component_type(c, parent, inner)?;
        }
    }
    Ok(())
}

fn verify_inner_component_type(
    c: &Component,
    parent: crate::ir::ComponentTypeId,
    inner: &crate::ir::InnerComponentType,
) -> Result<()> {
    use crate::ir::InnerComponentType as I;
    match inner {
        I::RecursiveOpaque => Ok(()),
        I::Resource(_) => Ok(()),
        I::Func(ft) => {
            for p in &ft.params {
                verify_component_val_type_ref(c, &p.ty, parent)?;
            }
            if let Some(r) = &ft.result {
                verify_component_val_type_ref(c, r, parent)?;
            }
            Ok(())
        }
        I::Defined(dt) => verify_defined_refs(c, dt, parent),
        // Nested Instance/Component inner types recurse into
        // their own decl streams. Outer-arena refs inside those
        // bodies still route through `verify_component_val_type_ref`
        // which only checks `Ref(..)` variants — sibling
        // `LocalRef` refs are body-local and skip the outer check.
        I::Instance(it) => verify_instance_decls_inner(c, parent, &it.decls),
        I::Component(ct) => verify_component_decls_inner(c, parent, &ct.decls),
    }
}

fn verify_defined_refs(
    c: &Component,
    dt: &crate::ir::DefinedType,
    id: crate::ir::ComponentTypeId,
) -> Result<()> {
    use crate::ir::DefinedType as D;
    let ck = |t: &crate::ir::ComponentValType| verify_component_val_type_ref(c, t, id);
    match dt {
        D::Primitive(_) | D::Flags(_) | D::Enum(_) => Ok(()),
        D::Record(fs) => {
            for f in fs {
                ck(&f.ty)?;
            }
            Ok(())
        }
        D::Variant(cs) => {
            for case in cs {
                if let Some(t) = &case.ty {
                    ck(t)?;
                }
            }
            Ok(())
        }
        D::List(t) | D::Option(t) => ck(t),
        D::Map(k, v) => {
            ck(k)?;
            ck(v)
        }
        D::FixedLengthList(t, _) => ck(t),
        D::Tuple(elems) => {
            for t in elems {
                ck(t)?;
            }
            Ok(())
        }
        D::Result { ok, err } => {
            if let Some(t) = ok {
                ck(t)?;
            }
            if let Some(t) = err {
                ck(t)?;
            }
            Ok(())
        }
        D::Own(ty) | D::Borrow(ty) => {
            if c.component_types.get(*ty).is_none() {
                bail!("Defined Own/Borrow at {id:?} references missing component type {ty:?}");
            }
            Ok(())
        }
        D::Stream(t) | D::Future(t) => {
            if let Some(t) = t {
                ck(t)?;
            }
            Ok(())
        }
    }
}

fn verify_type_ref(c: &Component, r: &ComponentTypeRef) -> Result<()> {
    match r {
        ComponentTypeRef::Module(cid) => {
            if c.core_types.get(*cid).is_none() {
                bail!("core type ref points at missing core type {cid:?}");
            }
        }
        ComponentTypeRef::Func(ty)
        | ComponentTypeRef::Instance(ty)
        | ComponentTypeRef::Component(ty) => {
            if c.component_types.get(*ty).is_none() {
                bail!("type ref points at missing component type {ty:?}");
            }
        }
        ComponentTypeRef::Value(_) => {}
        ComponentTypeRef::Type(TypeBounds::Eq(ty)) => {
            if c.component_types.get(*ty).is_none() {
                bail!("type-bound Eq points at missing component type {ty:?}");
            }
        }
        ComponentTypeRef::Type(TypeBounds::SubResource) => {}
    }
    Ok(())
}

fn verify_canonical_options(c: &Component, options: &[CanonicalOption]) -> Result<()> {
    for o in options {
        match o {
            CanonicalOption::Utf8
            | CanonicalOption::Utf16
            | CanonicalOption::CompactUtf16
            | CanonicalOption::Async
            | CanonicalOption::Gc => {}
            CanonicalOption::CoreType(ct) => {
                if c.core_types.get(*ct).is_none() {
                    bail!(
                        "canonical core-type option references missing core type {ct:?}"
                    );
                }
            }
            CanonicalOption::Memory(aid) => {
                let alias = c.aliases.get(*aid).with_context(|| {
                    format!("canonical memory option references missing alias {aid:?}")
                })?;
                match alias {
                    crate::ir::Alias::CoreInstanceExport {
                        kind: crate::ir::CoreExternKind::Memory,
                        ..
                    } => {}
                    other => bail!(
                        "canonical memory option must reference a core-instance-export \
                         alias with kind Memory, got {other:?}"
                    ),
                }
            }
            CanonicalOption::Realloc(cf)
            | CanonicalOption::PostReturn(cf)
            | CanonicalOption::Callback(cf) => {
                if c.core_funcs.get(*cf).is_none() {
                    bail!("canonical option references missing core func {cf:?}");
                }
            }
        }
    }
    Ok(())
}

fn verify_canonical_op(
    c: &Component,
    op: &crate::ir::CanonicalOp,
    id: crate::ir::CoreFuncId,
) -> Result<()> {
    use crate::ir::CanonicalOp as O;
    let check_ty = |ty: &crate::ir::ComponentTypeId, label: &str| -> Result<()> {
        if c.component_types.get(*ty).is_none() {
            bail!("core func {id:?} canonical op {label} references unknown component type {ty:?}");
        }
        Ok(())
    };
    let check_val = |v: &crate::ir::ComponentValType, label: &str| -> Result<()> {
        verify_component_val_type_ref(
            c,
            v,
            crate::ir::ComponentTypeId(u32::MAX), // dummy for diag
        )
        .with_context(|| format!("canonical op {label} value type"))
    };
    let check_options = |opts: &[CanonicalOption], label: &str| -> Result<()> {
        verify_canonical_options(c, opts)
            .with_context(|| format!("canonical op {label} options"))
    };
    match op {
        O::ThreadSpawnRef(ty) => check_ty(ty, "thread.spawn_ref")?,
        O::ThreadSpawnIndirect { func_ty, .. } => check_ty(func_ty, "thread.spawn_indirect")?,
        O::TaskReturn { result, options } => {
            if let Some(v) = result {
                check_val(v, "task.return")?;
            }
            check_options(options, "task.return")?;
        }
        O::StreamNew(ty)
        | O::StreamDropReadable(ty)
        | O::StreamDropWritable(ty)
        | O::FutureNew(ty)
        | O::FutureDropReadable(ty)
        | O::FutureDropWritable(ty) => check_ty(ty, "stream/future op")?,
        O::StreamRead { ty, options }
        | O::StreamWrite { ty, options }
        | O::FutureRead { ty, options }
        | O::FutureWrite { ty, options } => {
            check_ty(ty, "stream/future read/write")?;
            check_options(options, "stream/future read/write")?;
        }
        O::StreamCancelRead { ty, .. }
        | O::StreamCancelWrite { ty, .. }
        | O::FutureCancelRead { ty, .. }
        | O::FutureCancelWrite { ty, .. } => check_ty(ty, "stream/future cancel")?,
        O::ErrorContextNew { options }
        | O::ErrorContextDebugMessage { options } => {
            check_options(options, "error-context canonical")?;
        }
        O::ThreadNewIndirect { func_ty, .. } => check_ty(func_ty, "thread.new_indirect")?,
        // No refs to check:
        O::ThreadAvailableParallelism
        | O::BackpressureInc
        | O::BackpressureDec
        | O::TaskCancel
        | O::ContextGet { .. }
        | O::ContextSet { .. }
        | O::ThreadYield { .. }
        | O::SubtaskDrop
        | O::SubtaskCancel { .. }
        | O::ErrorContextDrop
        | O::WaitableSetNew
        | O::WaitableSetWait { .. }
        | O::WaitableSetPoll { .. }
        | O::WaitableSetDrop
        | O::WaitableJoin
        | O::ThreadIndex
        | O::ThreadResumeLater
        | O::ThreadSuspend { .. }
        | O::ThreadSuspendThenResume { .. }
        | O::ThreadYieldThenResume { .. }
        | O::ThreadSuspendThenPromote { .. }
        | O::ThreadYieldThenPromote { .. } => {}
    }
    Ok(())
}
