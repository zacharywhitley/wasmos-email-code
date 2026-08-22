//! Late-swappable slot for the reach-back [`ProcedureDispatcher`]
//! plus the boot-time [`BootStubDispatcher`] Chronos installs before
//! the SqlService is live.
//!
//! Parallel in shape to [`super::target_seams`] — same "Chronos boots
//! before its downstream runtime is composed, so hand in a stub at
//! construction and swap the real backend in later" pattern, but for
//! the *procedure* dispatch surface (`service` targets) rather than
//! the actor/component target seams.

use std::sync::{Arc, Mutex};

use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};

/// Shared, late-swappable slot for the reach-back
/// [`ProcedureDispatcher`].
///
/// The Chronos boot ordering has a chicken-and-egg: the dispatcher
/// needs a `ProcedureDispatcher` to invoke `service` targets, but
/// the SqlService that IS the dispatcher doesn't exist until
/// `wasmos-runtime` has registered every provider — including the
/// Chronos provider. Solution: [`super::Dispatcher`] holds the
/// underlying `Arc<dyn ProcedureDispatcher>` behind a shared
/// [`Mutex`] wrapped in an [`Arc`]. Boot code passes a stub at
/// construction, then swaps in the real `SqlServiceDispatcher` via
/// [`super::Dispatcher::set_procedure_dispatcher`] once the
/// SqlService is up. Every subsequent tick reads the current
/// dispatcher via a short-lived lock + Arc clone.
pub type ProcedureDispatcherSlot = Arc<Mutex<Arc<dyn ProcedureDispatcher>>>;

/// Construct a fresh [`ProcedureDispatcherSlot`] wrapping the given
/// dispatcher.
#[must_use]
pub fn new_procedure_dispatcher_slot(
    initial: Arc<dyn ProcedureDispatcher>,
) -> ProcedureDispatcherSlot {
    Arc::new(Mutex::new(initial))
}

/// Boot-time stub dispatcher. Every `dispatch` call returns
/// [`ProcedureError::Internal`] with a hint telling operators the
/// real dispatcher hasn't landed yet — matches the shape
/// wasmos-scheduler's stub emits.
///
/// Chronos wires this in when no explicit dispatcher is passed to
/// [`super::Dispatcher::new`]; wasmos-runtime bootstrap replaces it
/// via [`super::Dispatcher::set_procedure_dispatcher`] once the
/// SqlService is live.
#[derive(Debug, Default)]
pub struct BootStubDispatcher;

impl ProcedureDispatcher for BootStubDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        _arguments: &[wasmos_sql_types::Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Err(ProcedureError::Internal(format!(
            "chronos: procedure dispatcher not yet attached (attempted CALL {schema}.{procedure})"
        )))
    }
}
