//! M12b — Futures tier A public host API of [`RuntimeInstance`],
//! plus the M12e wake-side helpers (`fire_wake_on_sets`,
//! `drain_wake_for_set`, `lift_callback_handle`, `set_wake_sink`)
//! that piggy-back on the same wake_queue / wake_sink state.
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! The resolve-then-read invariant is the tier-A entry point: the
//! host mints a pair of handles via [`RuntimeInstance::future_new_pair`],
//! resolves the payload via [`RuntimeInstance::future_resolve`],
//! then the guest reads (or, in tier A where guest-side reads trap
//! on the memory copy, the host takes via
//! [`RuntimeInstance::future_take_ready`]).
//! [`RuntimeInstance::future_drop_reader`] /
//! [`RuntimeInstance::future_drop_writer`] release the ends.
//! [`RuntimeInstance::future_live_count`] introspects the handle
//! table for tests + observability.

use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::FuncHandle;
use wasmcm_ir::TypeIdx;

use crate::{waitable_event, ExportBindingKind, FutureHandle, RuntimeError};

use super::{RuntimeInstance, WakeSink};

impl RuntimeInstance {
    /// Allocate a fresh `future<T>` slot and return the packed
    /// `(readable, writable)` [`FutureHandle`] pair. `ty` is
    /// captured verbatim on the slot; tier A does not validate that
    /// it names a resolved `future<_>` type — the trampoline arms
    /// treat the ty as opaque metadata.
    #[must_use]
    pub fn future_new_pair(&mut self, ty: TypeIdx) -> (FutureHandle, FutureHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.futures.allocate(ty);
        (FutureHandle::new(r), FutureHandle::new(w))
    }

    /// Land a `future.write` from the host side: install `value` on
    /// the slot referenced by `writer`. Tier A is single-shot; a
    /// second call on the same slot returns
    /// [`RuntimeError::Unsupported`] with an `AlreadyResolved`
    /// diagnostic.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success, every
    /// waitable-set the reader end of this future is joined to is
    /// notified via the [`WakeSink`] attached with
    /// [`Self::set_wake_sink`]. A guest fiber parked on
    /// `waitable-set.wait` for such a set is auto-woken; the caller
    /// no longer has to invoke `AsyncScheduler::signal_set_ready`
    /// separately.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Already-resolved slot → `Unsupported(AlreadyResolved)`.
    pub fn future_resolve(
        &mut self,
        writer: FutureHandle,
        value: ComponentValue,
    ) -> Result<(), RuntimeError> {
        // Compute the reader-end handle from the writer bits so we can
        // look up sets subscribed via `waitable.join(reader, set)`.
        // FutureTable packs low-bit=is_writer; readable = writer & !1.
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.futures
                .write(writer.as_u32(), value)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_resolve: {e}")))?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::FUTURE_READ as u32, reader_handle);
        Ok(())
    }

    /// M12e-beta.2: attach a wake sink to this instance. The closure
    /// is invoked whenever a future / stream / subtask state change
    /// should wake a subscribing waitable-set. Callers wire it to
    /// [`AsyncScheduler::signal_set_ready`] via an
    /// `Arc<Mutex<AsyncScheduler>>`; see the module doc for the
    /// canonical setup.
    ///
    /// Replaces any previously-attached sink. Pass `None` to detach.
    pub fn set_wake_sink(&mut self, sink: Option<WakeSink>) {
        self.wake_sink = sink;
    }

    /// M12e-beta.2: resolved `opts.callback` handle for the given
    /// export, if the canon lift bound it. `None` when the export
    /// doesn't exist, isn't a Local canon lift, or declared no
    /// callback opt.
    ///
    /// Callers that want the CM `opts.callback = Some(cb)` semantics
    /// invoke the returned handle via [`HostEngine::call`] with the
    /// CM-spec-defined `[event: i32, waitable: i32, payload: i32]`
    /// arg tuple after the lift's task completes. A scheduler-aware
    /// embedder wires this to
    /// [`AsyncScheduler::spawn_with_callback`]'s on-complete closure
    /// so the callback fires automatically on task return.
    ///
    /// Beta.2 does not automate the invocation from inside the
    /// runtime — the callback-surface closure has no engine handle,
    /// so the runtime cannot fire the callback itself. The
    /// scheduler-attached-embedder pattern (see the beta.2 tests)
    /// closes this by locking the scheduler mutex from the on-
    /// complete callback and calling `engine.call` with the handle
    /// this API returns.
    #[must_use]
    pub fn lift_callback_handle(&self, export_name: &str) -> Option<FuncHandle> {
        let binding = self.exports.get(export_name)?;
        if let ExportBindingKind::Local(l) = &binding.kind {
            l.canon_opts.callback
        } else {
            None
        }
    }

