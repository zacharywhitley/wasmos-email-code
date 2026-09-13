//! Alias cleanup: remove aliases that no longer have any user.
//!
//! Purpose:      §17.5 — remove unreferenced aliases.
//! Safety:       SAFE.
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Compute which aliases still have a live user in
//!                 the current IR (any CoreFunc::Alias entry pointing
//!                 at them).
//!               - Drop unreferenced aliases and remap.
//! Preserves:    every reachable behavior; alias identity of live users.
//! Note:         DCE subsumes this, but running it standalone before
//!               DCE is cheap and keeps intermediate IRs tidy in
//!               `--explain` output.

use std::collections::HashSet;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{Alias, AliasId, ArenaId, Component, CoreFunc};

pub struct AliasCleanup;

impl Pass for AliasCleanup {
    fn name(&self) -> &'static str {
        "alias-cleanup"
    }
    fn description(&self) -> &'static str {
        "Remove aliases that no live core/component func references (§17.5)."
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
        // Every alias currently reachable through *some* live entity in
        // the IR. Since we haven't run DCE, we treat any entity present
        // as live and look at whether that entity's references reach an
        // alias.
        let mut used_aliases: HashSet<AliasId> = HashSet::new();
        for (_id, cf) in c.core_funcs.iter() {
            if let CoreFunc::Alias(a) = cf {
                used_aliases.insert(*a);
            }
        }
        // ComponentFunc::Alias also consumes an AliasId. Missing this
        // case previously hid behind the aliases-opaque guard;
        // un-opaquing aliases (sticky-aliases slice) makes it fire and
        // drop the alias out from under a live component-func. Add it.
        for (_id, cf) in c.component_funcs.iter() {
            if let crate::ir::ComponentFunc::Alias(a) = cf {
                used_aliases.insert(*a);
            }
        }
        // ComponentType::AliasSlot ALSO consumes an AliasId (Type-kind
        // aliases project into the component-type space via an
        // AliasSlot). And sticky aliases (population by TDBA etc.)
        // must survive independent of who references them.
        for (_id, ty) in c.component_types.iter() {
            if let crate::ir::ComponentType::AliasSlot(a) = ty {
                used_aliases.insert(*a);
            }
        }
        for &a in c.sticky_aliases.iter() {
            used_aliases.insert(a);
        }

        let before = c.aliases.len();
        let alias_remap = c
            .aliases
            .retain_remap(|id, _| used_aliases.contains(&id));
        let removed = before - c.aliases.len();
        if removed == 0 {
            return Ok(PassResult::unchanged());
        }

        // Rewrite core-func alias refs (surviving CoreFunc::Alias only).
        c.core_funcs.transform(|_, cf| match cf {
            CoreFunc::Alias(a) => CoreFunc::Alias(
                alias_remap[a.index() as usize]
                    .expect("live alias ref must survive alias cleanup"),
            ),
            other => other,
        });
        // Rewrite component-func alias refs too. Previously this
        // was hidden by the aliases-opaque guard (which prevented
        // the pass from ever compacting when any Alias entry
        // existed); un-opaquing means we must fully consume the
        // remap.
        c.component_funcs.transform(|_, cf| match cf {
            crate::ir::ComponentFunc::Alias(a) => crate::ir::ComponentFunc::Alias(
                alias_remap[a.index() as usize]
                    .expect("live component-func alias ref must survive alias cleanup"),
            ),
            other => other,
        });
        // AliasSlot in component_types + sticky_aliases likewise.
        c.component_types.transform(|_, ty| match ty {
            crate::ir::ComponentType::AliasSlot(a) => crate::ir::ComponentType::AliasSlot(
                alias_remap[a.index() as usize]
                    .expect("live AliasSlot must survive alias cleanup"),
            ),
            other => other,
        });
        if !c.sticky_aliases.is_empty() {
            let old: Vec<AliasId> = c.sticky_aliases.iter().copied().collect();
            c.sticky_aliases.clear();
            for a in old {
                if let Some(Some(new)) = alias_remap.get(a.index() as usize).copied() {
                    c.sticky_aliases.insert(new);
                }
            }
        }
        // section_order carries AliasIds too.
        if !c.section_order.is_empty() {
            c.section_order.retain_mut(|item| match item {
                crate::ir::SectionItem::Alias(id) => match alias_remap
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

        let notes = if ctx.explain {
            vec![format!("removed {removed} unreferenced alias(es)")]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}

// Silence unused-import warning: Alias is used only via pattern-matching in
// the closure body, which the linter sometimes doesn't count.
const _: fn(&Alias) = |_| {};
