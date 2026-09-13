//! Same-scope structural type-dedup via outer-alias-count-0 slots.
//!
//! Purpose:      Merge structurally-identical `ComponentType::Instance`
//!               and `ComponentType::Defined` entries within the same
//!               component when arena compaction is not safe (i.e.
//!               when opaque body-bytes-carrying variants exist).
//!               Duplicates get replaced with an outer alias
//!               (count=0) referencing the survivor, preserving every
//!               binary type-space slot.
//! Safety:       SAFE. Instance / Defined type identity is
//!               structural per Component Model §17.4; two entries
//!               with the same fingerprint interchange freely. The
//!               rewrite keeps every existing binary-index-space
//!               position valid: the duplicate's slot survives, now
//!               holding an outer alias that resolves to the
//!               survivor's slot. Resources are nominal and never
//!               merged.
//! Preconditions:
//!               - Component was parsed by our reader (i.e.
//!                 `section_order` is populated). Without
//!                 section_order the binary-index calculus doesn't
//!                 hold.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{
    Alias, ArenaId, Component, ComponentType, ComponentTypeId, InstanceType, OuterAliasKind,
    SectionItem,
};

pub struct TypeDedupByAlias;

impl Pass for TypeDedupByAlias {
    fn name(&self) -> &'static str {
        "type-dedup-by-alias"
    }
    fn description(&self) -> &'static str {
        "Same-scope structural type-dedup via outer-alias-count-0 slots (§17.4)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, _ctx: &mut PassContext) -> Result<PassResult> {
        if c.section_order.is_empty() {
            // Binary-index bookkeeping only holds when the reader
            // populated section_order.
            return Ok(PassResult::unchanged());
        }
        if c.component_types.is_empty() {
            return Ok(PassResult::unchanged());
        }

        // First pass: build the ComponentTypeId → binary index
        // map by consuming the ir helper. Doing it here rather
        // than open-coding the section_order walk keeps the
        // Type-kind-import/export-counting rule in one place —
        // that rule got miscounted historically in this pass +
        // CrossComponentDedup (see `walk_type_space_slots`
        // docs).
        //
        // Order matters: the survivor MUST come before the
        // duplicate in binary order so `alias outer 0 <idx>` is
        // resolvable at the duplicate's emission point.
        let mut ty_binary_idx: Vec<Option<u32>> =
            vec![None; c.component_types.len()];
        for slot in crate::ir::walk_type_space_slots(c) {
            if let crate::ir::TypeSpaceSource::ComponentType(id) = slot.source {
                let idx = id.index() as usize;
                if idx < ty_binary_idx.len() {
                    ty_binary_idx[idx] = Some(slot.binary_index);
                }
            }
        }

        // Second pass: group by fingerprint. Track the first-seen
        // entry as the survivor.
        use std::collections::HashMap;
        let mut first_by_fp: HashMap<String, (ComponentTypeId, u32)> = HashMap::new();
        let mut merges: Vec<(ComponentTypeId, u32)> = Vec::new(); // (dup_id, survivor_binary_idx)

        for item in &c.section_order {
            let SectionItem::ComponentType(id) = *item else {
                continue;
            };
            let idx = id.index() as usize;
            let Some(binary_idx) = ty_binary_idx.get(idx).and_then(|x| *x) else {
                continue;
            };
            let Some(ty) = c.component_types.get(id) else {
                continue;
            };
            let fp = match ty {
                ComponentType::Instance(it) => Some(fingerprint_instance(it)),
                ComponentType::Defined(dt) => Some(fingerprint_defined(dt)),
                // Func types are handled by the regular compaction
                // path in TypeDeduplication; skip.
                // Resource is nominal; never merge.
                // AliasSlot is already an alias; nothing to do.
                // PassThrough (only Component-type entries today)
                // has no structural fingerprint we can trust.
                _ => None,
            };
            let Some(fp) = fp else { continue };
            match first_by_fp.get(&fp) {
                None => {
                    first_by_fp.insert(fp, (id, binary_idx));
                }
                Some(&(_survivor_id, survivor_binary_idx)) => {
                    merges.push((id, survivor_binary_idx));
                }
            }
        }

        if merges.is_empty() {
            return Ok(PassResult::unchanged());
        }

        // Third pass: rewrite each duplicate as an outer-alias-count-0
        // slot pointing at the survivor's binary index.
        let count_merged = merges.len();
        for (dup_id, survivor_binary_idx) in &merges {
            let alias_id = c.aliases.push(Alias::Outer {
                kind: OuterAliasKind::Type,
                count: 0,
                index: *survivor_binary_idx,
            });
            // Mark this alias sticky: it exists to PRESERVE the
            // duplicate's type-space slot, not because anything
            // else references it. Without this marker, a later
            // DCE pass with aliases un-opaque would drop it and
            // shift every downstream binary type-space position.
            c.sticky_aliases.insert(alias_id);
            if let Some(slot) = c.component_types.get_mut(*dup_id) {
                *slot = ComponentType::AliasSlot(alias_id);
            }
            // Section_order: swap the ComponentType(dup_id) entry
            // for an Alias(new_alias_id) entry at the same
            // position. This is what makes the outer alias emit
            // at the exact binary type-space slot the duplicate
            // used to occupy.
            for item in c.section_order.iter_mut() {
                if let SectionItem::ComponentType(existing) = item {
                    if *existing == *dup_id {
                        *item = SectionItem::Alias(alias_id);
                        break;
                    }
                }
            }
        }

        Ok(PassResult::changed(PassStats {
            removed_entities: count_merged,
            notes: vec![format!(
                "merged {count_merged} duplicate structural component type(s) into \
                 outer-alias-count-0 slots"
            )],
        }))
    }
}

