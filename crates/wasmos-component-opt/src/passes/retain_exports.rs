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
//!               - Keep exports whose `name` is in `keep`; drop others.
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
        let _ = c.exports.retain_remap(|_, e| self.keep.contains(&e.name));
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
