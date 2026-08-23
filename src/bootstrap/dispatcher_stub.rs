//! Boot-time [`ProcedureDispatcher`] stub used to break the
//! SqlService ↔ scheduler-engine chicken-and-egg at construction time.
//!
//! Extracted mechanically from the pre-split `bootstrap.rs`; kept
//! `pub(super)` so `bootstrap/mod.rs` (and the scheduler-spawn helper
//! it moves into) can name it during phase-6d wiring without leaking
//! outside the bootstrap facade.

use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{
    InvocationContext as ProcInvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value as ProcValue;

/// Stub [`ProcedureDispatcher`] wired into the boot-time
/// [`SchedulerEngine`](wasmos_scheduler::SchedulerEngine). Every
/// dispatch returns [`ProcedureError::Internal`] because the real
/// dispatcher needs a SqlService self-reference the boot path cannot
/// hand out until the SqlService is already constructed — a chicken-
/// and-egg the scheduler's re-entrant-dispatch slice will resolve by
/// threading a `Weak<SqlService>` (or equivalent) into the engine.
/// Until then the scheduler's timer-driven + `trigger-now` paths
/// through this stub trip Internal, matching the "engine not spawned"
/// behaviour of a metadata-only engine — a permissive, non-firing
/// wiring while the boot surface stabilizes.
#[derive(Debug, Default)]
pub(super) struct BootDispatcher;

impl ProcedureDispatcher for BootDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        _arguments: &[ProcValue],
        _context: &ProcInvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Err(ProcedureError::Internal(format!(
            "bootstrap scheduler dispatcher stub: {schema}.{procedure} unreachable \
             until SqlService self-reference lands"
        )))
    }
}
