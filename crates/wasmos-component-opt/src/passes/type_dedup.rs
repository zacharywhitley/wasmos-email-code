//! Component-type deduplication.
//!
//! Purpose:      §17.4 — merge structurally-equivalent component
//!               types into one canonical entry.
//! Safety:       SAFE. Function-type identity in the Component Model
//!               is structural, so equal shapes are interchangeable.
//!               Resource types must not be structurally merged (§9);
//!               the current IR doesn't yet model resource types, so
//!               that concern is handled by "no resource variants
//!               exist" — extend the exclusion list when they do.
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Fingerprint each ComponentType; first-seen wins.
//!               - Retain survivors; remap every reference.

use std::collections::HashMap;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{
    Alias, ArenaId, CanonicalOption, Component, ComponentFunc, ComponentType, ComponentTypeId,
    ComponentTypeRef, ComponentValType, CoreFunc, CoreInstance, PrimitiveValType, TypeBounds,
};

pub struct TypeDeduplication;

impl Pass for TypeDeduplication {
    fn name(&self) -> &'static str {
        "type-dedup"
    }
    fn description(&self) -> &'static str {
        "Merge structurally-equivalent component types (§17.4)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Compute fingerprints. To handle references between types,
        // we fingerprint iteratively: repeatedly re-fingerprint until
        // fingerprints stabilize (fixed point over the type graph).
        let n = c.component_types.len();
        if n == 0 {
            return Ok(PassResult::unchanged());
        }
        // Bail early when any pass-through or alias-slot component
        // type is present. Their encoded body bytes reference other
        // component types by binary index; if we renumber the arena,
        // those inner references become stale and the writer emits
        // an invalid component.
        //
        // Instance / Component types loosen this: the reader
        // recursively walks their bodies and sets
        // `has_outer_alias_refs = false` when NO nested
        // `alias outer` decl exists anywhere inside. Bodies that
        // pass that check reference only self-scope indices,
        // which the writer's structural per-decl emit path (also
        // landed via the `raw` byte capture) preserves under
        // compaction. Bodies that flag `has_outer_alias_refs` stay
        // opaque and block compaction the way they always have.
        //
        // Defined / Resource types stay opaque here too: Defined's
        // inner refs into the outer type arena would shift under
        // compaction (they're not walked by `remap_defined_refs`
        // consistently across every variant yet); Resource types
        // are nominal and never merged.
        let has_opaque = c.component_types.iter().any(|(_, t)| match t {
            ComponentType::PassThrough(_)
            | ComponentType::AliasSlot(_)
            | ComponentType::ImportSlot(_)
            | ComponentType::ExportSlot(_)
            | ComponentType::Defined(_)
            | ComponentType::Resource(_) => true,
            ComponentType::Instance(it) => it.blocks_compaction(),
            ComponentType::Component(ct) => ct.blocks_compaction(),
            ComponentType::Func(_) => false,
        });
        if has_opaque {
            let _ = ctx;
            return Ok(PassResult::unchanged());
        }
        let mut fps: Vec<String> = (0..n).map(|i| format!("t{i}")).collect();
        for _ in 0..8 {
            let mut new_fps: Vec<String> = Vec::with_capacity(n);
            for id in 0..n {
                let ty_id = ComponentTypeId(id as u32);
                let ty = &c.component_types[ty_id];
                new_fps.push(fingerprint_type(ty, &fps));
            }
            if new_fps == fps {
                break;
            }
            fps = new_fps;
        }

        let mut first_by_fp: HashMap<String, ComponentTypeId> = HashMap::new();
        let mut merge: HashMap<ComponentTypeId, ComponentTypeId> = HashMap::new();
        for id in c.component_types.ids() {
            let fp = &fps[id.index() as usize];
            match first_by_fp.get(fp) {
                Some(canonical) => {
                    merge.insert(id, *canonical);
                }
                None => {
                    first_by_fp.insert(fp.clone(), id);
                }
            }
        }
        if merge.is_empty() {
            return Ok(PassResult::unchanged());
        }
        let removed = merge.len();

        // Compact.
        let ct_remap = c
            .component_types
            .retain_remap(|id, _| !merge.contains_key(&id));

        let resolve = |id: ComponentTypeId| -> ComponentTypeId {
            let target = merge.get(&id).copied().unwrap_or(id);
            ct_remap[target.index() as usize]
                .expect("survivor type must remain after dedup")
        };

        // Remap references everywhere.
        c.component_types.transform(|_, ty| match ty {
            ComponentType::Func(mut ft) => {
                for p in ft.params.iter_mut() {
                    remap_val_type(&mut p.ty, &resolve);
                }
                if let Some(ref mut r) = ft.result {
                    remap_val_type(r, &resolve);
                }
                ComponentType::Func(ft)
            }
            // Pass-through types are opaque encoded bytes: the IR
            // cannot rewrite the inner index references embedded in
            // them. To stay correct, they never participate in
            // deduplication (see the fingerprint builder above) and
            // survive here unchanged. See the pass-through-alive
            // guard in `fingerprint_types` below.
            ComponentType::PassThrough(pt) => ComponentType::PassThrough(pt),
            // Alias slots are index-preserving placeholders; also
            // never merged.
            ComponentType::AliasSlot(aid) => ComponentType::AliasSlot(aid),
            ComponentType::ImportSlot(iid) => ComponentType::ImportSlot(iid),
            ComponentType::ExportSlot(eid) => ComponentType::ExportSlot(eid),
            // Resource has no IR-level refs to remap.
            other @ ComponentType::Resource(_) => other,
            // Instance/Component: recursively walk OuterAlias
            // `resolved_type_id` back-references — including
            // ones inside materialized nested Instance/Component
            // inner types — so merged targets follow to their
            // survivor at every nesting depth.
            ComponentType::Instance(mut it) => {
                remap_instance_type_refs(&mut it, &resolve);
                ComponentType::Instance(it)
            }
            ComponentType::Component(mut ct) => {
                remap_nested_component_type_refs(&mut ct, &resolve);
                ComponentType::Component(ct)
            }
            // Defined: walk each variant and remap structural
            // inner refs so cross-refs survive dedup.
            ComponentType::Defined(mut dt) => {
                remap_defined_refs(&mut dt, &resolve);
                ComponentType::Defined(dt)
            }
        });
        c.imports.transform(|_, mut imp| {
            imp.type_ref = remap_type_ref(imp.type_ref, &resolve);
            imp
        });
        c.component_funcs.transform(|_, cf| match cf {
            ComponentFunc::Lift(mut l) => {
                l.ty = resolve(l.ty);
                l.options = remap_options(l.options);
                ComponentFunc::Lift(l)
            }
            other => other,
        });
        for (_id, e) in c.exports.iter_mut() {
            if let Some(t) = e.ascribed_type.take() {
                e.ascribed_type = Some(remap_type_ref(t, &resolve));
            }
        }

        // The following arenas don't hold component-type refs but are listed
        // for the reader of this pass: aliases (only core-instance refs),
        // core instances (module + instance refs), core funcs (alias or lower).
        // None need remapping here.
        let _ = |_a: &Alias, _c: &CoreInstance, _cf: &CoreFunc| {};

        let notes = if ctx.explain {
            vec![format!("merged {removed} duplicate component type(s)")]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}

