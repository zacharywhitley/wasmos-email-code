//! Cross-component instance-type deduplication (follow-on #6).
//!
//! Purpose:      Hoist structurally-identical instance types out of
//!               every nested subcomponent into a single definition
//!               at the enclosing scope, rewriting inner references
//!               through outer aliases.
//!
//! Algorithm:
//!   1. Fingerprint every `ComponentType::Instance` in the outer IR
//!      by `(exports, body-hash)` and record its binary type-space
//!      index. Binary indices are read straight from `section_order`
//!      (types share their index space with alias-produced type
//!      slots, so we count ComponentType + AliasSlot section items).
//!   2. For each nested subcomponent:
//!        a. Parse its bytes into an inner IR.
//!        b. Fingerprint every `ComponentType::Instance` in that
//!           inner IR by the same key.
//!        c. If a fingerprint matches an outer entry, splice a
//!           new `Alias::Outer { kind: Type, count: 1, index: outer_idx }`
//!           into the inner IR at the section position previously
//!           held by the instance-type entry, and replace the type
//!           entry with `ComponentType::AliasSlot(new_alias_id)`.
//!           The inner binary type-space index for that slot stays
//!           the same, so no other IR reference needs rewriting.
//!        d. Re-emit the inner IR to bytes and overwrite the
//!           nested component's payload.
//!
//! Safety: SAFE. Instance-type identity is structural per the
//!         Component Model spec (§17.4): same shape ↔ same type.
//!         The rewrite preserves every binary index the outer or
//!         the inner component depends on.

use std::collections::HashMap;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{
    Alias, ArenaId, Component, ComponentType, ComponentTypeId, InstanceType, NestedComponent,
    OuterAliasKind, SectionItem,
};

pub struct CrossComponentDedup;

impl Pass for CrossComponentDedup {
    fn name(&self) -> &'static str {
        "cross-component-dedup"
    }
    fn description(&self) -> &'static str {
        "Merge structurally-identical instance types across nested components (§26; #6)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, _ctx: &mut PassContext) -> Result<PassResult> {
        // Fingerprint outer's instance types + record their binary
        // component-type index. Empty outer table → nothing to
        // hoist against.
        let outer_fps = outer_instance_fingerprints(c);
        if outer_fps.is_empty() {
            return Ok(PassResult::unchanged());
        }
        if c.nested_components.is_empty() {
            return Ok(PassResult::unchanged());
        }

        let mut rewritten_subcomponents: usize = 0;
        let mut hoisted_instance_types: usize = 0;
        let mut new_nested_bytes: Vec<(usize, Vec<u8>)> = Vec::new();

        // Snapshot iterable ids to avoid holding a borrow while we
        // read the bytes. The arena's insertion order fixes the
        // iteration order deterministically.
        let nested_ids: Vec<crate::ir::NestedComponentId> =
            c.nested_components.ids().collect();

        for nested_id in nested_ids {
            let bytes = &c.nested_components[nested_id].bytes;

            // Parsing may fail on constructs the reader does not
            // model yet — silently keep the original bytes when it
            // does, so this pass never causes a regression.
            let mut inner = match crate::reader::parse(bytes) {
                Ok(ir) => ir,
                Err(_) => continue,
            };

            // Only safe to rewrite when the inner IR knows its
            // source section order: without it the writer emits
            // per-arena and the type-space position produced by an
            // outer alias would not match the original instance
            // type's index.
            if inner.section_order.is_empty() {
                continue;
            }

            let matches = matches_for_inner(&inner, &outer_fps);
            if matches.is_empty() {
                continue;
            }

            let this_hoist = matches.len();
            rewrite_inner_matches(&mut inner, matches);
            hoisted_instance_types += this_hoist;

            let new_bytes = match crate::writer::encode(&inner) {
                Ok(b) => b,
                // If re-encoding fails, drop the modification and
                // keep original bytes.
                Err(_) => continue,
            };
            new_nested_bytes.push((nested_id.index() as usize, new_bytes));
            rewritten_subcomponents += 1;
        }

        if new_nested_bytes.is_empty() {
            return Ok(PassResult::unchanged());
        }

        for (idx, bytes) in new_nested_bytes {
            if let Some(nc) = c.nested_components.get_mut(
                crate::ir::NestedComponentId(idx as u32),
            ) {
                *nc = NestedComponent { bytes };
            }
        }

        Ok(PassResult::changed(PassStats {
            removed_entities: hoisted_instance_types,
            notes: vec![format!(
                "hoisted {hoisted_instance_types} instance type(s) across \
                 {rewritten_subcomponents} nested subcomponent(s) into the \
                 enclosing scope"
            )],
        }))
    }
}

