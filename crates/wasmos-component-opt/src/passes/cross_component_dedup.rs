//! Cross-component instance-type deduplication (follow-on #6).
//!
//! Purpose:      Merge structurally-identical instance types that
//!               appear across nested-component boundaries into a
//!               single outer definition, rewriting inner references
//!               through the merge. Where the 10%+ size wins live
//!               for WIT-generated composed components.
//!
//! Status:       SCAFFOLD only. The pass exists so the pipeline
//!               registration and CLI listing can be threaded now;
//!               the merge algorithm depends on:
//!                 * #1 nested-component recursion (LANDED) so
//!                   nested IRs are reachable at the outer scope.
//!                 * #2 structural `ComponentType::Instance` so
//!                   equivalence-by-shape is decidable.
//!                 * A non-index-shifting compaction primitive so
//!                   passthrough inner-ref stability holds.
//!
//! Today's `run` returns `unchanged` with a note. When the deps
//! land, the algorithm is:
//!
//! 1. Recurse: walk `c.nested_components` collecting each
//!    subcomponent's own `component_types` arena. Structural
//!    Instance types get canonicalized via their `InstanceDecl`
//!    export list.
//! 2. Hash: fingerprint each canonical instance type. First
//!    occurrence wins.
//! 3. Hoist: insert a single copy at the outer scope and rewrite
//!    every inner ref through an outer alias.
//! 4. Compact: drop the now-orphan inner copies (guarded by the
//!    non-shifting compaction primitive above).
//!
//! Safety: SAFE. Instance-type identity is structural per the
//!         Component Model spec — same shape ↔ same type.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety};
use crate::ir::Component;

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

    fn run(&mut self, _c: &mut Component, _ctx: &mut PassContext) -> Result<PassResult> {
        // Blocked on #2 (structural Instance types) + a non-shifting
        // compaction primitive. See module docs.
        Ok(PassResult::unchanged())
    }
}
