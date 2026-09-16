//! Accounting and lifecycle observability — Phase 5 of the
//! Execution Substrate Interface.
//!
//! Two public types:
//!
//!   * [`LifecycleTransition`] — one recorded state-machine move,
//!     kept in a bounded per-machine ring buffer on the
//!     [`super::executor::ExecutionController`].
//!
//!   * [`AccountingReport`] — read-only projection of a machine's
//!     cumulative execution metrics, assembled on demand from the
//!     instance record + transition log.  Matches the "accounting
//!     outputs" listed in §14.3 (steps / interrupts / faults /
//!     virtual ticks / last stop reason) plus the recent-transition
//!     history from §23.2.7.
//!
//! The execution controller records a transition every time it
//! moves a machine between lifecycle states:
//!
//!   * `Declared → Instantiated` at instantiation
//!   * `Instantiated → BootReady` at handoff load
//!   * `BootReady → Running` at first run entry
//!   * `Running ⇄ Paused` on pause/resume
//!   * `Running → Halted / Faulted` on terminal backend outcomes
//!   * `* → BootReady` on reset (logged as a single transition
//!     even though the state machine goes via `Resetting`)
//!   * `* → Stopped` on stop

use super::types::{LifecycleState, StopReason};

/// Maximum number of lifecycle transitions the controller keeps in
/// its per-machine ring buffer.  64 is enough to capture a typical
/// boot sequence plus the first dozen pause/resume/reset cycles
/// without unbounded memory growth.
pub const TRANSITION_LOG_CAPACITY: usize = 64;

/// Maximum number of free-form diagnostic notes the controller keeps
/// per machine.  Host-side observers (wedge detectors, post-panic
/// loops, OVMF spin-patchers) use `record_note` to deposit structured
/// observations here without needing new first-class fields in
/// [`crate::substrate::AccountingState`].
pub const NOTE_LOG_CAPACITY: usize = 32;

// ----------------------------------------------------------------
// LifecycleTransition
// ----------------------------------------------------------------

/// One recorded lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleTransition {
    pub from: LifecycleState,
    pub to: LifecycleState,
    /// Cumulative steps executed at the moment of the transition.
    /// Determinism-friendly timestamp — independent of wall clock.
    pub at_step: u64,
    /// Optional free-form annotation (e.g. `"reset"`, `"shutdown"`).
    pub note: Option<String>,
}

impl LifecycleTransition {
    pub fn new(from: LifecycleState, to: LifecycleState, at_step: u64) -> Self {
        Self { from, to, at_step, note: None }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

// ----------------------------------------------------------------
// AccountingReport
// ----------------------------------------------------------------

/// Read-only projection of a machine's cumulative execution metrics.
///
/// Produced by
/// [`super::executor::ExecutionController::accounting_report`] on
/// demand from the instance record + transition log.  Consumers
/// include diagnostics dumps, WIT exports, and future tracing
/// subsystems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingReport {
    pub machine_id: String,
    pub backend_id: String,
    pub lifecycle_state: LifecycleState,
    /// Cumulative instruction / micro-op steps executed over the
    /// machine's lifetime.
    pub total_steps: u64,
    /// Total interrupts / events delivered to the backend.
    pub total_interrupts: u64,
    /// Total faults raised by the backend.
    pub total_faults: u64,
    /// Virtual tick count (if the backend models virtual time).
    pub virtual_ticks: u64,
    /// Stop reason of the most recently terminated `run` / `step`.
    pub last_stop_reason: Option<StopReason>,
    /// Recent lifecycle transitions in chronological order
    /// (oldest first).  Bounded by
    /// [`TRANSITION_LOG_CAPACITY`] entries.
    pub recent_transitions: Vec<LifecycleTransition>,
    /// Free-form diagnostic notes recorded by host-side observers
    /// (wedge detectors, OVMF spin-patchers, etc.).  Oldest first;
    /// bounded by [`NOTE_LOG_CAPACITY`] entries.
    pub recent_notes: Vec<String>,
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_transition_builder() {
        let t = LifecycleTransition::new(
            LifecycleState::BootReady,
            LifecycleState::Running,
            0,
        )
        .with_note("run-entry");
        assert_eq!(t.from, LifecycleState::BootReady);
        assert_eq!(t.to, LifecycleState::Running);
        assert_eq!(t.at_step, 0);
        assert_eq!(t.note.as_deref(), Some("run-entry"));
    }

    #[test]
    fn transition_log_capacity_is_sixty_four() {
        // Sanity-check the default capacity; regression guard
        // against accidental tuning.
        assert_eq!(TRANSITION_LOG_CAPACITY, 64);
    }
}
