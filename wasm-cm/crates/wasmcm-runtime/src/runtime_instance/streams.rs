//! M12d — Streams tier A public host API of [`RuntimeInstance`].
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! Tier A's payload path is host-driven: the host mints a pair of
//! handles via [`RuntimeInstance::stream_new_pair`] (default
//! capacity) or [`RuntimeInstance::stream_new_pair_with_capacity`],
//! pushes items via [`RuntimeInstance::stream_write_host`], drops
//! the writable end via [`RuntimeInstance::stream_drop_writer`] to
//! signal end-of-stream, and drains via
//! [`RuntimeInstance::stream_read_host`] until the reader observes
//! the CLOSED status. Guest-side trampolines can observe status
//! words (CLOSED / BLOCKED) but tier A cannot lift/lower payload
//! into guest memory — see the per-op trampoline notes.

use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
use wasmcm_ir::TypeIdx;

use crate::{waitable_event, RuntimeError, StreamHandle, StreamTable};

use super::RuntimeInstance;

impl RuntimeInstance {
    /// Allocate a fresh `stream<T>` slot with the default ring-
    /// buffer capacity and return the packed `(readable, writable)`
    /// [`StreamHandle`] pair.
    #[must_use]
    pub fn stream_new_pair(&mut self, ty: TypeIdx) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate(ty);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Same as [`Self::stream_new_pair`] but with an explicit ring-
    /// buffer capacity — tests use this to make back-pressure
    /// observable at small item counts.
    #[must_use]
    pub fn stream_new_pair_with_capacity(
        &mut self,
        ty: TypeIdx,
        capacity: usize,
    ) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate_with_capacity(ty, capacity);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Host-driven push into the ring buffer. Returns the number of
    /// items actually accepted — a short count means the buffer
    /// filled mid-push and the caller has back-pressure information
    /// equivalent to the `{count, status}` word.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success (accepted > 0),
    /// every waitable-set the reader end of this stream is joined to
    /// is notified via the [`super::WakeSink`] — a guest fiber
    /// parked on `waitable-set.wait` for such a set auto-wakes.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Writer already dropped → `Unsupported(WriterDropped)`.
    pub fn stream_write_host(
        &mut self,
        writer: StreamHandle,
        items: impl IntoIterator<Item = ComponentValue>,
    ) -> Result<usize, RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let (accepted, subscribed_sets) = {
            let mut reg = self.resources.registry.lock();
            let accepted = reg
                .streams
                .push(writer.as_u32(), items)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_write_host: {e}")))?;
            let sets = if accepted > 0 {
                reg.waitable_sets.sets_for(reader_handle)
            } else {
                Vec::new()
            };
            (accepted, sets)
        };
        self.fire_wake_on_sets(
            &subscribed_sets,
            waitable_event::STREAM_READ as u32,
            reader_handle,
        );
        Ok(accepted)
    }

    /// Host-driven drain from the ring buffer. Pops up to `max`
    /// items off the front (FIFO). Returns an empty vec when the
    /// buffer is drained; callers who want to distinguish "empty and
    /// writer-alive" from "empty and closed" consult
    /// [`Self::stream_is_closed`] after a short drain.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Reader already dropped → `Unsupported(ReaderDropped)`.
    pub fn stream_read_host(
        &mut self,
        reader: StreamHandle,
        max: usize,
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .pop(reader.as_u32(), max)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_read_host: {e}")))
    }

    /// Release the readable end of a stream slot. When both ends
    /// have dropped the slot itself is retired (grow-only table —
    /// the ordinal stays allocated).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_reader(&mut self, reader: StreamHandle) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_drop_reader: {e}")))
    }

    /// Release the writable end of a stream slot. Symmetric to
    /// [`Self::stream_drop_reader`]; a subsequent
    /// [`Self::stream_read_host`] drains what remains and then a
    /// [`Self::stream_is_closed`] check on the reader returns `true`.
    ///
    /// **M12e-beta.2 wake-side subscription.** Dropping the writer
    /// is an observable state change for readers (they will next see
    /// CLOSED once the buffer drains), so this fires the wake sink
    /// on every subscribing set. Guests parked on
    /// `waitable-set.wait` for such a set wake so they can observe
    /// the close.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_writer(&mut self, writer: StreamHandle) -> Result<(), RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.streams.drop_end(writer.as_u32(), false).map_err(|e| {
                RuntimeError::Unsupported(alloc::format!("stream_drop_writer: {e}"))
            })?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(
            &subscribed_sets,
            waitable_event::STREAM_READ as u32,
            reader_handle,
        );
        Ok(())
    }

    /// Whether the reader on `reader` will see CLOSED on the next
    /// guest-side `stream.read` — i.e. the buffer is empty AND the
    /// writable end has dropped. `false` for a stale handle so
    /// callers who want a strict "is-alive" check should combine
    /// with [`Self::stream_live_count`].
    #[must_use]
    pub fn stream_is_closed(&self, reader: StreamHandle) -> bool {
        let reg = self.resources.registry.lock();
        let (slot_idx, _) = StreamTable::unpack(reader.as_u32());
        reg.streams
            .slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .is_some_and(|s| !s.writer_alive && s.buffer.is_empty())
    }

    /// Number of items currently buffered for the given handle's
    /// slot — the exact count a `stream.read` would drain if the
    /// tier-A guest-memory copy were wired.
    #[must_use]
    pub fn stream_buffered_count(&self, handle: StreamHandle) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.buffered_count(handle.as_u32())
    }

    /// Number of currently-live stream slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn stream_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.live_count()
    }
}
