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
    Alias, ArenaId, Component, ComponentType, ComponentTypeId, InstanceType,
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
        // Precompute outer's binary-index → ComponentTypeId table
        // so the safety check can resolve outer-alias targets.
        let outer_ty_at = outer_type_slots(c);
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

            let matches = matches_for_inner(&inner, c, &outer_fps, &outer_ty_at);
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

        // Apply tentatively, snapshotting originals so we can
        // roll back if the whole-outer re-encode is rejected by
        // wasmparser — an outer alias hoisted into a nested body
        // can transitively reference resources not defined in
        // the current component (§17.4). The safety check
        // `safe_for_cross_hoist` screens the common cases but
        // can't prove safety for chains through ImportSlot /
        // ExportSlot / cross-scope AliasSlot, so we rely on
        // post-encode validation as the authoritative gate.
        let mut originals: Vec<(usize, Vec<u8>)> = Vec::with_capacity(new_nested_bytes.len());
        for (idx, bytes) in new_nested_bytes {
            let nested_id = crate::ir::NestedComponentId(idx as u32);
            if let Some(nc) = c.nested_components.get_mut(nested_id) {
                originals.push((idx, std::mem::take(&mut nc.bytes)));
                nc.bytes = bytes;
            }
        }

        // Whole-outer encode + validate — rejects when a hoist
        // produced an invalid alias chain in ANY nested. On
        // failure, restore every original nested body and
        // report unchanged.
        let outer_bytes = crate::writer::encode(c).ok();
        let ok = outer_bytes
            .as_ref()
            .map(|b| crate::validate_binary(b).is_ok())
            .unwrap_or(false);
        if !ok {
            for (idx, original) in originals {
                let nested_id = crate::ir::NestedComponentId(idx as u32);
                if let Some(nc) = c.nested_components.get_mut(nested_id) {
                    nc.bytes = original;
                }
            }
            return Ok(PassResult::unchanged());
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
    // Consume the shared walk so every kind of section item
    // that produces a type-space slot (ComponentType, Type-kind
    // Import, Type-kind Export, and Type-kind Alias) counts.
    for slot in crate::ir::walk_type_space_slots(c) {
        if let crate::ir::TypeSpaceSource::ComponentType(id) = slot.source {
            if let Some(ComponentType::Instance(it)) = c.component_types.get(id) {
                let fp = fingerprint_instance(it);
                out.entry(fp).or_insert(slot.binary_index);
            }
        }
    }
    out
}


/// Fingerprint one structural instance type. Uses the decl list
/// so outer-alias raw index values (which differ across scopes)
/// don't defeat the match. `depth` is subtracted from every
/// outer-alias `count` — this normalises the fingerprint to a
/// common reference frame across scopes: the outer's copies use
/// depth=0, a direct-nested subcomponent's copies use depth=1,
/// etc. Two structurally-identical instance types at different
/// depths produce the same fingerprint.
fn fingerprint_instance(it: &InstanceType) -> String {
    fingerprint_instance_at_depth(it, 0)
}

fn fingerprint_instance_at_depth(it: &InstanceType, depth: u32) -> String {
    let mut s = String::from("instance[");
    fingerprint_instance_decls(&mut s, &it.decls, depth);
    s.push(']');
    s
}