    /// M12e-beta.2 internal: fire the wake sink on every set in
    /// `sets` (host-side path — out-of-fiber). When called from
    /// inside a scheduler-managed fiber, use
    /// [`crate::scheduler::sched::signal_set`] instead so the wake
    /// suspends into the scheduler naturally.
    pub(crate) fn fire_wake_on_sets(&self, sets: &[u32], ordinal: u32, payload: u32) {
        if sets.is_empty() {
            return;
        }
        // Prefer the in-fiber path when the calling stack is inside a
        // scheduler-managed fiber. This is critical for correctness:
        // an in-fiber caller cannot lock the scheduler mutex (the
        // outer `sched.run_until_idle()` is holding it), so the sink
        // closure would deadlock.
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            for set in sets {
                let _ = crate::scheduler::sched::signal_set(*set, ordinal, payload);
            }
            return;
        }
        // M12e-alpha: enqueue on the per-instance wake queue so a
        // call_export_async_core loop that hits CALLBACK_CODE_WAIT on
        // this set can drain the wake locally. Non-exclusive with the
        // external wake_sink — a smart embedder may have both, and
        // both should observe the wake.
        {
            let mut q = self.wake_queue.lock();
            for set in sets {
                q.entry(*set)
                    .or_default()
                    .push_back((ordinal, payload, 0));
            }
        }
        if let Some(sink) = &self.wake_sink {
            for set in sets {
                sink(*set, ordinal, payload);
            }
        }
    }

    /// M12e-alpha: pop the oldest queued wake for `set_handle`, or
    /// `None` if no wake is ready. Returned tuple is
    /// `(ordinal, waitable_handle, code)` matching the guest's
    /// `callback(event0, event1, event2)` signature — `code` is 0 at
    /// this tier because `fire_wake_on_sets` doesn't carry a return-
    /// code (guests that need it will re-issue the read after wake).
    pub(crate) fn drain_wake_for_set(&self, set_handle: u32) -> Option<(u32, u32, u32)> {
        let mut q = self.wake_queue.lock();
        let entry = q.get_mut(&set_handle)?;
        let out = entry.pop_front();
        if entry.is_empty() {
            q.remove(&set_handle);
        }
        out
    }

    /// Land a `future.read` from the host side: consume the slot's
    /// resolved value. Tier A "resolve-then-read invariant" — a
    /// slot that has not been resolved traps with
    /// `Unsupported(ReadPending)`.
    ///
    /// Consumes the payload — a second call on the same slot
    /// returns `Unsupported(AlreadyConsumed)`.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Pending slot → `Unsupported(ReadPending)`.
    /// - Already-consumed slot → `Unsupported(AlreadyConsumed)`.
    pub fn future_take_ready(
        &mut self,
        reader: FutureHandle,
    ) -> Result<ComponentValue, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .read(reader.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_take_ready: {e}")))
    }

    /// Release the readable end of a future slot. When both ends
    /// have dropped, the slot itself is retired (grow-only table —
    /// the ordinal stays allocated so a leaked handle trips
    /// `StaleHandle` cleanly rather than aliasing).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_reader(
        &mut self,
        reader: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_reader: {e}")))
    }

    /// Release the writable end of a future slot. Symmetric to
    /// [`Self::future_drop_reader`].
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_writer(
        &mut self,
        writer: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(writer.as_u32(), false)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_writer: {e}")))
    }

    /// Number of currently-live future slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn future_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.futures.live_count()
    }
}
