//! M12e-alpha — Waitable-set public host API of [`RuntimeInstance`].
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! Mirrors the M12b futures shape: thin lock+delegate wrappers
//! over [`crate::WaitableSetTable`]. `waitable_set_wait` returns
//! `RuntimeError::Unsupported` unconditionally in alpha — the
//! scheduler M12e-beta lands is the unblock. See
//! `docs/m12e-scheduler-design.md` for the full alpha/beta split.
//!
//! These wrappers exist primarily for tests + observability; a
//! production embedder that wants to exercise the state-only
//! primitives from the host side (rather than via a guest core
//! module's canon imports) uses them directly.

use crate::{RuntimeError, WaitableSetError, WaitableSetHandle};

use super::RuntimeInstance;

impl RuntimeInstance {
    /// Allocate a fresh waitable set. Returns its opaque host-side
    /// handle.
    #[must_use]
    pub fn waitable_set_new(&mut self) -> WaitableSetHandle {
        let mut reg = self.resources.registry.lock();
        WaitableSetHandle::new(reg.waitable_sets.allocate())
    }

    /// Push a `waitable` handle onto the set at `set`. Alpha:
    /// state-only push; the waitable u32 is opaque to alpha (beta
    /// will need a `WaitableKind` tag so wake events can route).
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(JoinOnStaleSet)`.
    pub fn waitable_set_join(
        &mut self,
        set: WaitableSetHandle,
        waitable: u32,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .join(set.as_u32(), waitable)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_join: {e}")))
    }

    /// Non-blocking poll. Alpha returns `Ok(None)` unconditionally
    /// for a live set (no wake-side wired). Beta returns
    /// `Ok(Some((ordinal, payload)))` when a joined waitable is
    /// Ready.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_poll(
        &self,
        set: WaitableSetHandle,
    ) -> Result<Option<(u32, u32)>, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .poll(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_poll: {e}")))
    }

    /// Blocking wait.
    ///
    /// - **M12e-beta.1 in-fiber**: when called from inside a fiber
    ///   managed by [`crate::scheduler::AsyncScheduler`] this
    ///   suspends the fiber into the scheduler's park queue for
    ///   `set` and resumes with the `(ordinal, payload)` of the
    ///   event that fired.
    /// - **Out-of-fiber**: traps with a
    ///   `WaitRequiresScheduler` diagnostic — the alpha
    ///   refuse-to-degrade contract for guests that reach `wait`
    ///   without a scheduler on the stack.
    ///
    /// # Errors
    /// - `Unsupported(StaleHandle)` for a released set handle.
    /// - `Unsupported(WaitRequiresScheduler)` when no scheduler is
    ///   on the stack.
    pub fn waitable_set_wait(
        &self,
        set: WaitableSetHandle,
    ) -> Result<(u32, u32), RuntimeError> {
        // Handle validation first so a stale handle surfaces its own
        // crisp diagnostic regardless of scheduler context.
        {
            let reg = self.resources.registry.lock();
            if !reg.waitable_sets.is_live(set.as_u32()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "waitable_set_wait: {}",
                    WaitableSetError::StaleHandle { raw: set.as_u32() }
                )));
            }
        }
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            return crate::scheduler::sched::wait_on_set(set.as_u32()).map_err(|e| {
                RuntimeError::Unsupported(alloc::format!("waitable_set_wait: {e}"))
            });
        }
        Err(RuntimeError::Unsupported(alloc::format!(
            "waitable_set_wait: {}",
            WaitableSetError::WaitRequiresScheduler
        )))
    }

    /// Drop a waitable set. Alpha refuses non-empty sets.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    /// - Non-empty set → `Unsupported(DropNonEmpty)`.
    pub fn waitable_set_drop(
        &mut self,
        set: WaitableSetHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .drop_set(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_drop: {e}")))
    }

    /// Number of currently-live waitable sets on this instance.
    /// Exposed for tests + observability.
    #[must_use]
    pub fn waitable_set_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.waitable_sets.live_count()
    }

    /// Number of waitables currently joined to `set`. Exposed for
    /// tests.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_joined_count(
        &self,
        set: WaitableSetHandle,
    ) -> Result<usize, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .joined_count(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_joined_count: {e}")))
    }
}
