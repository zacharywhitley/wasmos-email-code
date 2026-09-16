//! Execution backend trait — the concrete-core integration surface
//! for the Execution Substrate Interface.
//!
//! A backend is the thing that actually advances guest state.  In
//! Phase 3 the only callers are unit tests (via scripted or null
//! backends); Phase 4 will supply a `V86CoreBackend` that drives
//! `v86-core`'s interpreter through this trait.
//!
//! The substrate [`super::executor::ExecutionController`] owns
//! backends keyed by `machine_id` and invokes them once per `run`
//! or `step` call.  The backend reports a structured
//! [`BackendOutcome`] which the controller translates into a
//! [`super::types::RunResult`] + lifecycle transition.
//!
//! ## Why a trait
//!
//! * Lets Phase 3 be fully tested without touching v86-core.
//! * Gives Phase 4 a stable seam for the v86-core integration.
//! * Leaves room for alternative execution cores (pure-Rust
//!   interpreter, compiled JIT, replay driver) without reopening
//!   the controller contract.

use super::events::PendingEvent;
use super::snapshot::SnapshotError;
use super::types::{FaultReport, RunRequest};

// ----------------------------------------------------------------
// BackendStopReason
// ----------------------------------------------------------------

/// Why a backend `run` or `step` yielded back to the controller.
///
/// This is the backend-internal subset of
/// [`super::types::StopReason`] — it excludes user-command reasons
/// (`Paused`, `Stopped`) which only the controller emits, and
/// excludes `StillRunning` which is a query-only status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendStopReason {
    /// Backend hit its execution budget (step / tick / wall-time).
    /// Machine stays in `Running`; the next `run` call continues.
    BudgetExhausted,
    /// Backend yielded to let the control plane drain device events.
    /// Machine stays in `Running`.
    WaitingForEvent,
    /// Guest executed HLT with interrupts enabled; waiting for an
    /// IRQ.  Machine stays in `Running` — the next `run` call will
    /// re-enter the backend, which picks up after the HLT once an
    /// interrupt has been injected.
    Halted,
    /// Guest requested shutdown (ACPI S5, firmware halt with IF=0).
    /// Controller transitions the machine to `LifecycleState::Halted`.
    GuestShutdown,
    /// Guest requested reboot (triple fault, ACPI reset).
    /// Controller transitions the machine to `LifecycleState::Halted`
    /// — the control plane must call `reset` to return to BootReady.
    GuestReboot,
    /// Backend raised a fault.  The outcome's `fault` field must
    /// carry the report; the controller rejects a `Faulted` outcome
    /// with `fault: None` as a substrate-internal failure.
    Faulted,
}

impl BackendStopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            BackendStopReason::BudgetExhausted => "budget-exhausted",
            BackendStopReason::WaitingForEvent => "waiting-for-event",
            BackendStopReason::Halted => "halted",
            BackendStopReason::GuestShutdown => "guest-shutdown",
            BackendStopReason::GuestReboot => "guest-reboot",
            BackendStopReason::Faulted => "faulted",
        }
    }
}

// ----------------------------------------------------------------
// BackendOutcome
// ----------------------------------------------------------------

/// Structured outcome of one backend invocation.
#[derive(Debug, Clone)]
pub struct BackendOutcome {
    /// Instruction / micro-op steps executed during this call.
    pub steps_executed: u64,
    /// Events processed during this call — interrupts injected,
    /// timers fired, device callbacks driven.
    pub events_processed: u64,
    /// Why the backend yielded.
    pub reason: BackendStopReason,
    /// Fault report; required iff `reason == Faulted`.
    pub fault: Option<FaultReport>,
}

impl BackendOutcome {
    /// A zero-step yield with `WaitingForEvent`.  Convenience for
    /// backends that need to surface control to the host without
    /// any guest progress.
    pub fn waiting() -> Self {
        Self {
            steps_executed: 0,
            events_processed: 0,
            reason: BackendStopReason::WaitingForEvent,
            fault: None,
        }
    }

    /// A completed slice with `BudgetExhausted`.
    pub fn budget_exhausted(steps: u64) -> Self {
        Self {
            steps_executed: steps,
            events_processed: 0,
            reason: BackendStopReason::BudgetExhausted,
            fault: None,
        }
    }

    /// A guest HLT with IF=1.
    pub fn halted() -> Self {
        Self {
            steps_executed: 0,
            events_processed: 0,
            reason: BackendStopReason::Halted,
            fault: None,
        }
    }

    pub fn guest_shutdown() -> Self {
        Self {
            steps_executed: 0,
            events_processed: 0,
            reason: BackendStopReason::GuestShutdown,
            fault: None,
        }
    }

    pub fn guest_reboot() -> Self {
        Self {
            steps_executed: 0,
            events_processed: 0,
            reason: BackendStopReason::GuestReboot,
            fault: None,
        }
    }

    /// A fault outcome.  The fault report is required.
    pub fn fault(report: FaultReport) -> Self {
        Self {
            steps_executed: 0,
            events_processed: 0,
            reason: BackendStopReason::Faulted,
            fault: Some(report),
        }
    }
}

// ----------------------------------------------------------------
// ExecutionBackend trait
// ----------------------------------------------------------------

