//! `ProcedureDispatcher` — the re-entrant CALL callback contract.
//!
//! Phase 0 stub for the shared abstraction the unified roadmap
//! calls out (§3 item 1 of the "Unified Roadmap — Slice 9c-2 +
//! Three ProcedureProvider Consumers" plan): scheduler `trigger-now`
//! and component-manager workflow finalizers both need to invoke
//! *other* procedures in the same catalog they belong to, without
//! routing through a WIT round-trip. A `dyn ProcedureDispatcher`
//! handed into each subsystem at construction time gives them that
//! reach-back path with a single trait to reason about; Phase 3
//! wires the real `SqlService` behind it.
//!
//! ## Shape choice
//!
//! The unified plan lists two open design questions relevant to the
//! signature (§4 item 2):
//!
//! 1. Where does the trait live? — Answered by placing it here in
//!    `wasmos-sql-types` so a provider crate can name it in its
//!    constructor's parameter list without picking up the runtime
//!    root crate.
//! 2. Does it thread `InvocationContext` from the caller? — Yes.
//!    A re-entrant CALL is still a CALL: the SqlService needs the
//!    principal + capabilities + correlation-id + optional
//!    operation-id in exactly the same shape as an external
//!    invocation, otherwise the audit / authorization path forks.
//!    The caller provides the context (it's the one that knows
//!    what principal is spawning the re-entrant call — a scheduler
//!    firing runs under the job owner's principal, not the
//!    scheduler process's own principal).
//!
//! Reentrancy-guard shape (A→B→A cycle prevention) is deliberately
//! left out of this stub. It ships with the first real
//! `SqlService` impl in Phase 3, because the guard's storage (an
//! `HashSet<correlation_id>`, a depth counter, ...) is an
//! implementation choice, not a contract the trait can express.
//! Consumers of a `dyn ProcedureDispatcher` in Phase 1/2 stubs
//! MUST NOT invoke themselves recursively — enforced by convention
//! + testing until the guard lands.

use crate::procedures::{InvocationContext, ProcedureError, ProcedureResult};
use crate::value::Value;

/// Re-entrant CALL dispatcher. Providers that need to invoke
/// another procedure in the same catalog take a
/// `Arc<dyn ProcedureDispatcher>` at construction time and route
/// their re-entrant calls through it.
///
/// Implementors: the canonical impl is `wasmos-runtime::sql::SqlService`
/// (Phase 3). Test stubs typically implement this against a
/// direct `HashMap<(schema, procedure), Box<dyn Fn(...)>>` and
/// skip the reentrancy guard, since they don't build cycles.
pub trait ProcedureDispatcher: Send + Sync {
    /// Dispatch a CALL into the catalog.
    ///
    /// `context` is threaded through unchanged so the callee sees
    /// the same principal / capabilities / correlation-id / optional
    /// operation-id the caller was invoked with. The dispatcher
    /// runs the central capability check against
    /// `procedure.required_capability` against `context.capabilities`
    /// exactly as it does for an external invocation.
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError>;
}
