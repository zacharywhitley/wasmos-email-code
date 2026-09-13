//! Unused-import elimination.
//!
//! Purpose:      §17.3 — remove imports that have no reachable user.
//! Safety:       SAFE.
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Reachability from exports (delegated to the same
//!                 engine as `dce`), then drop only the imports (and
//!                 the ComponentFunc::Import entries backing them)
//!                 that don't appear in the reachable set.
//! Preserves:    every export; component-func indices of live imports.
//! Note:         narrower than `dce` on purpose so it can be safely
//!               scheduled independently in an early pipeline (§39).

use std::collections::HashSet;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{ArenaId, Component, ComponentFunc, ComponentFuncId, ImportId};

pub struct UnusedImportElimination;

impl Pass for UnusedImportElimination {
    fn name(&self) -> &'static str {
        "unused-imports"
    }
    fn description(&self) -> &'static str {
        "Remove imports (and their ComponentFunc entries) with no reachable user (§17.3)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        if super::dce::has_opaque_entries(c) {
            if ctx.explain {
                let cats = super::dce::opaque_entry_categories(c);
                let total: usize = cats.values().sum();
                let mut note = format!(
                    "skipped: {total} opaque entry(ies) block compaction —"
                );
                use std::fmt::Write as _;
                for (name, count) in &cats {
                    if *count > 0 {
                        let _ = write!(note, " {name}={count}");
                    }
                }
                return Ok(PassResult {
                    changed: false,
                    stats: PassStats {
                        removed_entities: 0,
                        notes: vec![note],
                    },
                });
            }
            return Ok(PassResult::unchanged());
        }
        let live = ctx.reachability(c).clone();

        let mut dead_imports: HashSet<ImportId> = HashSet::new();
        let mut dead_component_funcs: HashSet<ComponentFuncId> = HashSet::new();
        for (cf_id, cf) in c.component_funcs.iter() {
            if let ComponentFunc::Import(iid) = cf {
                if !live.component_funcs.contains(&cf_id) {
                    dead_imports.insert(*iid);
                    dead_component_funcs.insert(cf_id);
                }
            }
        }
        // An import with no ComponentFunc::Import in the arena at all
        // (e.g. a non-func import that isn't yet modeled through an
        // index-space) is also dead if it isn't referenced from any
        // live surface. For the currently-supported subset those don't
        // exist, so we don't scan for them.
        for (imp_id, _) in c.imports.iter() {
            if !live.imports.contains(&imp_id) {
                dead_imports.insert(imp_id);
            }
        }

        if dead_imports.is_empty() && dead_component_funcs.is_empty() {
            return Ok(PassResult::unchanged());
        }

        let removed_imports = dead_imports.len();
        let removed_component_funcs = dead_component_funcs.len();
        let import_remap = c
            .imports
            .retain_remap(|id, _| !dead_imports.contains(&id));
        let compf_remap = c
            .component_funcs
            .retain_remap(|id, _| !dead_component_funcs.contains(&id));

        // Rewrite surviving component-func import refs.
        c.component_funcs.transform(|_, cf| match cf {
            ComponentFunc::Import(iid) => ComponentFunc::Import(
                import_remap[iid.index() as usize]
                    .expect("live import ref must survive unused-imports"),
            ),
            other => other,
        });
        // Rewrite exports and lowers that reference component funcs.
        for (_id, e) in c.exports.iter_mut() {
            if let crate::ir::ComponentExportTarget::Func(cf_id) = &mut e.target {
                *cf_id = compf_remap[cf_id.index() as usize]
                    .expect("live export target must survive unused-imports");
            }
            // Raw export targets: index-space entries outside the IR
            // — unaffected by the component-func remap.
        }
        c.core_funcs.transform(|_, cf| match cf {
            crate::ir::CoreFunc::Lower(mut l) => {
                l.func = compf_remap[l.func.index() as usize]
                    .expect("live lower target must survive unused-imports");
                crate::ir::CoreFunc::Lower(l)
            }
            other => other,
        });

        // Fix up section_order for the two arenas we compacted.
        if !c.section_order.is_empty() {
            c.section_order.retain_mut(|item| match item {
                crate::ir::SectionItem::Import(id) => match import_remap
                    .get(id.index() as usize)
                    .and_then(|x| *x)
                {
                    Some(new) => {
                        *id = new;
                        true
                    }
                    None => false,
                },
                crate::ir::SectionItem::CanonicalLift(id) => match compf_remap
                    .get(id.index() as usize)
                    .and_then(|x| *x)
                {
                    Some(new) => {
                        *id = new;
                        true
                    }
                    None => false,
                },
                _ => true,
            });
        }

        let mut notes = Vec::new();
        if ctx.explain {
            if removed_imports > 0 {
                notes.push(format!("removed {removed_imports} unused import(s)"));
            }
            if removed_component_funcs > 0 {
                notes.push(format!(
                    "removed {removed_component_funcs} component func(s) backing them"
                ));
            }
        }
        Ok(PassResult::changed(PassStats {
            removed_entities: removed_imports + removed_component_funcs,
            notes,
        }))
    }
}