fn fingerprint_instance(it: &InstanceType) -> String {
    let mut s = String::from("instance[");
    fingerprint_instance_decls(&mut s, &it.decls);
    s.push(']');
    s
}

fn fingerprint_instance_decls(out: &mut String, decls: &[crate::ir::InstanceDecl]) {
    use crate::ir::InstanceDecl as D;
    for (i, d) in decls.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        match d {
            D::CoreType { body_hash, .. } => out.push_str(&format!("coretype:{body_hash:x}")),
            D::Type {
                body_hash,
                is_resource,
                inner,
                ..
            } => {
                // Consume the recursive-decomposition substrate:
                // structural `inner` gives more precise
                // fingerprints than the FNV-1a over wasmparser
                // Debug output, and doesn't drift across
                // wasmparser versions. Falls back to body_hash
                // when the reader marked the decl opaque.
                match inner.as_deref() {
                    Some(crate::ir::InnerComponentType::Func(ft)) => {
                        out.push_str(&format!(
                            "type:func:params={}:sub={}",
                            ft.params.len(),
                            *is_resource as u8,
                        ));
                    }
                    Some(crate::ir::InnerComponentType::Defined(_)) => {
                        // The defined-type payload compares by
                        // its serde representation via body_hash;
                        // tag the kind so it never collides with
                        // Func / Resource shapes.
                        out.push_str(&format!("type:defined:{body_hash:x}"));
                    }
                    Some(crate::ir::InnerComponentType::Resource(_)) => {
                        out.push_str(&format!("type:resource:{body_hash:x}"));
                    }
                    Some(crate::ir::InnerComponentType::Instance(it)) => {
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
            } => out.push_str(&format!("iea:{kind:?}:{name}")),
            D::Export {
                name,
                kind,
                local_target,
                type_bounds_sub_resource,
            } => out.push_str(&format!(
                "export:{name}:{kind:?}:local={local_target}:sub={}",
                *type_bounds_sub_resource as u8
            )),
        }
    }
}

fn fingerprint_defined(dt: &crate::ir::DefinedType) -> String {
    let mut s = String::from("defined:");
    fingerprint_defined_inner(&mut s, dt);
    s
}

fn fingerprint_defined_inner(s: &mut String, dt: &crate::ir::DefinedType) {
    use crate::ir::DefinedType as D;
    match dt {
        D::Primitive(p) => {
            s.push_str("prim:");
            s.push_str(&format!("{p:?}"));
        }
        D::Record(fs) => {
            s.push_str("record[");
            for (i, f) in fs.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&f.name);
                s.push(':');
                fp_val(s, &f.ty);
            }
            s.push(']');
        }
        D::Variant(cs) => {
            s.push_str("variant[");
            for (i, c) in cs.iter().enumerate() {
                if i > 0 {
                    s.push('|');
                }
                s.push_str(&c.name);
                if let Some(t) = &c.ty {
                    s.push(':');
                    fp_val(s, t);
                }
            }
            s.push(']');
        }
        D::List(t) => {
            s.push_str("list:");
            fp_val(s, t);
        }
        D::Map(k, v) => {
            s.push_str("map[");
            fp_val(s, k);
            s.push(',');
            fp_val(s, v);
            s.push(']');
        }
        D::FixedLengthList(t, n) => {
            s.push_str(&format!("fll[{n},"));
            fp_val(s, t);
            s.push(']');
        }
        D::Tuple(elems) => {
            s.push_str("tuple[");
            for (i, t) in elems.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                fp_val(s, t);
            }
            s.push(']');
        }
        D::Flags(names) => {
            s.push_str("flags[");
            s.push_str(&names.join(","));
            s.push(']');
        }
        D::Enum(cs) => {
            s.push_str("enum[");
            s.push_str(&cs.join("|"));
            s.push(']');
        }
        D::Option(t) => {
            s.push_str("option:");
            fp_val(s, t);
        }
        D::Result { ok, err } => {
            s.push_str("result[ok:");
            match ok {
                Some(t) => fp_val(s, t),
                None => s.push_str("()"),
            }
            s.push_str(",err:");
            match err {
                Some(t) => fp_val(s, t),
                None => s.push_str("()"),
            }
            s.push(']');
        }
        D::Own(ty) => s.push_str(&format!("own(ct{})", ty.index())),
        D::Borrow(ty) => s.push_str(&format!("borrow(ct{})", ty.index())),
        D::Stream(t) => {
            s.push_str("stream:");
            match t {
                Some(t) => fp_val(s, t),
                None => s.push_str("()"),
            }
        }
        D::Future(t) => {
            s.push_str("future:");
            match t {
                Some(t) => fp_val(s, t),
                None => s.push_str("()"),
            }
        }
    }
}

fn fp_val(s: &mut String, t: &crate::ir::ComponentValType) {
    match t {
        crate::ir::ComponentValType::Primitive(p) => s.push_str(&format!("{p:?}")),
        crate::ir::ComponentValType::Ref(id) => s.push_str(&format!("ct{}", id.index())),
        crate::ir::ComponentValType::LocalRef(n) => s.push_str(&format!("local{n}")),
    }
}