fn remap_val_type(t: &mut ComponentValType, resolve: &impl Fn(ComponentTypeId) -> ComponentTypeId) {
    if let ComponentValType::Ref(id) = t {
        *id = resolve(*id);
    }
}

/// Recursively remap OuterAlias `resolved_type_id` refs inside
/// an Instance-type body (including nested Instance/Component
/// inner types under Type sub-decls). Symmetric to
/// `dce::remap_instance_type_ct` but takes a resolver closure
/// instead of a Vec-shaped ct_remap.
fn remap_instance_type_refs(
    it: &mut crate::ir::InstanceType,
    resolve: &impl Fn(ComponentTypeId) -> ComponentTypeId,
) {
    for d in it.decls.iter_mut() {
        match d {
            crate::ir::InstanceDecl::OuterAlias {
                resolved_type_id: Some(id),
                ..
            } => {
                *id = resolve(*id);
            }
            crate::ir::InstanceDecl::Type { inner, .. } => match inner.as_deref_mut() {
                Some(crate::ir::InnerComponentType::Instance(nested_it)) => {
                    remap_instance_type_refs(nested_it, resolve);
                }
                Some(crate::ir::InnerComponentType::Component(nested_ct)) => {
                    remap_nested_component_type_refs(nested_ct, resolve);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Symmetric to `remap_instance_type_refs` for
/// `NestedComponentType`.
fn remap_nested_component_type_refs(
    ct: &mut crate::ir::NestedComponentType,
    resolve: &impl Fn(ComponentTypeId) -> ComponentTypeId,
) {
    for d in ct.decls.iter_mut() {
        match d {
            crate::ir::ComponentTypeDecl::OuterAlias {
                resolved_type_id: Some(id),
                ..
            } => {
                *id = resolve(*id);
            }
            crate::ir::ComponentTypeDecl::Type { inner, .. } => match inner.as_deref_mut() {
                Some(crate::ir::InnerComponentType::Instance(nested_it)) => {
                    remap_instance_type_refs(nested_it, resolve);
                }
                Some(crate::ir::InnerComponentType::Component(nested_ct)) => {
                    remap_nested_component_type_refs(nested_ct, resolve);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn remap_defined_refs(
    dt: &mut Box<crate::ir::DefinedType>,
    resolve: &impl Fn(ComponentTypeId) -> ComponentTypeId,
) {
    use crate::ir::DefinedType as D;
    match dt.as_mut() {
        D::Primitive(_) | D::Flags(_) | D::Enum(_) => {}
        D::Record(fs) => {
            for f in fs {
                remap_val_type(&mut f.ty, resolve);
            }
        }
        D::Variant(cs) => {
            for c in cs {
                if let Some(t) = c.ty.as_mut() {
                    remap_val_type(t, resolve);
                }
            }
        }
        D::List(t) | D::Option(t) => remap_val_type(t, resolve),
        D::Map(k, v) => {
            remap_val_type(k, resolve);
            remap_val_type(v, resolve);
        }
        D::FixedLengthList(t, _) => remap_val_type(t, resolve),
        D::Tuple(elems) => {
            for t in elems {
                remap_val_type(t, resolve);
            }
        }
        D::Result { ok, err } => {
            if let Some(t) = ok.as_mut() {
                remap_val_type(t, resolve);
            }
            if let Some(t) = err.as_mut() {
                remap_val_type(t, resolve);
            }
        }
        D::Own(ty) | D::Borrow(ty) => *ty = resolve(*ty),
        D::Stream(t) | D::Future(t) => {
            if let Some(t) = t.as_mut() {
                remap_val_type(t, resolve);
            }
        }
    }
}

fn remap_type_ref(
    r: ComponentTypeRef,
    resolve: &impl Fn(ComponentTypeId) -> ComponentTypeId,
) -> ComponentTypeRef {
    match r {
        ComponentTypeRef::Module(id) => ComponentTypeRef::Module(id),
        ComponentTypeRef::Func(id) => ComponentTypeRef::Func(resolve(id)),
        ComponentTypeRef::Value(mut v) => {
            remap_val_type(&mut v, resolve);
            ComponentTypeRef::Value(v)
        }
        ComponentTypeRef::Type(TypeBounds::Eq(id)) => {
            ComponentTypeRef::Type(TypeBounds::Eq(resolve(id)))
        }
        ComponentTypeRef::Type(TypeBounds::SubResource) => {
            ComponentTypeRef::Type(TypeBounds::SubResource)
        }
        ComponentTypeRef::Instance(id) => ComponentTypeRef::Instance(resolve(id)),
        ComponentTypeRef::Component(id) => ComponentTypeRef::Component(resolve(id)),
    }
}

fn remap_options(options: Vec<CanonicalOption>) -> Vec<CanonicalOption> {
    // No component-type refs in canonical options currently — CoreType
    // carries a raw index that we don't touch.
    options
}

fn fingerprint_type(ty: &ComponentType, per_type_fps: &[String]) -> String {
    let mut out = String::new();
    match ty {
        ComponentType::Func(ft) => {
            out.push_str("func[");
            for (i, p) in ft.params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&p.name);
                out.push(':');
                fp_val(&mut out, &p.ty, per_type_fps);
            }
            out.push_str("]->");
            match &ft.result {
                Some(r) => fp_val(&mut out, r, per_type_fps),
                None => out.push_str("()"),
            }
        }
        // Pass-through types get a unique fingerprint per IR-arena
        // position so they never merge with anything — the byte
        // payload is opaque here and we can't safely dedupe it.
        // §17.4 also forbids merging resources; the same policy
        // covers those.
        ComponentType::PassThrough(pt) => {
            out.push_str("passthrough[");
            out.push_str(match pt.kind {
                crate::ir::PassThroughKind::Defined => "defined",
                crate::ir::PassThroughKind::Instance => "instance",
                crate::ir::PassThroughKind::Component => "component",
                crate::ir::PassThroughKind::Resource => "resource",
            });
            out.push_str("::");
            out.push_str(&format!("len{}", pt.encoded.len()));
            out.push_str("::");
            // Hash-slot placeholder: use the raw payload so byte-
            // identical entries could in principle merge, but the
            // encoded bytes carry index refs so this is only safe
            // within an isolated pass. We keep it disabled by
            // making the fingerprint index-unique instead — see
            // `fingerprint_types` fp_val handling for the
            // passthrough-alive guard.
            out.push_str(&format!("{:p}", pt as *const _));
            out.push(']');
        }
        ComponentType::AliasSlot(aid) => {
            // Never dedup alias slots — the alias identity carries
            // semantic meaning at the reader's binary index space
            // level. Unique per arena position.
            out.push_str(&format!("aliasslot[a{}]", aid.index()));
        }
        ComponentType::ImportSlot(iid) => {
            // Never dedup import slots — the import identity is
            // observable (name + kind); unique per arena position.
            out.push_str(&format!("importslot[i{}]", iid.index()));
        }
        ComponentType::ExportSlot(eid) => {
            // Never dedup export slots — same reasoning.
            out.push_str(&format!("exportslot[e{}]", eid.index()));
        }
        // Instance types: fingerprint via the structural decl
        // list, which ignores outer-alias raw indices — those
        // differ across scopes for the same WIT interface. Every
        // other bit (decl variant, kinds, counts, export
        // names, local target indices) is stable.
        ComponentType::Instance(it) => {
            out.push_str("instance[");
            fingerprint_instance_decls(&mut out, &it.decls);
            out.push(']');
        }
        // Structural defined types: fingerprint by walking the
        // decomposed variants + inner ComponentValType refs.
        // Refs resolve through per_type_fps so cross-references
        // between deduped types stay coherent.
        ComponentType::Defined(dt) => {
            out.push_str("defined[");
            fingerprint_defined(&mut out, dt, per_type_fps);
            out.push(']');
        }
        // Resource types are NOMINAL: every entry is a distinct
        // identity. Use the ResourceType allocation pointer as a
        // unique tag so no two entries share a fingerprint.
        // §17.4/§9.
        ComponentType::Resource(r) => {
            out.push_str(&format!("resource[nominal:{:p}]", r as *const _));
        }
        // Component types: fingerprint via the structural decl
        // list (analogous to Instance types).
        ComponentType::Component(ct) => {
            out.push_str("component[imports=");
            for (i, imp) in ct.imports.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&imp.name);
                out.push(':');
                out.push_str(&format!("{:?}", imp.kind));
            }
            out.push_str(";exports=");
            for (i, e) in ct.exports.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&e.name);
                out.push(':');
                out.push_str(&format!("{:?}", e.kind));
            }
            out.push(']');
        }
    }
    out
}

/// Structural fingerprint over an instance-type body's decl
/// list. Deliberately IGNORES the raw `index` on outer aliases
/// and the raw `instance_index` on instance-export aliases —
/// those values differ across scopes even for structurally-
/// identical WIT interfaces. Everything else is verbatim.
fn fingerprint_instance_decls(out: &mut String, decls: &[crate::ir::InstanceDecl]) {
    use crate::ir::InstanceDecl as D;
    for (i, d) in decls.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        match d {
            D::CoreType { body_hash, .. } => {
                out.push_str(&format!("coretype:{body_hash:x}"));
            }
            D::Type {
                body_hash,
                is_resource,
                inner,
                ..
            } => {
                // Prefer the structural `inner` fingerprint
                // when present — it survives across wasmparser
                // Debug-output changes and correctly distinguishes
                // Func vs Defined vs Resource shapes that could
                // coincidentally share a body_hash. Fall back to
                // body_hash when the reader marked the decl
                // `RecursiveOpaque` or left `inner` as `None`.
                match inner.as_deref() {
                    Some(crate::ir::InnerComponentType::Func(ft)) => {
                        out.push_str(&format!(
                            "type:func:params={}:sub={}",
                            ft.params.len(),
                            *is_resource as u8,
                        ));
                    }
                    Some(crate::ir::InnerComponentType::Defined(dt)) => {
                        out.push_str("type:defined[");
                        fingerprint_inner_defined(out, dt);
                        out.push(']');
                    }
                    Some(crate::ir::InnerComponentType::Resource(_)) => {
                        // Resource has NOMINAL identity even
                        // inside inner scope; use body_hash so
                        // two nominally-distinct-but-structurally-
                        // equal resource decls don't collide.
                        out.push_str(&format!("type:resource:{body_hash:x}"));
                    }
                    Some(crate::ir::InnerComponentType::Instance(it)) => {
                        // Nested Instance body — tag with decl
                        // count + outer-alias flag + body_hash
                        // fallback. Full recursive fingerprint is
                        // a future refinement; today's shape
                        // matches the RecursiveOpaque tier plus
                        // extra structural signals.
                        out.push_str(&format!(
                            "type:instance:decls={}:oar={}:{body_hash:x}",
                            it.decls.len(),
                            it.has_outer_alias_refs as u8,
                        ));
                    }
                    Some(crate::ir::InnerComponentType::Component(ct)) => {
                        out.push_str(&format!(
                            "type:component:decls={}:imports={}:oar={}:{body_hash:x}",
                            ct.decls.len(),
                            ct.imports.len(),
                            ct.has_outer_alias_refs as u8,
                        ));
                    }
                    Some(crate::ir::InnerComponentType::RecursiveOpaque)
                    | None => {
                        out.push_str(&format!("type:{body_hash:x}"));
                    }
                }
            }
            D::OuterAlias { kind, count, .. } => {
                out.push_str(&format!("outer:{kind:?}:count={count}"));
            }
            D::InstanceExportAlias {
                kind,
                instance_index: _,
                name,
            } => {
                out.push_str(&format!("iea:{kind:?}:{name}"));
            }
            D::Export {
                name,
                kind,
                local_target,
                type_bounds_sub_resource,
            } => {
                out.push_str(&format!(
                    "export:{name}:{kind:?}:local={local_target}:sub={}",
                    *type_bounds_sub_resource as u8
                ));
            }
        }
    }
}

/// Cheap non-cryptographic byte fingerprint. FxHash-style rolling
/// hash — good enough for equivalence checks inside a single pass.

/// Fingerprint an `InnerComponentType::Defined` payload. Simpler
/// than the top-level `fingerprint_defined` — inner refs use IR
/// ComponentTypeIds routed through the enclosing body's local-
/// type-map to outer arena slots, so we can just write the raw
/// id.index() rather than looking up per_type_fps (which would
/// be a fingerprint we don't have here since inner types don't
/// participate in the top-level fingerprint iteration).
fn fingerprint_inner_defined(out: &mut String, dt: &crate::ir::DefinedType) {
    use crate::ir::DefinedType as D;
    match dt {
        D::Primitive(p) => {
            out.push_str("prim:");
            out.push_str(match p {
                PrimitiveValType::Bool => "bool",
                PrimitiveValType::S8 => "s8",
                PrimitiveValType::U8 => "u8",
                PrimitiveValType::S16 => "s16",
                PrimitiveValType::U16 => "u16",
                PrimitiveValType::S32 => "s32",
                PrimitiveValType::U32 => "u32",
                PrimitiveValType::S64 => "s64",
                PrimitiveValType::U64 => "u64",
                PrimitiveValType::F32 => "f32",
                PrimitiveValType::F64 => "f64",
                PrimitiveValType::Char => "char",
                PrimitiveValType::String => "string",
                PrimitiveValType::ErrorContext => "errctx",
            });
        }
        D::Record(fs) => {
            out.push_str("record[");
            for (i, f) in fs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&f.name);
                out.push(':');
                fp_val_inner(out, &f.ty);
            }
            out.push(']');
        }
        D::Variant(cs) => {
            out.push_str("variant[");
            for (i, c) in cs.iter().enumerate() {
                if i > 0 {
                    out.push('|');
                }
                out.push_str(&c.name);
                if let Some(t) = &c.ty {
                    out.push(':');
                    fp_val_inner(out, t);
                }
            }
            out.push(']');
        }
        D::List(t) => {
            out.push_str("list:");
            fp_val_inner(out, t);
        }
        D::Map(k, v) => {
            out.push_str("map[");
            fp_val_inner(out, k);
            out.push(',');
            fp_val_inner(out, v);
            out.push(']');
        }
        D::FixedLengthList(t, n) => {
            out.push_str(&format!("fll[{n},"));
            fp_val_inner(out, t);
            out.push(']');
        }
        D::Tuple(elems) => {
            out.push_str("tuple[");
            for (i, t) in elems.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                fp_val_inner(out, t);
            }
            out.push(']');
        }
        D::Flags(names) => {
            out.push_str("flags[");
            out.push_str(&names.join(","));
            out.push(']');
        }
        D::Enum(cases) => {
            out.push_str("enum[");
            out.push_str(&cases.join(","));
            out.push(']');
        }
        D::Option(t) => {
            out.push_str("option:");
            fp_val_inner(out, t);
        }
        D::Result { ok, err } => {
            out.push_str("result[ok=");
            if let Some(t) = ok {
                fp_val_inner(out, t);
            } else {
                out.push('_');
            }
            out.push_str(",err=");
            if let Some(t) = err {
                fp_val_inner(out, t);
            } else {
                out.push('_');
            }
            out.push(']');
        }
        D::Own(id) => out.push_str(&format!("own:t{}", id.index())),
        D::Borrow(id) => out.push_str(&format!("borrow:t{}", id.index())),
        D::Stream(t) => {
            out.push_str("stream:");
            if let Some(t) = t {
                fp_val_inner(out, t);
            } else {
                out.push('_');
            }
        }
        D::Future(t) => {
            out.push_str("future:");
            if let Some(t) = t {
                fp_val_inner(out, t);
            } else {
                out.push('_');
            }
        }
    }
}