/// Fingerprint every structural `ComponentType::Instance` in the
/// outer IR, mapped to its binary type-space index.
///
/// Binary type-space indices are read from `section_order`: types
/// share their index space with alias-produced type slots
/// (`ComponentType::AliasSlot`) which surface in the type space via
/// the corresponding `Alias` section entry, and with instance-
/// export/outer type aliases that also populate that index space.
/// We walk the ordered items and increment a running counter every
/// time a type-space slot is produced.
fn outer_instance_fingerprints(c: &Component) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    // No section_order → outer wasn't produced by our reader in
    // section-order mode. Fall back to arena order for the binary
    // type index — the per-arena writer emits types first.
    if c.section_order.is_empty() {
        let mut idx: u32 = 0;
        for (id, ty) in c.component_types.iter() {
            if let ComponentType::Instance(it) = ty {
                let fp = fingerprint_instance(it);
                out.entry(fp).or_insert(idx);
            }
            let _ = id;
            idx += 1;
        }
        return out;
    }

    let mut ty_idx: u32 = 0;
    for item in &c.section_order {
        match *item {
            SectionItem::ComponentType(id) => {
                match c.component_types.get(id) {
                    Some(ComponentType::Instance(it)) => {
                        let fp = fingerprint_instance(it);
                        out.entry(fp).or_insert(ty_idx);
                        ty_idx += 1;
                    }
                    Some(ComponentType::AliasSlot(_)) => {
                        // Alias-produced type slot; counted below via
                        // its Alias section entry.
                    }
                    Some(_) => {
                        ty_idx += 1;
                    }
                    None => {}
                }
            }
            SectionItem::Alias(id) => {
                if let Some(a) = c.aliases.get(id) {
                    if produces_type_slot(a) {
                        ty_idx += 1;
                    }
                }
            }
            _ => {}
        }
    }
    out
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

/// Fingerprint one structural instance type. Same key as the one
/// used inside `type_dedup`, but scoped to this pass so the two
/// don't accidentally couple.
fn fingerprint_instance(it: &InstanceType) -> String {
    let mut s = String::from("instance[exports=");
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
    s.push(']');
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

/// Find every inner instance type whose fingerprint matches one of
/// the outer's. Returns `(inner_type_id, outer_binary_type_idx)` per
/// match.
fn matches_for_inner(
    inner: &Component,
    outer_fps: &HashMap<String, u32>,
) -> Vec<(ComponentTypeId, u32)> {
    let mut out = Vec::new();
    for (id, ty) in inner.component_types.iter() {
        if let ComponentType::Instance(it) = ty {
            let fp = fingerprint_instance(it);
            if let Some(&outer_idx) = outer_fps.get(&fp) {
                out.push((id, outer_idx));
            }
        }
    }
    out
}

/// Replace each matched inner instance type with an outer-alias
/// slot. Preserves the inner binary type-space index for the slot,
/// so no downstream inner refs need rewriting.
fn rewrite_inner_matches(inner: &mut Component, matches: Vec<(ComponentTypeId, u32)>) {
    for (ty_id, outer_binary_idx) in matches {
        let alias_id = inner.aliases.push(Alias::Outer {
            kind: OuterAliasKind::Type,
            count: 1,
            index: outer_binary_idx,
        });
        // Swap the arena entry to an AliasSlot pointing at the new
        // alias.
        if let Some(slot) = inner.component_types.get_mut(ty_id) {
            *slot = ComponentType::AliasSlot(alias_id);
        }
        // Rewrite the section-order entry at the position that held
        // this ComponentType so the writer emits an Alias section
        // entry there instead — that's what materialises the outer
        // alias into the inner's binary type index space at the
        // same slot.
        if !inner.section_order.is_empty() {
            for item in inner.section_order.iter_mut() {
                if let SectionItem::ComponentType(existing) = item {
                    if *existing == ty_id {
                        *item = SectionItem::Alias(alias_id);
                        break;
                    }
                }
            }
        }
    }
}
