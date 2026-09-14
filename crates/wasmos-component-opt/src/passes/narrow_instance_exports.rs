//! Narrow-instance-exports specialization.
//!
//! Purpose:      §19 / §51 — full structural interface narrowing.
//!               Consumes the same `<name>#<item>` reach-through
//!               rules as `retain-exports` / `retain-imports`,
//!               but walks INTO the exported instance-type body
//!               and drops `Export` decls whose name isn't in the
//!               caller's item list. The instance's runtime shape
//!               is unaffected; only its declared ABI shrinks.
//! Safety:       SPECIALIZING. Consumers that expect items outside
//!               the retained set will fail typechecking against
//!               the narrowed component.
//! Preconditions:
//!               - IR passes verify_ir.
//!               - The instance-type being narrowed must not
//!                 block compaction. If it does, we skip.
//!               - The instance-type must not be shared by more
//!                 than one export (avoid clobbering another
//!                 export's ABI). If it's shared we skip.
//! Transformation:
//!               For each export `E` whose `ascribed_type` is
//!               `Some(ComponentTypeRef::Instance(ct))`, and whose
//!               name appears in `keep` with a non-empty item list:
//!                 - Look up `component_types[ct]`.
//!                 - Skip unless the type is `Instance(it)` with
//!                   `!it.blocks_compaction()`.
//!                 - Skip unless `ct` is used by exactly one
//!                   export/import (avoid clobbering shared types).
//!                 - Filter `it.decls`: keep every non-`Export`
//!                   decl (they populate the body's local index
//!                   space and dropping them would shift references);
//!                   keep `Export` decls whose name is in the item
//!                   list.
//!                 - Rebuild `it.exports` from the filtered decls
//!                   so downstream fingerprints stay coherent.
//!               `Preserves`: exported instance identity, non-Export
//!               inner decls, referential integrity of everything
//!               outside the narrowed instance-type body.

use std::collections::{HashMap, HashSet};

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{Component, ComponentType, ComponentTypeRef, InstanceDecl, InstanceExportDecl};

pub struct NarrowInstanceExports {
    /// Exported-name → set of item-names to keep. Populated by the
    /// caller from `<name>#<item>` retain-list entries.
    pub keep: HashMap<String, HashSet<String>>,
}

impl NarrowInstanceExports {
    pub fn from_retain_list<I, S>(retain: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut keep: HashMap<String, HashSet<String>> = HashMap::new();
        for entry in retain {
            if let Some((prefix, item)) = entry.as_ref().split_once('#') {
                keep.entry(prefix.to_string())
                    .or_default()
                    .insert(item.to_string());
            }
        }
        Self { keep }
    }
}

impl Pass for NarrowInstanceExports {
    fn name(&self) -> &'static str {
        "narrow-instance-exports"
    }
    fn description(&self) -> &'static str {
        "Specialize: drop unretained items from exported instance-type bodies (§19)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Specializing
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        if self.keep.is_empty() {
            return Ok(PassResult::unchanged());
        }
        let usage = count_component_type_uses(c);
        let mut changed = false;
        let mut dropped_total: usize = 0;
        let mut notes: Vec<String> = Vec::new();
        for id_idx in 0..c.exports.len() {
            let id = crate::ir::ExportId(id_idx as u32);
            let export = &c.exports[id];
            let items = match self.keep.get(export.name.as_str()) {
                Some(s) if !s.is_empty() => s.clone(),
                _ => continue,
            };
            let ct_id = match export.ascribed_type {
                Some(ComponentTypeRef::Instance(ct)) => ct,
                _ => continue,
            };
            if *usage.get(&ct_id).unwrap_or(&0) != 1 {
                continue;
            }
            let ty = match c.component_types.get_mut(ct_id) {
                Some(ComponentType::Instance(it)) => it,
                _ => continue,
            };
            if ty.blocks_compaction() {
                continue;
            }
            let before = ty.decls.len();
            let mut kept: Vec<InstanceDecl> = Vec::with_capacity(before);
            let mut export_drops: Vec<String> = Vec::new();
            for decl in ty.decls.drain(..) {
                match &decl {
                    InstanceDecl::Export { name, .. } if !items.contains(name) => {
                        export_drops.push(name.clone());
                    }
                    _ => kept.push(decl),
                }
            }
            let removed = export_drops.len();
            if removed == 0 {
                ty.decls = kept;
                continue;
            }
            ty.decls = kept;
            ty.exports = derive_export_decls(&ty.decls);
            changed = true;
            dropped_total += removed;
            if ctx.explain {
                notes.push(format!(
                    "narrowed export {:?}: dropped {removed} of {before} inner export(s) ({export_drops:?})",
                    export.name
                ));
            }
        }
        if !changed {
            return Ok(PassResult::unchanged());
        }
        Ok(PassResult::changed(PassStats {
            removed_entities: dropped_total,
            notes,
        }))
    }
}

fn derive_export_decls(decls: &[InstanceDecl]) -> Vec<InstanceExportDecl> {
    decls
        .iter()
        .filter_map(|d| match d {
            InstanceDecl::Export { name, kind, .. } => Some(InstanceExportDecl {
                name: name.clone(),
                kind: *kind,
            }),
            _ => None,
        })
        .collect()
}

fn count_component_type_uses(
    c: &Component,
) -> HashMap<crate::ir::ComponentTypeId, usize> {
    let mut count: HashMap<crate::ir::ComponentTypeId, usize> = HashMap::new();
    let bump = |m: &mut HashMap<crate::ir::ComponentTypeId, usize>, ct| {
        *m.entry(ct).or_default() += 1;
    };
    for (_, imp) in c.imports.iter() {
        if let ComponentTypeRef::Instance(ct)
        | ComponentTypeRef::Component(ct)
        | ComponentTypeRef::Func(ct) = imp.type_ref
        {
            bump(&mut count, ct);
        }
        if let ComponentTypeRef::Type(crate::ir::TypeBounds::Eq(ct)) = imp.type_ref {
            bump(&mut count, ct);
        }
    }
    for (_, exp) in c.exports.iter() {
        if let Some(tr) = &exp.ascribed_type {
            match tr {
                ComponentTypeRef::Instance(ct)
                | ComponentTypeRef::Component(ct)
                | ComponentTypeRef::Func(ct) => bump(&mut count, *ct),
                ComponentTypeRef::Type(crate::ir::TypeBounds::Eq(ct)) => {
                    bump(&mut count, *ct)
                }
                _ => {}
            }
        }
        if let crate::ir::ComponentExportTarget::Type(ct) = exp.target {
            bump(&mut count, ct);
        }
    }
    count
}