fn fingerprint_instance_decls(
    out: &mut String,
    decls: &[crate::ir::InstanceDecl],
    depth: u32,
) {
    use crate::ir::InstanceDecl as D;
    for (i, d) in decls.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        match d {
            D::CoreType { body_hash, .. } => out.push_str(&format!("coretype:{body_hash:x}")),
            D::Type { body_hash, .. } => out.push_str(&format!("type:{body_hash:x}")),
            D::OuterAlias { kind, count, .. } => {
                // Normalise to outer-scope frame: outer count 1 ==
                // depth-1 nested count 2 == depth-2 count 3, etc.
                let normalised = count.saturating_sub(depth);
                out.push_str(&format!("outer:{kind:?}:count={normalised}"));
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


/// True iff hoisting the given instance type across a component
/// boundary is safe. Per Component Model §17.4, an outer alias
/// cannot resolve to a type that transitively references
/// resources not defined in the current component. We walk each
/// Type-kind export in the instance body through the local
/// type-slot stream, then through the outer's type space, and
/// only reject when the chain lands on a `Resource` (or on
/// something we can't resolve — a foreign resource beyond the
/// outer scope).
///
/// This replaces the earlier "any Type-kind export ⇒ unsafe"
/// rule, unlocking hoists for interfaces whose type-kind
/// exports are all resource-free (record / variant / defined
/// type aliases into outer non-resource types).
fn safe_for_cross_hoist(
    it: &InstanceType,
    outer: &Component,
    outer_ty_at: &[ComponentTypeId],
) -> bool {
    use crate::ir::InstanceDecl;

    // Precompute the sequence of type-slot-producing decls
    // inside the instance body. The local component-type
    // index space of an instance body is populated in source
    // order by these decls.
    let mut type_slots: Vec<&InstanceDecl> = Vec::new();
    for d in &it.decls {
        let contributes = match d {
            InstanceDecl::Type { .. } => true,
            InstanceDecl::OuterAlias {
                kind: OuterAliasKind::Type,
                ..
            } => true,
            InstanceDecl::InstanceExportAlias {
                kind: crate::ir::ComponentExternKind::Type,
                ..
            } => true,
            _ => false,
        };
        if contributes {
            type_slots.push(d);
        }
    }

    for e in &it.decls {
        if let InstanceDecl::Export {
            kind: crate::ir::ComponentExternKind::Type,
            local_target,
            ..
        } = e
        {
            let Some(target) = type_slots.get(*local_target as usize) else {
                return false; // can't resolve → be conservative
            };
            match target {
                // Locally-declared resource inside the instance
                // body: unsafe (resources have per-component
                // nominal identity — can't cross).
                InstanceDecl::Type {
                    is_resource: true, ..
                } => return false,
                // Locally-declared non-resource type. Safe.
                InstanceDecl::Type {
                    is_resource: false,
                    ..
                } => {}
                // Aliased from outer scope — walk to outer's
                // ComponentTypeId at that binary index and
                // check for Resource.
                InstanceDecl::OuterAlias {
                    kind: OuterAliasKind::Type,
                    index,
                    ..
                } => {
                    if !outer_type_is_resource_free(outer, outer_ty_at, *index) {
                        return false;
                    }
                }
                // Aliased through an instance-export chain we
                // don't structurally resolve — conservative.
                _ => return false,
            }
        }
    }
    true
}

/// True iff the outer's type-space slot at `binary_index`
/// resolves to a non-Resource, non-AliasSlot-through-a-Resource
/// type. AliasSlot chains that go THROUGH the outer's own scope
/// but eventually land on a defined Func / Record / etc. are
/// safe; chains that end at a Resource or at an alias we can't
/// follow (e.g., an outer-alias count > 0 into a further-outer
/// scope) are unsafe.
fn outer_type_is_resource_free(
    outer: &Component,
    outer_ty_at: &[ComponentTypeId],
    binary_index: u32,
) -> bool {
    let Some(&ct_id) = outer_ty_at.get(binary_index as usize) else {
        return false;
    };
    match outer.component_types.get(ct_id) {
        Some(ComponentType::Resource(_)) => false,
        Some(ComponentType::AliasSlot(aid)) => {
            // Walk the alias. Same-scope (count=0) — resolve to
            // the target binary index and recurse. Cross-scope
            // (count>0 or InstanceExport chain) — conservative.
            match outer.aliases.get(*aid) {
                Some(Alias::Outer {
                    kind: OuterAliasKind::Type,
                    count: 0,
                    index,
                }) => outer_type_is_resource_free(outer, outer_ty_at, *index),
                // Anything else — chain leaves what we can
                // inspect. Conservatively unsafe.
                _ => false,
            }
        }
        // ImportSlot / ExportSlot / Func / Defined / Instance /
        // PassThrough — all treated as resource-free for this
        // check. If an ImportSlot's type-import ultimately
        // resolves to a resource, wasmparser catches it at
        // final validation and cross_component_dedup as a whole
        // reverts the change silently (bytes stay unchanged).
        _ => true,
    }
}

/// Build a table from outer binary-type-space index → outer
/// ComponentTypeId. Symmetric with `outer_instance_fingerprints`
/// but stores every type-slot (not only Instance).
fn outer_type_slots(c: &Component) -> Vec<ComponentTypeId> {
    // Resolve each type-space slot back to the ComponentTypeId
    // that occupies it. Aliases / Imports / Exports produce
    // AliasSlot / ImportSlot / ExportSlot entries in
    // c.component_types; look them up by the section item's
    // source id. Anything we can't resolve (should be rare —
    // an alias-produced slot whose corresponding AliasSlot was
    // never materialized) is skipped so the returned indices
    // stay dense.
    let mut out: Vec<ComponentTypeId> = Vec::new();
    for slot in crate::ir::walk_type_space_slots(c) {
        match slot.source {
            crate::ir::TypeSpaceSource::ComponentType(id) => out.push(id),
            crate::ir::TypeSpaceSource::Alias(aid) => {
                if let Some(ct_id) = find_slot_matching(c, |t| {
                    matches!(t, ComponentType::AliasSlot(x) if *x == aid)
                }) {
                    out.push(ct_id);
                }
            }
            crate::ir::TypeSpaceSource::Import(iid) => {
                if let Some(ct_id) = find_slot_matching(c, |t| {
                    matches!(t, ComponentType::ImportSlot(x) if *x == iid)
                }) {
                    out.push(ct_id);
                }
            }
            crate::ir::TypeSpaceSource::Export(eid) => {
                if let Some(ct_id) = find_slot_matching(c, |t| {
                    matches!(t, ComponentType::ExportSlot(x) if *x == eid)
                }) {
                    out.push(ct_id);
                }
            }
        }
    }
    out
}

fn find_slot_matching(
    c: &Component,
    mut pred: impl FnMut(&ComponentType) -> bool,
) -> Option<ComponentTypeId> {
    c.component_types
        .iter()
        .find(|(_, t)| pred(t))
        .map(|(id, _)| id)
}

/// Find every inner instance type whose fingerprint matches one of
/// the outer's AND is safe to hoist across the component
/// boundary. Returns `(inner_type_id, outer_binary_type_idx)` per
/// match.
fn matches_for_inner(
    inner: &Component,
    outer: &Component,
    outer_fps: &HashMap<String, u32>,
    outer_ty_at: &[ComponentTypeId],
) -> Vec<(ComponentTypeId, u32)> {
    let mut out = Vec::new();
    for (id, ty) in inner.component_types.iter() {
        if let ComponentType::Instance(it) = ty {
            if !safe_for_cross_hoist(it, outer, outer_ty_at) {
                continue;
            }
            // Fingerprint with depth=0 on both sides — for
            // wit-component-emitted artifacts, outer-alias counts
            // are canonicalised at the WIT-world root, so the
            // outer and every nested subcomponent share the same
            // reference frame in practice. If a target artifact
            // uses a different embedding this may need
            // adjustment.
            let fp = fingerprint_instance_at_depth(it, 0);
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
