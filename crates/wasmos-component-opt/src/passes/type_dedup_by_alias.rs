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

        // First pass: walk section_order in order, tracking the
        // binary type-space slot each ComponentType / AliasSlot
        // section entry produces. Along the way, compute a
        // fingerprint per structurally-dedup-eligible entry and
        // record the survivor's binary index for each fingerprint.
        //
        // Order matters: the survivor MUST come before the
        // duplicate in binary order so `alias outer 0 <idx>` is
        // resolvable at the duplicate's emission point.
        let mut ty_binary_idx: Vec<Option<u32>> =
            vec![None; c.component_types.len()];
        let mut running_ty_idx: u32 = 0;
        for item in &c.section_order {
            match *item {
                SectionItem::ComponentType(id) => {
                    ty_binary_idx[id.index() as usize] = Some(running_ty_idx);
                    running_ty_idx += 1;
                }
                SectionItem::Alias(id) => {
                    if let Some(a) = c.aliases.get(id) {
                        if produces_type_slot(a) {
                            running_ty_idx += 1;
                        }
                    }
                }
                _ => {}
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
            let Some(binary_idx) = ty_binary_idx[id.index() as usize] else {
                continue;
            };
            let Some(ty) = c.component_types.get(id) else {
                continue;
            };
            let fp = match ty {
                ComponentType::Instance(it) => Some(fingerprint_instance(it)),
                ComponentType::Defined(dt) => Some(format!(
                    "defined:{:?}:{}",
                    dt.shape,
                    hash_bytes(&dt.body)
                )),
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

fn produces_type_slot(a: &Alias) -> bool {
    match a {
        Alias::CoreInstanceExport { .. } => false,
        Alias::InstanceExport { kind, .. } => matches!(
            kind,
            crate::ir::ComponentExternKind::Type
        ),
        Alias::Outer { kind, .. } => matches!(kind, OuterAliasKind::Type),
    }
}

fn fingerprint_instance(it: &InstanceType) -> String {
    let mut s = String::from("instance:exports=");
    for (i, e) in it.exports.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&e.name);
        s.push(':');
        s.push_str(match e.kind {
            crate::ir::ComponentExternKind::Module => "module",
            crate::ir::ComponentExternKind::Func => "func",
            crate::ir::ComponentExternKind::Value => "value",
            crate::ir::ComponentExternKind::Type => "type",
            crate::ir::ComponentExternKind::Instance => "instance",
            crate::ir::ComponentExternKind::Component => "component",
        });
    }
    s.push_str(";body=");
    s.push_str(&hash_bytes(&it.body));
    s
}

fn hash_bytes(b: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
