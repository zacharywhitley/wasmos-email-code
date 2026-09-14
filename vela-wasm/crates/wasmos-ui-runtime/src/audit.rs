//! Audit event surface for `wasmos-ui-runtime`.
//!
//! Events mirror the enumeration in the runtime architecture design
//! (§9 — `view-mounted` / `view-detached` / command outcomes / patch
//! gaps). Payloads are deliberately absent from the events: per design
//! doc §15.6, command payloads MUST NOT hit the default log path.

use std::sync::Arc;

/// One audit event.
///
/// Every arm is `Clone` and cheaply hashable so downstream sinks can
/// coalesce, buffer, or fan out without owning the runtime's data.
#[derive(Debug, Clone)]
pub enum AuditEvent {
    ViewMounted {
        view_id: String,
        component: String,
        projection: String,
        grant_id: String,
    },
    ViewDetached {
        view_id: String,
        reason: DetachReason,
    },
    CommandAccepted {
        view_id: String,
        name: String,
        command_id: String,
    },
    CommandRejected {
        view_id: String,
        name: String,
        code: String,
    },
    CommandConflict {
        view_id: String,
        name: String,
        expected_version: u64,
        actual_version: u64,
    },
    /// Caller invoked `MountedSession::cancel(idempotency_key)` and
    /// the actor matched a still-in-flight command with that key. The
    /// command's reply future was completed with a synthetic
    /// `rejected(code = "cancelled")` result; the guest's own
    /// eventual return value (if any) is dropped. `guest_observed`
    /// records what the guest's `cancel-command` returned — `true`
    /// when the guest reports it unwound, `false` when it didn't (or
    /// couldn't).
    CommandCancelled {
        view_id: String,
        idempotency_key: String,
        guest_observed: bool,
    },
    PatchGap {
        view_id: String,
        expected_from: u64,
        observed_from: u64,
    },
    /// Patch stream terminated with a fault. `reason` mirrors the
    /// `view-error` variant name (`"patch-gap"`, `"internal"`, …) so
    /// downstream sinks can filter without matching on strings.
    PatchStreamFaulted {
        view_id: String,
        reason: String,
    },
    ResynchronizeRequested {
        view_id: String,
        since: u64,
    },
    ResourceReleaseFailed {
        view_id: String,
        reason: String,
    },
    /// A mount request carried `continuation: some(desc)`. Recorded
    /// before dispatch so operators can trace resume-lane traffic
    /// even when the guest rejects the descriptor. `descriptor` is
    /// the opaque string the caller sent; guests define its shape.
    /// PLAN.md §11 / WIT `mount-request.continuation`.
    ContinuationAttempt {
        component: String,
        projection: String,
        descriptor: String,
    },
    /// The session actor observed a `RevocationSignal::Revoked`
    /// whose `session_id` matched its own and tore down. Recorded
    /// exactly once per actor: the first matching signal wins; a
    /// second revocation for the same session id lands in a dead
    /// subscription and fires nothing further. `reason_tag` mirrors
    /// [`wasmos_ui_runtime_core::RevocationReason::tag`] so downstream
    /// sinks can bucket without pattern-matching on the enum. See
    /// D-013 §Follows-from "Revocation channel".
    RevocationExecuted {
        view_id: String,
        reason_tag: &'static str,
        reason: String,
        at: std::time::Instant,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum DetachReason {
    /// Browser called `MountedSession::detach` explicitly.
    Explicit,
    /// Sweeper reclaimed a session that stayed detached past
    /// `retain_after_detach`.
    SweeperTimeout,
    /// Runtime shutdown released the session.
    Shutdown,
    /// Session actor exited on error.
    ActorError,
    /// The session actor observed a matching `RevocationSignal::Revoked`
    /// on the runtime-wide broadcast channel and tore down. See
    /// D-013 §Follows-from and [`AuditEvent::RevocationExecuted`] —
    /// the sibling audit event carries the structured reason.
    Revoked,
}

/// A sink that receives audit events.
///
/// Implementations MUST be non-blocking (design fork §9). A queue-based
/// impl that dispatches on a background thread is a fine fit; blocking
/// on I/O in `record` will back-pressure command dispatch.
pub trait AuditSink: Send + Sync {
    fn record(&self, event: AuditEvent);
}

/// Default sink: drops every event. Used when the builder has no sink
/// configured.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSink;

impl AuditSink for NullSink {
    fn record(&self, _: AuditEvent) {}
}

/// Sink that forwards events through `tracing` at `info!` level. Handy
/// during development; production embeds should point at a real
/// audit-log service.
#[derive(Debug, Default, Clone, Copy)]
pub struct TracingSink;

impl AuditSink for TracingSink {
    fn record(&self, event: AuditEvent) {
        tracing::info!(target: "wasmos_ui::audit", ?event);
    }
}

pub type SharedSink = Arc<dyn AuditSink>;
