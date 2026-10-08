//! `Pass` trait — the unit of IR transformation.
//!
//! A pass declares:
//!   - a stable `name()` for logging and `--explain` output
//!   - which analyses it invalidates (via [`crate::Analysis::invalidated_by`])
//!   - a `run()` that transforms `&mut Program` and reports what it did
//!
//! Passes are idempotent: running one twice yields byte-identical IR
//! the second time. The pipeline verifies this invariant under
//! `--verify-each` mode and in unit tests.

use component_ir::Program;

use crate::analysis::AnalysisManager;
use crate::explain::RemarkLog;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOutcome {
    /// Pass found nothing to change.
    NoChange,
    /// Pass rewrote the program.
    Changed,
}

pub struct PassContext<'a> {
    pub analyses: &'a mut AnalysisManager,
    pub remarks: &'a mut RemarkLog,
}

#[derive(Debug, thiserror::Error)]
pub enum PassResult {
    #[error("pass {name} failed: {detail}")]
    Error { name: &'static str, detail: String },
}

pub trait Pass: std::fmt::Debug {
    fn name(&self) -> &'static str;

    /// One-line description of what this pass does. Default: empty.
    /// Overridden per pass to feed the `wasmos-componentc passes`
    /// listing and `--explain` remarks.
    fn doc(&self) -> &'static str {
        ""
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult>;
}
