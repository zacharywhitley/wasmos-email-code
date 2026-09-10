//! Module-local helpers shared between [`super::Dispatcher`]'s impl
//! and the dispatcher's `#[cfg(test)]` module.
//!
//! Kept `pub(super)` because these are implementation details of the
//! dispatcher — the public dispatcher surface (`Dispatcher::tick`,
//! target-seams trait re-exports, etc.) is the crate-level API; the
//! helpers here are internal plumbing.

use std::sync::Arc;

use wasmos_sql_types::procedures::{InvocationContext, ProcedureError};
use wasmos_sql_types::CancelToken;

use crate::cancel::ChronosCancellationRegistry;
use crate::types::{
    Datetime, ExecutionError, ExecutionId, InvocationTarget, KeyValue, OccurrenceId, PrincipalKind,
    PrincipalRef,
};

/// Stringify a [`PrincipalRef`] into an audit `subject` per ADR-0016
/// §Field conventions (e.g. `"service:wasmos-chronos"`,
/// `"user:alice"`). Kept module-local — mirrors the same helper in
/// `procedures.rs`; if a third site needs the same shape, promote to
/// a shared `types::PrincipalRef` method.
pub(super) fn principal_subject(p: &PrincipalRef) -> String {
    format!("{kind}:{id}", kind = principal_kind_str(&p.kind), id = p.id)
}

/// Kebab-case name for a [`PrincipalKind`]. Same wire form the
/// serde tag uses; shared between the audit `subject` renderer above
/// and the metrics `subject_kind` field on `DenialKey` so audit and
/// metrics rows for the same denial agree on the kind label.
pub(super) fn principal_kind_str(kind: &PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    }
}

/// Derive the ADR-0012-grammar capability string for dispatching
/// this target. `service` targets produce
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`. Other
/// target kinds return a shape parallel enough for the check trait
/// to reject them cleanly.
pub(super) fn derive_dispatch_capability(target: &InvocationTarget) -> String {
    match target {
        InvocationTarget::Service(s) => {
            format!(
                "wasmos:chronos/dispatch@target={}/{}",
                s.service, s.operation
            )
        }
        InvocationTarget::Component(c) => format!(
            "wasmos:chronos/dispatch@target=component:{}/{}",
            c.interface_name, c.function_name
        ),
        InvocationTarget::Actor(a) => format!(
            "wasmos:chronos/dispatch@target=actor:{}/{}",
            a.actor, a.message_type
        ),
    }
}

pub(super) fn build_context(
    exec_id: ExecutionId,
    occ_id: OccurrenceId,
    cancel: CancelToken,
) -> InvocationContext {
    // S1: no capability enforcement, so principal and capabilities
    // carry placeholder shapes. S2 populates them from the job's
    // execution-identity.
    //
    // The cancel token is the per-invocation one the dispatcher
    // minted + bound into the registry — cloned in so the callee
    // observes the same flag `cancel-execution` raises via the
    // registry.
    InvocationContext {
        principal: "service:wasmos-chronos".into(),
        capabilities: vec![],
        correlation_id: format!("chronos:{exec_id}"),
        operation_id: Some(format!("chronos:{occ_id}")),
        cancel,
    }
}

/// RAII guard that unbinds an execution's cancel token from the
/// registry on drop. Prevents entry leaks when the invocation path
/// panics between `bind_token` and the normal end-of-execution
/// cleanup — a panic inside `tokio::task::spawn_blocking` unwinds
/// past the `let _guard = ...` binding and the `Drop` impl still runs.
pub(super) struct UnbindOnDrop {
    pub(super) registry: Arc<ChronosCancellationRegistry>,
    pub(super) id: ExecutionId,
}
impl Drop for UnbindOnDrop {
    fn drop(&mut self) {
        self.registry.unbind(self.id);
    }
}

pub(super) fn procedure_err_to_execution_err(err: ProcedureError) -> ExecutionError {
    let (code, retryable, message) = match &err {
        ProcedureError::NotFound => ("not-found", false, "procedure not found".into()),
        ProcedureError::Unauthorized => ("unauthorized", false, "unauthorized".into()),
        ProcedureError::InvalidArgument(s) => ("invalid-argument", false, s.clone()),
        ProcedureError::Conflict(s) => ("conflict", true, s.clone()),
        ProcedureError::Internal(s) => ("internal", true, s.clone()),
    };
    ExecutionError {
        domain: "target".into(),
        code: code.into(),
        message,
        retryable,
        retry_after: None,
        details: vec![KeyValue {
            key: "procedure-error".into(),
            value: format!("{err:?}"),
        }],
    }
}

pub(super) fn add_duration(t: Datetime, d: crate::types::Duration) -> Datetime {
    let total_secs = t
        .seconds
        .saturating_add(i64::try_from(d.seconds).unwrap_or(i64::MAX));
    let total_nanos = t.nanoseconds.saturating_add(d.nanoseconds);
    let overflow_secs = i64::from(total_nanos / 1_000_000_000);
    Datetime {
        seconds: total_secs.saturating_add(overflow_secs),
        nanoseconds: total_nanos % 1_000_000_000,
    }
}
