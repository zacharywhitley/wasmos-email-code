//! Retain-import specialization.
//!
//! Purpose:      §19 / §51 — drop every import whose name is not in
//!               the retain list. The dual of `retain-exports`:
//!               where retain-exports says "I only care about these
//!               exports", retain-imports says "I've already
//!               satisfied every other import" (e.g. downstream
//!               composition has pinned them). Downstream DCE
//!               prunes entities that only the dropped imports
//!               kept alive (Instance / Component / Value / Type
//!               index-space entries), and `alias-cleanup` /
//!               `type-dedup` sweep up newly-unreferenced aliases +
//!               types.
//! Safety:       SPECIALIZING. This changes what the component
//!               requires; it is not equivalent to the original.
//!               A run-time consumer that expected to satisfy the
//!               dropped import will fail to instantiate.
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Keep imports whose `name` matches an entry in `keep`.
//!               - Match rule (reach-through, §7 follow-on): mirrors
//!                 `retain-exports` — an exact match on the import
//!                 name, OR any retain entry looks like
//!                 `"<import-name>#<item>"` (caller wants some item
//!                 inside this imported instance). Full structural
//!                 reach-through into instance-type imports requires
//!                 structural Instance types.
//!               - Rely on `dce` to clean up entities the dropped
//!                 imports uniquely kept live.

use std::collections::HashSet;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::Component;

pub struct RetainImports {
    pub keep: HashSet<String>,
}

impl RetainImports {
    pub fn new<I, S>(keep: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            keep: keep.into_iter().map(Into::into).collect(),
        }
    }
}

impl Pass for RetainImports {
    fn name(&self) -> &'static str {
        "retain-imports"
    }
    fn description(&self) -> &'static str {
        "Specialize: keep only imports named in the retain list (§19 / §51)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Specializing
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        let before = c.imports.len();
        let keep = &self.keep;
        let reach_through: HashSet<&str> = keep
            .iter()
            .filter_map(|s| s.split_once('#').map(|(prefix, _)| prefix))
            .collect();
        let _ = c
            .imports
            .retain_remap(|_, i| keep.contains(&i.name) || reach_through.contains(i.name.as_str()));
        let after = c.imports.len();
        if before == after {
            return Ok(PassResult::unchanged());
        }
        let removed = before - after;
        let notes = if ctx.explain {
            vec![format!(
                "retained {after} of {before} import(s); dropped {removed}"
            )]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}