fn fp_val_inner(out: &mut String, v: &crate::ir::ComponentValType) {
    use crate::ir::ComponentValType as V;
    match v {
        V::Primitive(p) => out.push_str(&format!("p:{p:?}")),
        V::Ref(id) => out.push_str(&format!("r:t{}", id.index())),
        V::LocalRef(n) => out.push_str(&format!("l:{n}")),
    }
}

fn fingerprint_defined(out: &mut String, dt: &crate::ir::DefinedType, per_type_fps: &[String]) {
    use crate::ir::DefinedType as D;
    match dt {
        D::Primitive(p) => {
            out.push_str("prim:");
            out.push_str(match p {
                PrimitiveValType::Bool => "bool",
                PrimitiveValType::S8 => "s8",
                PrimitiveValType::U8 => "u8",
                PrimitiveValType::S16 => "s16",
                PrimitiveValType::U16 => "u16",
                PrimitiveValType::S32 => "s32",
                PrimitiveValType::U32 => "u32",
                PrimitiveValType::S64 => "s64",
                PrimitiveValType::U64 => "u64",
                PrimitiveValType::F32 => "f32",
                PrimitiveValType::F64 => "f64",
                PrimitiveValType::Char => "char",
                PrimitiveValType::String => "string",
                PrimitiveValType::ErrorContext => "errctx",
            });
        }
        D::Record(fs) => {
            out.push_str("record[");
            for (i, f) in fs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&f.name);
                out.push(':');
                fp_val(out, &f.ty, per_type_fps);
            }
            out.push(']');
        }
        D::Variant(cs) => {
            out.push_str("variant[");
            for (i, c) in cs.iter().enumerate() {
                if i > 0 {
                    out.push('|');
                }
                out.push_str(&c.name);
                if let Some(t) = &c.ty {
                    out.push(':');
                    fp_val(out, t, per_type_fps);
                }
            }
            out.push(']');
        }
        D::List(t) => {
            out.push_str("list:");
            fp_val(out, t, per_type_fps);
        }
        D::Map(k, v) => {
            out.push_str("map[");
            fp_val(out, k, per_type_fps);
            out.push(',');
            fp_val(out, v, per_type_fps);
            out.push(']');
        }
        D::FixedLengthList(t, n) => {
            out.push_str(&format!("fll[{n},"));
            fp_val(out, t, per_type_fps);
            out.push(']');
        }
        D::Tuple(elems) => {
            out.push_str("tuple[");
            for (i, t) in elems.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                fp_val(out, t, per_type_fps);
            }
            out.push(']');
        }
        D::Flags(names) => {
            out.push_str("flags[");
            out.push_str(&names.join(","));
            out.push(']');
        }
        D::Enum(cs) => {
            out.push_str("enum[");
            out.push_str(&cs.join("|"));
            out.push(']');
        }
        D::Option(t) => {
            out.push_str("option:");
            fp_val(out, t, per_type_fps);
        }
        D::Result { ok, err } => {
            out.push_str("result[ok:");
            match ok {
                Some(t) => fp_val(out, t, per_type_fps),
                None => out.push_str("()"),
            }
            out.push_str(",err:");
            match err {
                Some(t) => fp_val(out, t, per_type_fps),
                None => out.push_str("()"),
            }
            out.push(']');
        }
        D::Own(ty) => {
            out.push_str("own(");
            out.push_str(
                per_type_fps
                    .get(ty.index() as usize)
                    .map(String::as_str)
                    .unwrap_or("?"),
            );
            out.push(')');
        }
        D::Borrow(ty) => {
            out.push_str("borrow(");
            out.push_str(
                per_type_fps
                    .get(ty.index() as usize)
                    .map(String::as_str)
                    .unwrap_or("?"),
            );
            out.push(')');
        }
        D::Stream(t) => {
            out.push_str("stream:");
            match t {
                Some(t) => fp_val(out, t, per_type_fps),
                None => out.push_str("()"),
            }
        }
        D::Future(t) => {
            out.push_str("future:");
            match t {
                Some(t) => fp_val(out, t, per_type_fps),
                None => out.push_str("()"),
            }
        }
    }
}

