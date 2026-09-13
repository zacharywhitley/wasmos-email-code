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
