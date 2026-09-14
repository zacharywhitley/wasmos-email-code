//! Retain-export specialization.
//!
//! Purpose:      §19 / §51 — drop every export whose name is not in
//!               the retain list. Downstream DCE prunes what those
//!               exports uniquely required.
//! Safety:       SPECIALIZING. This changes what the component
//!               exposes; it is not equivalent to the original.
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Keep exports whose `name` matches an entry in `keep`.
//!               - Match rule (reach-through, §7 follow-on):
//!                 * exact match on export name (`"wasi:cli/run@0.2.0"`)
//!                 * OR any retain entry looks like `"<export-name>#<item>"`
//!                   — the caller wants to retain some item inside this
//!                   exported instance. Full structural reach-through
//!                   into instance-type exports requires structural
//!                   Instance types (follow-on #2); today we keep the
//!                   whole instance in this case.
//!               - Rely on `dce` to clean up newly-unreachable entities.

use std::collections::HashSet;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::Component;

pub struct RetainExports {
    pub keep: HashSet<String>,
}

impl RetainExports {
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

impl Pass for RetainExports {
    fn name(&self) -> &'static str {
        "retain-exports"
    }
    fn description(&self) -> &'static str {
        "Specialize: keep only exports named in the retain list (§19)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Specializing
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        let before = c.exports.len();
        let keep = &self.keep;
        // Precompute the set of "instance-level" prefixes the retain
        // list references — e.g. `"wasi:cli/run@0.2.0"` from a
        // retain entry `"wasi:cli/run@0.2.0#run"`. Used to keep an
        // exported instance alive when the caller wants a specific
        // item inside it.
        let reach_through: HashSet<&str> = keep
            .iter()
            .filter_map(|s| s.split_once('#').map(|(prefix, _)| prefix))
            .collect();
        let _ = c
            .exports
            .retain_remap(|_, e| keep.contains(&e.name) || reach_through.contains(e.name.as_str()));
        let after = c.exports.len();
        if before == after {
            return Ok(PassResult::unchanged());
        }
        let removed = before - after;
        let notes = if ctx.explain {
            vec![format!(
                "retained {after} of {before} export(s); dropped {removed}"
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