fn fp_val(out: &mut String, t: &ComponentValType, per_type_fps: &[String]) {
    match t {
        ComponentValType::Primitive(p) => {
            out.push_str(match p {
                PrimitiveValType::Bool => "bool",
                PrimitiveValType::S8 => "s8",
                PrimitiveValType::U8 => "u8",
                PrimitiveValType::S16 => "s16",
                PrimitiveValType::U16 => "u16",
                PrimitiveValType::S32 => "s32",
                PrimitiveValType::U32 => "u32",
                PrimitiveValType::S64 => "s64",
                PrimitiveValType::U64 => "u64",
                PrimitiveValType::F32 => "f32",
                PrimitiveValType::F64 => "f64",
                PrimitiveValType::Char => "char",
                PrimitiveValType::String => "string",
                PrimitiveValType::ErrorContext => "errctx",
            });
        }
        ComponentValType::Ref(id) => {
            out.push_str("ref(");
            out.push_str(
                per_type_fps
                    .get(id.index() as usize)
                    .map(String::as_str)
                    .unwrap_or("?"),
            );
            out.push(')');
        }
        ComponentValType::LocalRef(n) => {
            // Stable, position-based tag — two bodies with the
            // same sibling-slot pattern hash the same.
            out.push_str(&format!("local{n}"));
        }
    }
}
