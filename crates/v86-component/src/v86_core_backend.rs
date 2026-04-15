//! V86CoreBackend — Phase 6 execution backend wrapping `v86-core`'s
//! interpreter.
//!
//! This is the concrete
//! [`crate::substrate::ExecutionBackend`] that lets the
//! [`crate::substrate::ExecutionController`] drive the existing
//! `v86-core` interpreter.  Until this landed, every substrate
//! test had to use scripted / null backends; with
//! [`V86CoreBackend`] the substrate can actually run guest code.
//!
//! ## Scope (Phase 6)
//!
//! This module provides the *backend seam* only:
//!
//!   * `run` / `step` drive `v86cpu::main_loop` in a budget-bounded
//!     loop and translate `in_hlt` / `RESET_REQUESTED` into the
//!     corresponding [`BackendStopReason`]s.
//!   * `reset` calls `v86cpu::reset_cpu`.
//!   * `deliver_events` pumps [`PendingEvent::Interrupt`]s through
//!     `pic::set_irq`, so host-side injectors (like the network
//!     bridge) can raise IRQs via the substrate.
//!
//! The existing `main.rs` interpreter loop is **not** rewritten in
//! this phase — it continues to call `v86cpu::main_loop` directly
//! and drive the net_bridge tick, UART tick, and the various
//! wedge/panic/reset detectors inline.  Flipping `main.rs` over to
//! use the substrate controller as its outer loop is the next step
//! and needs a dedicated commit.
//!
//! ## Why the backend is global
//!
//! `v86-core`'s interpreter state lives in module-level globals
//! (CPU registers, memory, PIC, etc.).  Constructing a
//! `V86CoreBackend` therefore does not allocate per-machine state —
//! it is a zero-size type that dispatches into the globals.  The
//! substrate is still correct because the backend registry is
//! keyed by `machine_id`, and only one v86-core machine runs at a
//! time in the current host.  A future multi-machine host would
//! need to virtualise v86-core's globals first.

use std::sync::atomic::Ordering;

use v86_core::cpu::{cpu as v86cpu, global_pointers, pic};
use v86_devices::stubs::RESET_REQUESTED;

use crate::substrate::{
    BackendOutcome, BackendStopReason, BudgetKind, ExecutionBackend, PendingEvent,
    RunRequest,
};

/// Backend id reported by [`V86CoreBackend::backend_id`].  Stable
/// across host versions; used in [`crate::substrate::SnapshotMetadata`]
/// to refuse cross-backend snapshots.
pub const BACKEND_ID: &str = "v86-core";

/// Default number of `v86cpu::main_loop` ticks per `run` call when
/// the caller asks for [`BudgetKind::None`].  One tick advances
/// up to ~100k guest instructions in the interpreter, so this keeps
/// each substrate slice short enough for the control plane to
/// interleave host work (net_bridge drain, stdin poll) between
/// runs.
const DEFAULT_UNBOUNDED_TICKS: u64 = 1;

// ----------------------------------------------------------------
// V86CoreBackend
// ----------------------------------------------------------------

/// Zero-size adapter that implements [`ExecutionBackend`] by
/// dispatching into `v86-core`'s interpreter globals.
pub struct V86CoreBackend;

impl V86CoreBackend {
    pub const fn new() -> Self {
        Self
    }

    /// Advance the interpreter by one `v86cpu::main_loop` tick and
    /// classify what happened.
    ///
    /// # Safety
    ///
    /// Caller must ensure `v86-core`'s interpreter has been
    /// initialised (guest memory allocated, a boot handoff applied)
    /// before the first call.  The substrate's
    /// [`crate::substrate::ExecutionController`] guarantees this by
    /// refusing to `run` a machine that hasn't reached `BootReady`.
    unsafe fn tick_once(&mut self) -> BackendStopReason {
        // Check for guest-requested reset BEFORE running.  A
        // pending reset means we should yield immediately so the
        // control plane can call our `reset` hook.
        if RESET_REQUESTED.load(Ordering::Relaxed) {
            RESET_REQUESTED.store(false, Ordering::Relaxed);
            return BackendStopReason::GuestReboot;
        }

        v86cpu::main_loop();

        // Halt detection: guest executed HLT and the interpreter
        // flipped `in_hlt`.  The next `run` call will re-enter the
        // main_loop and either resume (if an interrupt was
        // injected) or HLT again.
        if *global_pointers::in_hlt {
            return BackendStopReason::Halted;
        }

        BackendStopReason::BudgetExhausted
    }
}

