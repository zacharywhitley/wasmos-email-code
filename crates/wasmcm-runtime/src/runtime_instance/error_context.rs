//! M12a — error-context host-facing surface of [`RuntimeInstance`].
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! These three methods mirror `canon error-context.{new,debug-
//! message,drop}` at the host boundary. They are the counterpart
//! to the guest-side trampolines synthesised by
//! `Runtime::synthesize_error_context_*_trampoline`; both routes
//! land on the same per-instance `ErrorContextTable` so host and
//! guest calls interleave over one identity space.

use alloc::string::String;

use crate::RuntimeError;

use super::RuntimeInstance;

impl RuntimeInstance {
    /// Register a fresh error-context handle whose debug-message
    /// payload is `msg`, returning the guest-visible handle.
    ///
    /// Handles are `u32` slot indices — the canon spec prescribes no
    /// generation-tracking for error-context, so a stale reuse is
    /// distinguishable only by the slot-vacant check inside
    /// [`Self::error_context_debug_message`] / [`Self::drop_error_context`].
    pub fn new_error_context(&mut self, msg: String) -> u32 {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.insert(Some(msg))
    }

    /// Read the debug-message payload for `handle`.  Returns an empty
    /// string if the slot exists but was minted by a canon-side
    /// `error-context.new` whose guest-memory payload lift is deferred
    /// to the M12a.2 follow-up.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] with a "out of range" or "already
    /// dropped" detail if `handle` does not name a live slot.
    pub fn error_context_debug_message(&self, handle: u32) -> Result<String, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.error_contexts.debug_message(handle)
    }

    /// Drop the slot at `handle`, releasing its payload and enqueuing
    /// the index for later reuse.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] on an out-of-range or
    /// already-dropped handle.
    pub fn drop_error_context(&mut self, handle: u32) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.drop_handle(handle)
    }

    /// Number of currently-live error-context handles.  Used by the
    /// M12a smoke tests to assert insert / drop round-trip
    /// arithmetic.
    #[must_use]
    pub fn error_context_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.error_contexts.live_count()
    }
}
