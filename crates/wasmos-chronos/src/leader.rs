//! Leader-view seam — a `Send + Sync` trait whose `is_leader()`
//! method the planner (and any other per-tick writer) consults to
//! decide whether to advance the store on this replica.
//!
//! # Why a trait
//!
//! Chronos itself has no consensus. Single-node and native-embedded
//! deployments are always leader; the default
//! [`NullLeaderView`] returns `true` unconditionally so those callers
//! observe zero behavior change. Distributed deployments (see
//! [`wasmos-chronos-openraft-store`]) publish a real view backed by
//! their raft node's `is_leader` metric; a follower's planner reads
//! `false` and short-circuits before touching the store, avoiding a
//! rejected `Conflict("not leader")` write on every tick.
//!
//! # Late-swap
//!
//! [`LeaderViewSlot`] mirrors the existing
//! [`crate::dispatcher::ProcedureDispatcherSlot`] shape — a shared
//! `Arc<Mutex<Arc<dyn LeaderView>>>` so an embedder whose consensus
//! backend attaches *after* Chronos-boot can late-swap the view
//! without reconstructing the planner. Chronos reads the current
//! view via a short-lived lock at the top of each write-side tick;
//! the critical section is one atomic load, so mid-tick contention
//! is negligible.
//!
//! A swap that flips leader→follower during a running tick does not
//! cancel the tick in flight — the raft actor will still refuse the
//! write with `Conflict`, matching the pre-`LeaderView` fail-safe
//! behavior. Only *subsequent* ticks are skipped. The point of
//! [`LeaderView`] is eliminating the *steady-state* wasted-write
//! stream from followers, not racing correctness (which the store
//! already guarantees via epoch fencing — see the
//! `wasmos-chronos-openraft-store` README).
//!
//! [`wasmos-chronos-openraft-store`]: https://github.com/wasmos/wasmos-chronos-openraft-store

use std::sync::{Arc, Mutex};

/// Reports whether this replica is currently the write-authoritative
/// leader.
///
/// Implementations MUST be cheap (planner and any future gated tick
/// call it every period) and MUST be `Send + Sync` (the slot lives
/// behind an `Arc<Mutex<..>>` shared across tokio tasks).
pub trait LeaderView: Send + Sync {
    /// `true` iff this replica should perform write-side ticks. The
    /// default single-node view returns `true` unconditionally; a
    /// consensus-backed view returns `true` only while its underlying
    /// raft (or equivalent) node reports leader state.
    fn is_leader(&self) -> bool;
}

/// Default zero-config [`LeaderView`] — always leader. Used by
/// single-node deployments and by every existing test path so wiring
/// the trait in is a no-op absent an explicit override.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullLeaderView;

impl LeaderView for NullLeaderView {
    fn is_leader(&self) -> bool {
        true
    }
}

/// Shared, late-swappable slot for the [`LeaderView`]. Same shape as
/// [`crate::dispatcher::ProcedureDispatcherSlot`] — an
/// `Arc<Mutex<Arc<dyn LeaderView>>>` so an embedder whose consensus
/// backend attaches *after* Chronos-boot (Raft node comes up on a
/// dedicated thread; the wire only lands once the outer runtime
/// finishes assembly) can swap in a real view without rebuilding the
/// planner.
pub type LeaderViewSlot = Arc<Mutex<Arc<dyn LeaderView>>>;

/// Construct a fresh [`LeaderViewSlot`] wrapping the given view.
#[must_use]
pub fn new_leader_view_slot(initial: Arc<dyn LeaderView>) -> LeaderViewSlot {
    Arc::new(Mutex::new(initial))
}

/// Convenience: construct a slot pre-populated with
/// [`NullLeaderView`]. Used by the planner's default constructor
/// path so callers who never touch [`InstallOptions::leader_view`]
/// see zero shape change.
///
/// [`InstallOptions::leader_view`]: crate::install::InstallOptions::leader_view
#[must_use]
pub fn null_leader_view_slot() -> LeaderViewSlot {
    new_leader_view_slot(Arc::new(NullLeaderView))
}

/// Read the current leader flag out of a slot with a short-lived
/// lock — collapses the `lock().expect(..).is_leader()` pattern
/// every gated caller would otherwise open-code.
///
/// Poisoning panics with a descriptive message so operators can
/// distinguish a poisoned slot from a normal `false` return.
///
/// # Panics
///
/// Panics if the slot's mutex is poisoned — a poisoned slot is a
/// process-level bug (only a panic while holding the lock produces
/// one), so surfacing it as a panic here rather than a silent
/// `false` return is the intentional operator signal.
#[must_use]
pub fn slot_is_leader(slot: &LeaderViewSlot) -> bool {
    slot.lock()
        .expect("chronos leader-view slot poisoned")
        .is_leader()
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn null_leader_view_is_always_leader() {
        assert!(NullLeaderView.is_leader());
    }

    #[test]
    fn slot_reads_current_view_after_swap() {
        struct Toggle(Arc<AtomicBool>);
        impl LeaderView for Toggle {
            fn is_leader(&self) -> bool {
                self.0.load(Ordering::Acquire)
            }
        }
        let flag = Arc::new(AtomicBool::new(false));
        let slot = new_leader_view_slot(Arc::new(Toggle(Arc::clone(&flag))));
        assert!(!slot_is_leader(&slot));
        flag.store(true, Ordering::Release);
        assert!(slot_is_leader(&slot));

        // Swap in a completely different view via the slot's Mutex —
        // matches the ProcedureDispatcherSlot late-swap contract.
        *slot.lock().unwrap() = Arc::new(NullLeaderView);
        assert!(slot_is_leader(&slot));
    }
}