impl Default for V86CoreBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutionBackend for V86CoreBackend {
    fn run(&mut self, req: &RunRequest) -> BackendOutcome {
        // Translate the substrate's budget into an interpreter
        // tick count.  v86cpu::main_loop is internally budgeted
        // (each call advances by a fixed number of guest
        // instructions), so "steps" and "virtual-ticks" both map
        // to tick counts here.  A future refinement could treat
        // them differently once v86-core exposes a finer step
        // counter.
        let max_ticks = match req.budget_kind {
            BudgetKind::None => DEFAULT_UNBOUNDED_TICKS,
            BudgetKind::Steps => req.budget_value.max(1),
            BudgetKind::VirtualTicks => req.budget_value.max(1),
            BudgetKind::WallTime => DEFAULT_UNBOUNDED_TICKS,
        };

        let mut ticks = 0u64;
        let mut reason = BackendStopReason::BudgetExhausted;
        while ticks < max_ticks {
            let r = unsafe { self.tick_once() };
            ticks += 1;
            if !matches!(r, BackendStopReason::BudgetExhausted) {
                reason = r;
                break;
            }
        }

        BackendOutcome {
            steps_executed: ticks,
            events_processed: 0,
            reason,
            fault: None,
        }
    }

    fn step(&mut self) -> BackendOutcome {
        let reason = unsafe { self.tick_once() };
        BackendOutcome {
            steps_executed: 1,
            events_processed: 0,
            reason,
            fault: None,
        }
    }

    fn reset(&mut self) {
        unsafe {
            v86cpu::reset_cpu();
        }
        RESET_REQUESTED.store(false, Ordering::Relaxed);
    }

    fn backend_id(&self) -> &'static str {
        BACKEND_ID
    }

    /// Deliver pending events to the interpreter.
    ///
    /// [`PendingEvent::Interrupt`] entries are pushed through
    /// `pic::set_irq` so the next `main_loop` call picks them up
    /// via the normal IRQ path.  [`PendingEvent::Custom`] entries
    /// are logged but not delivered — v1 has no typed channel for
    /// them.
    ///
    /// Note: the existing `v86-devices` modules (PIT, UART, NE2000)
    /// raise their own IRQs via `pic::set_irq` directly from inside
    /// their device handlers, so they do not need to flow through
    /// this path.  `deliver_events` is for substrate-external
    /// injectors — e.g. a host-side component that models a virtual
    /// IRQ line the interpreter's devices don't know about.
    fn deliver_events(&mut self, events: Vec<PendingEvent>) {
        for event in events {
            match event {
                PendingEvent::Interrupt(pi) => {
                    pic::set_irq(pi.irq);
                }
                PendingEvent::Custom { source, kind } => {
                    eprintln!(
                        "v86-core backend: ignoring custom event {}:{}",
                        source, kind,
                    );
                }
            }
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // These tests verify the backend compiles and its adapter
    // layer (construction, backend_id, deliver_events with empty
    // slice) works without touching v86-core's globals.  Tests
    // that actually call `run` / `step` / `reset` would segfault
    // on the host target because v86-core's global interpreter
    // state is not initialised in unit-test context — those
    // scenarios are exercised through main.rs end-to-end integration.

    #[test]
    fn construction_and_backend_id() {
        let b = V86CoreBackend::new();
        assert_eq!(b.backend_id(), "v86-core");
    }

    #[test]
    fn default_matches_new() {
        let _b: V86CoreBackend = Default::default();
    }

    #[test]
    fn deliver_empty_events_is_noop() {
        let mut b = V86CoreBackend::new();
        b.deliver_events(Vec::new());
    }

    #[test]
    fn backend_is_zero_sized() {
        assert_eq!(std::mem::size_of::<V86CoreBackend>(), 0);
    }

    #[test]
    fn exported_backend_id_constant_matches() {
        assert_eq!(BACKEND_ID, "v86-core");
        assert_eq!(V86CoreBackend::new().backend_id(), BACKEND_ID);
    }
}
