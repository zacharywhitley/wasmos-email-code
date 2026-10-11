//! Mid-decode cancel signal.
//!
//! [`CancelSignal`] is a cheap `Clone` wrapper around
//! `Arc<AtomicBool>`. Producers create one, hand clones to
//! long-running [`crate::Session::generate_cancellable`] calls,
//! and flip it from another thread when the work should stop.
//! Engines that support mid-decode cancellation poll the flag
//! between decode steps and return `Finish(Cancelled)` per §50.
//!
//! # Difference from `Generation::cancel`
//!
//! [`crate::Generation::cancel`] is a post-decode signal — it
//! short-circuits event emission from an already-computed batch.
//! Backends that materialize their whole output before returning
//! a `Generation` (the default `Backend::generate` shape in
//! `cognition-ggml-adapter`) cannot honor `Generation::cancel`
//! mid-decode because decode is done by the time the
//! `Generation` exists.
//!
//! `CancelSignal` closes that gap: the signal is threaded INTO
//! `generate_cancellable`, so a backend can observe it inside
//! its decode loop.
//!
//! Callers who don't need cancellation continue to use the
//! plain `Session::generate` / `Backend::generate` methods —
//! the cancellable variants have default impls that delegate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Cheap-clone cancel flag. Cloning shares state with the
/// original — flipping one flips all.
#[derive(Debug, Clone, Default)]
pub struct CancelSignal {
    flag: Arc<AtomicBool>,
}

impl CancelSignal {
    /// Fresh signal in the un-cancelled state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fire cancellation. Idempotent — repeated calls are
    /// no-ops.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// True if [`cancel`](Self::cancel) has been called on
    /// this signal (or any clone).
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_signal_is_not_cancelled() {
        assert!(!CancelSignal::new().is_cancelled());
    }

    #[test]
    fn cancel_flips_flag() {
        let s = CancelSignal::new();
        s.cancel();
        assert!(s.is_cancelled());
    }

    #[test]
    fn clones_share_state() {
        let a = CancelSignal::new();
        let b = a.clone();
        assert!(!b.is_cancelled());
        a.cancel();
        assert!(b.is_cancelled());
    }

    #[test]
    fn cancel_is_idempotent() {
        let s = CancelSignal::new();
        s.cancel();
        s.cancel();
        assert!(s.is_cancelled());
    }
}