/// The concrete-core-facing trait every execution backend implements.
///
/// Implementors are stateful — they hold whatever per-machine
/// execution state the concrete core needs (CPU registers, pending
/// event queue, translation caches, ...).  The substrate never
/// reaches into that state directly; all observability goes through
/// [`BackendOutcome`].
pub trait ExecutionBackend: Send {
    /// Execute guest code up to the budget carried by `req`.
    ///
    /// The backend must respect `req.budget_kind` / `req.budget_value`
    /// and `req.deterministic`; it may yield earlier than the budget
    /// when the guest halts, faults, or reaches an event-wait point.
    fn run(&mut self, req: &RunRequest) -> BackendOutcome;

    /// Execute exactly one atomic step of guest execution.
    ///
    /// Single-step mode is used by the controller's `step` method
    /// and by test scenarios where deterministic reproducibility is
    /// needed.  The backend must make forward progress by one step
    /// if any forward progress is possible, or return a
    /// non-`BudgetExhausted` reason if not (e.g. `Halted`).
    fn step(&mut self) -> BackendOutcome;

    /// Reset backend state to the freshly-loaded handoff.
    ///
    /// Called by the controller during `reset`.  The concrete core
    /// should discard all runtime state derived since `load_handoff`
    /// and come back ready to re-execute from the start.
    fn reset(&mut self);

    /// Deliver pending events to the backend before the next `run`
    /// / `step` call.
    ///
    /// The controller drains the per-machine
    /// [`super::dispatch::DispatchRouter`] immediately before each
    /// backend invocation and passes the collected events here.
    /// The default implementation discards the events — fine for
    /// backends that don't model interrupts (e.g. `NullBackend` and
    /// test doubles) — so adding this hook in Phase 4 doesn't break
    /// existing implementations.
    ///
    /// Phase 4+ backends (`V86CoreBackend`) override this to push
    /// interrupts through the 8259 PIC model and translate custom
    /// events into device-specific callbacks.
    fn deliver_events(&mut self, events: Vec<PendingEvent>) {
        let _ = events;
    }

    /// Stable id of this backend (e.g. `"v86-core"`).  Used for
    /// diagnostics, snapshot metadata, and cross-backend
    /// compatibility checks.  Default implementation returns
    /// `"unknown"` — Phase 5+ backends should override.
    fn backend_id(&self) -> &'static str {
        "unknown"
    }

    /// Produce a backend-defined snapshot of current machine state.
    ///
    /// Default implementation returns
    /// [`SnapshotError::UnsupportedByBackend`] — snapshot support
    /// is opt-in per backend and entirely deferred in v1 (§16).
    fn snapshot(&mut self) -> Result<Vec<u8>, SnapshotError> {
        Err(SnapshotError::UnsupportedByBackend {
            backend_id: self.backend_id().to_string(),
        })
    }

    /// Restore backend state from bytes previously produced by
    /// [`ExecutionBackend::snapshot`].
    ///
    /// Default implementation returns
    /// [`SnapshotError::UnsupportedByBackend`].
    fn restore(&mut self, bytes: &[u8]) -> Result<(), SnapshotError> {
        let _ = bytes;
        Err(SnapshotError::UnsupportedByBackend {
            backend_id: self.backend_id().to_string(),
        })
    }
}

// ----------------------------------------------------------------
// NullBackend
// ----------------------------------------------------------------

/// Do-nothing backend.  Every `run` returns `WaitingForEvent`;
/// every `step` executes one no-op step and returns
/// `BudgetExhausted`; `reset` does nothing.
///
/// Used by tests that need a registered backend but don't care
/// about its behaviour, and as a default for machines that haven't
/// had a concrete backend wired up yet.
pub struct NullBackend;

impl ExecutionBackend for NullBackend {
    fn run(&mut self, _req: &RunRequest) -> BackendOutcome {
        BackendOutcome::waiting()
    }

    fn step(&mut self) -> BackendOutcome {
        BackendOutcome::budget_exhausted(1)
    }

    fn reset(&mut self) {}

    fn backend_id(&self) -> &'static str {
        "null"
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_backend_run_returns_waiting() {
        let mut b = NullBackend;
        let req = RunRequest::unbounded("m0");
        let out = b.run(&req);
        assert_eq!(out.reason, BackendStopReason::WaitingForEvent);
        assert_eq!(out.steps_executed, 0);
    }

    #[test]
    fn null_backend_step_advances_one_step() {
        let mut b = NullBackend;
        let out = b.step();
        assert_eq!(out.reason, BackendStopReason::BudgetExhausted);
        assert_eq!(out.steps_executed, 1);
    }

    #[test]
    fn outcome_constructors_set_reason_correctly() {
        assert_eq!(
            BackendOutcome::waiting().reason,
            BackendStopReason::WaitingForEvent
        );
        assert_eq!(
            BackendOutcome::halted().reason,
            BackendStopReason::Halted
        );
        assert_eq!(
            BackendOutcome::budget_exhausted(42).steps_executed,
            42
        );
        assert_eq!(
            BackendOutcome::guest_shutdown().reason,
            BackendStopReason::GuestShutdown
        );
        assert_eq!(
            BackendOutcome::guest_reboot().reason,
            BackendStopReason::GuestReboot
        );
    }
}
