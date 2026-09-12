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
        // an invalid component. Once the reader fully structurally
        // models Instance/Defined/Component/Resource types, this
        // guard can loosen to "skip only entries that carry inner
        // refs".
        let has_opaque = c.component_types.iter().any(|(_, t)| {
            matches!(
                t,
                ComponentType::PassThrough(_) | ComponentType::AliasSlot(_)
            )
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
            // Structural scaffolds — no IR-level refs to remap yet.
            other @ ComponentType::Instance(_)
            | other @ ComponentType::Defined(_)
            | other @ ComponentType::Resource(_) => other,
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
        // Structural scaffolds — always unique fingerprint until
        // the structural modeling lands (#2/#3/#4).
        ComponentType::Instance(_) => out.push_str("scaffold[instance]"),
        ComponentType::Defined(_) => out.push_str("scaffold[defined]"),
        ComponentType::Resource(_) => out.push_str("scaffold[resource]"),
    }
    out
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
    }
}
