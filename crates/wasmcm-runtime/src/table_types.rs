//! Async / resource / trace tables — the crate's runtime-state
//! bookkeeping tier.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the table families the still-in-lib.rs `RuntimeInstance`
//! consumes:
//!
//! - `FutureHandle` / `FuturePayload` / `FutureSlot` / `FutureTable`
//!   + `FutureError` — M12b tier-A futures ("resolve-then-read")
//! - `WaitableSetHandle` / `WaitableSetSlot` / `WaitableSetTable`
//!   + `WaitableSetError` — M12e alpha waitable-sets
//! - `StreamHandle` / `StreamSlot` / `StreamTable`
//!   + `StreamError` + `StreamReadObs` + `StreamWriteObs`
//!   — M12d tier-A streams
//! - `CanonResourceRegistry` — the shared resource-table registry
//!   the trampolines dispatch through
//! - `ErrorContextTable` — M12a error-context tracking
//! - `TraceEntry` / `TraceRing` — Wall 28e diag ring
//! - `AsyncTaskTable` / `AsyncTaskError` — M12c async-task state
//! - `SharedResourceRegistry` — `Arc<Mutex<CanonResourceRegistry>>`
//!   shorthand every trampoline captures
//!
//! Public / `pub(crate)` visibility on every item preserved from
//! pre-split. Nothing renamed.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use wasmcm_canonical::ComponentValue;
use wasmcm_ir::{ResourceId, TypeIdx};
use wasmcm_resources::{InstanceOwner, ResourceError, ResourceHandle, ResourceTable};

use crate::{nospin, RuntimeError};

/// M12b — Futures tier A "resolve-then-read" state.
///
/// One [`FutureTable`] entry per `future.new` allocation. Both ends
/// (readable + writable) share the same slot; the state machine tracks
/// which halves are still live and whether the payload has been
/// resolved.
///
/// # Tier-A boundaries
///
/// - **No scheduler.** `future.read` on a `Pending` slot traps rather
///   than yielding to another task. This is the "resolve-then-read
///   invariant" — the writer is expected to have already resolved the
///   slot before the reader consumes it (which is precisely the shape
///   a same-task synchronous guest's task-return-via-future collapses
///   to).
/// - **Single-shot.** A second `future.write` on the same slot traps
///   (`AlreadyResolved`). Cancel-{read,write} are state-only no-ops
///   returning DONE synchronously.
/// - **Payload representation.** Ready slots buffer a [`ComponentValue`]
///   verbatim; the guest-side memory copy from that value is a
///   follow-up (a fuller CM canon-abi lift/lower path is what M12c /
///   M12d wire up). Tier-A guest-invocation of `future.read` /
///   `future.write` with a non-null memory address therefore returns
///   a trap-shaped status; the [`RuntimeInstance::future_resolve`] +
///   [`RuntimeInstance::future_take_ready`] host-side API is the
///   documented path a caller uses to exercise the resolve-then-read
///   round-trip until then.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct FutureHandle(u32);

impl FutureHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// Payload state of a single [`FutureTable`] slot.
#[derive(Debug, Clone)]
pub(crate) enum FuturePayload {
    /// No `future.write` has landed yet; a guest `future.read` traps.
    Pending,
    /// A `future.write` (guest-side or host-side via
    /// [`RuntimeInstance::future_resolve`]) has stashed this value;
    /// the next `future.read` consumes it and transitions to
    /// [`Self::Consumed`].
    Ready(ComponentValue),
    /// A prior read observed the value; further reads trap
    /// (single-shot semantics — futures are consumed on read).
    Consumed,
}

/// A single future-table entry. Both readable and writable ends
/// refer to the same slot; the two `alive` bits fall to zero when
/// the last end drops, at which point the slot itself is released.
#[derive(Debug, Clone)]
pub(crate) struct FutureSlot {
    /// The `future<T>` type index the slot was minted against. Kept
    /// so per-op canons could sanity-check the caller-supplied ty
    /// matches — reserved for a tier-B invariant check; tier A does
    /// not enforce it.
    #[allow(dead_code)]
    pub(crate) ty: TypeIdx,
    /// Payload state.
    pub(crate) payload: FuturePayload,
    /// Whether the readable end has not yet been dropped.
    pub(crate) reader_alive: bool,
    /// Whether the writable end has not yet been dropped.
    pub(crate) writer_alive: bool,
}

/// Handle-tabled futures for a single per-instance canon resource
/// registry.
///
/// Both ends of a future share one slot ordinal — the readable
/// handle is `slot << 1`, the writable handle is `(slot << 1) | 1`.
/// Packing the "which end" bit into the wire handle keeps a single
/// flat u32 space for both sides and lets the drop / cancel canons
/// dispatch on the low bit without a per-op lookup table.
#[derive(Debug, Default)]
pub struct FutureTable {
    /// Sparse slot array; entries go `None` when both ends have
    /// dropped. Grow-only in tier A (no free-list); slot indices stay
    /// stable so any handle whose slot is `None` returns
    /// `StaleHandle`.
    pub(crate) slots: Vec<Option<FutureSlot>>,
}

/// Tier-A error family for futures. Kept private to the runtime —
/// the public surface converts these into [`RuntimeError::Unsupported`]
/// or a `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum FutureError {
    /// The handle names a slot that no longer exists (both ends
    /// dropped, or was never allocated).
    StaleHandle { raw: u32 },
    /// A `future.write` landed on a slot whose payload is already
    /// resolved. Tier A: futures are single-shot.
    AlreadyResolved,
    /// A `future.read` landed on a `Pending` slot. Tier A: no
    /// scheduler — this is the "resolve-then-read invariant" being
    /// violated. Traps with this error.
    ReadPending,
    /// A `future.read` observed a slot whose payload was already
    /// consumed by a prior read.
    AlreadyConsumed,
    /// A drop / read / write op ran on a slot whose corresponding
    /// end was never allocated or was already dropped.
    EndAlreadyDropped {
        /// True for the readable end, false for writable.
        readable: bool,
    },
}

impl core::fmt::Display for FutureError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "future handle 0x{raw:x} refers to a released slot")
            }
            Self::AlreadyResolved => f.write_str(
                "future.write on a slot whose payload is already Ready — \
                 tier A is single-shot",
            ),
            Self::ReadPending => f.write_str(
                "future.read on a Pending slot — tier A requires the \
                 resolve-then-read invariant (writer must land the value \
                 before the reader observes it); no scheduler is wired at \
                 M12b to unblock",
            ),
            Self::AlreadyConsumed => f.write_str(
                "future.read on a slot whose payload was already \
                 Consumed — futures are single-shot; a second read is \
                 undefined in the CM spec",
            ),
            Self::EndAlreadyDropped { readable } => {
                let s = if *readable { "readable" } else { "writable" };
                write!(f, "future.drop-{s} on a slot whose {s} end was already dropped")
            }
        }
    }
}

impl FutureTable {
    /// Pack a `(slot, is_writer)` pair into the wire-level u32 handle.
    /// Low bit distinguishes readable (0) from writable (1); slot
    /// index occupies the high 31 bits. Reserved bit budget matches
    /// the tier-A single-instance ceiling — long-lived hosts that
    /// need > 2G futures will need a different packing.
    #[must_use]
    pub fn pack(slot: usize, is_writer: bool) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        let base = (slot as u32) << 1;
        if is_writer {
            base | 1
        } else {
            base
        }
    }

    /// Reverse of [`Self::pack`].
    #[must_use]
    pub fn unpack(raw: u32) -> (usize, bool) {
        ((raw >> 1) as usize, (raw & 1) == 1)
    }

    /// Allocate a pending future of type `ty` and return the packed
    /// `(readable, writable)` handle pair.
    pub(crate) fn allocate(&mut self, ty: TypeIdx) -> (u32, u32) {
        let slot = self.slots.len();
        self.slots.push(Some(FutureSlot {
            ty,
            payload: FuturePayload::Pending,
            reader_alive: true,
            writer_alive: true,
        }));
        (Self::pack(slot, false), Self::pack(slot, true))
    }

    /// Land a `future.write`. Enforces single-shot semantics —
    /// second-write on a Ready or Consumed slot traps.
    pub(crate) fn write(&mut self, raw: u32, value: ComponentValue) -> Result<(), FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if !is_writer {
            // A reader-side handle used to write is a wire error —
            // treat as EndAlreadyDropped on the writable side so the
            // diagnostic points at the mistake.
            return Err(FutureError::EndAlreadyDropped { readable: false });
        }
        if !slot.writer_alive {
            return Err(FutureError::EndAlreadyDropped { readable: false });
        }
        match slot.payload {
            FuturePayload::Pending => {
                slot.payload = FuturePayload::Ready(value);
                Ok(())
            }
            FuturePayload::Ready(_) | FuturePayload::Consumed => {
                Err(FutureError::AlreadyResolved)
            }
        }
    }

    /// Land a `future.read` — Tier A: only Ready slots may be
    /// consumed. Pending traps.
    pub(crate) fn read(&mut self, raw: u32) -> Result<ComponentValue, FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if is_writer {
            return Err(FutureError::EndAlreadyDropped { readable: true });
        }
        if !slot.reader_alive {
            return Err(FutureError::EndAlreadyDropped { readable: true });
        }
        // `mem::replace` to swap in Consumed while extracting the
        // value — avoids a clone on the hot path.
        let taken = core::mem::replace(&mut slot.payload, FuturePayload::Consumed);
        match taken {
            FuturePayload::Ready(v) => Ok(v),
            FuturePayload::Pending => {
                // restore Pending — we didn't actually consume.
                slot.payload = FuturePayload::Pending;
                Err(FutureError::ReadPending)
            }
            FuturePayload::Consumed => Err(FutureError::AlreadyConsumed),
        }
    }

    /// Drop one end of a future slot. When both ends have dropped,
    /// the slot's entry is retired to `None` (its ordinal is NOT
    /// reused in tier A — grow-only table).
    pub(crate) fn drop_end(&mut self, raw: u32, readable: bool) -> Result<(), FutureError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let end_matches = if readable { !is_writer } else { is_writer };
        if !end_matches {
            return Err(FutureError::EndAlreadyDropped { readable });
        }
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(FutureError::StaleHandle { raw })?;
        if readable {
            if !slot.reader_alive {
                return Err(FutureError::EndAlreadyDropped { readable: true });
            }
            slot.reader_alive = false;
        } else {
            if !slot.writer_alive {
                return Err(FutureError::EndAlreadyDropped { readable: false });
            }
            slot.writer_alive = false;
        }
        if !slot.reader_alive && !slot.writer_alive {
            // Both ends dropped — release the slot. Ordinal stays
            // allocated (tier A: grow-only) so any leaked handle
            // trips `StaleHandle` cleanly rather than aliasing a
            // future re-mint.
            self.slots[slot_idx] = None;
        }
        Ok(())
    }

    /// Best-effort cancellation. Tier A has no scheduler — cancel is
    /// a state-only no-op that returns DONE synchronously. Kept as a
    /// method so future tiers can widen the semantics without moving
    /// the trampoline.
    #[allow(clippy::unused_self)]
    pub(crate) fn cancel(&self, raw: u32) -> Result<(), FutureError> {
        let (slot_idx, _) = Self::unpack(raw);
        // Only fail on a truly stale handle. Everything else — end
        // dropped, payload already resolved, payload never resolved —
        // becomes a no-op success on the CM DONE status word.
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .ok_or(FutureError::StaleHandle { raw })
            .map(|_| ())
    }

    /// Number of currently live slots (both-ends dropped are
    /// excluded). Exposed for tests + host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// Canonical-ABI status word returned by future.read / future.write /
/// future.cancel-* per CM `CanonicalABI.md` §Async Return Values.
/// Tier A only ever returns DONE (0) or BLOCKED (1); the tier-B
/// ordinals (STARTED / RETURNED-with-count) come with the scheduler.
#[allow(dead_code)]
pub(crate) mod future_status {
    /// The op completed synchronously — this is what tier-A cancel
    /// arms return.
    pub(crate) const DONE: i32 = 0;
    /// The op could not complete synchronously and was queued. Tier
    /// A traps rather than emitting BLOCKED because there is no
    /// scheduler to unblock; kept as a constant for the tier-B
    /// wiring.
    pub(crate) const BLOCKED: i32 = 1;
}

// --------------------------------------------------------------------
// M12e-alpha — Waitable-set primitives.
//
// A `WaitableSet` is a bag of `waitable` handles (futures / streams /
// subtasks). The guest calls `waitable.join` to add a handle, then
// `waitable-set.poll` or `.wait` to observe when any child becomes
// Ready. Tier A (this alpha) implements the state-only shape:
// allocate, join, drop, poll (always NONE); `wait` traps with an
// M12e-beta scheduler pointer. See `docs/m12e-scheduler-design.md`.
//
// Handle representation: waitable-set handles are opaque u32 slot
// indices in a grow-only table. The alpha does not recycle slots so
// a leaked handle trips `StaleHandle` cleanly.
//
// The joined `waitable` handles the alpha stores are opaque —
// interpretation belongs to the future/stream/subtask table the
// handle refers to. A beta scheduler will need typed waitables
// (kind + slot) so wake events can route back; alpha's opaque store
// is upward-compatible (adding a `WaitableKind` field is a bag-tag
// widening, not a shape change).
// --------------------------------------------------------------------

/// A packed handle referring to a [`WaitableSetTable`] slot.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct WaitableSetHandle(u32);

impl WaitableSetHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// One waitable-set slot: an ordered bag of joined waitable handles.
///
/// Order is insertion-order; the beta scheduler is free to walk in
/// any order it likes so long as the observed event ordinal is
/// stable within a `poll` / `wait` call.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaitableSetSlot {
    /// The joined waitables. `u32` because the CM canonical ABI
    /// wire form for waitable handles is a bare u32 — the specific
    /// kind (future readable/writable, stream, subtask) is
    /// determined by which handle table the u32 refers to. Alpha
    /// does not track the kind because `poll` always returns NONE
    /// and `wait` traps before observing; beta will need to.
    pub(crate) waitables: Vec<u32>,
}

/// Handle-tabled waitable sets for a single per-instance canon
/// resource registry.
///
/// Grow-only in alpha — a dropped set stays as `None` in the slots
/// vector so a leaked set handle trips `StaleHandle` cleanly rather
/// than aliasing a re-mint. Beta may add slot recycling once the
/// wake-side subscription graph is in place.
///
/// **Beta.2 wake-side subscription.** The internal `join` helper also
/// records the reverse edge in a `joined_index`, so the internal
/// `sets_for` lookup can return every set a given waitable handle is
/// currently joined to. [`RuntimeInstance::future_resolve`] /
/// [`RuntimeInstance::stream_write_host`] /
/// [`RuntimeInstance::stream_drop_writer`] consult the index and fire
/// the wake sink on every subscribing set — the piece that closes the
/// "host must signal explicitly" gap from beta.1.
#[derive(Debug, Default)]
pub struct WaitableSetTable {
    /// Sparse slot array. Entries go `None` on `drop`; ordinals
    /// stay stable.
    pub(crate) slots: Vec<Option<WaitableSetSlot>>,
    /// Beta.2 reverse index: waitable handle → sets it's joined to.
    /// Populated on [`Self::join`]; consulted by the runtime's
    /// per-op wake dispatch on future/stream state changes.
    /// Entries stay put on set drop (drop refuses non-empty sets in
    /// beta.2), but a stale set-handle in the value vec is treated
    /// as "not currently subscribed" by the wake path.
    pub(crate) joined_index: BTreeMap<u32, Vec<u32>>,
}

/// Error family for the waitable-set primitives. Kept private —
/// public surface converts to `RuntimeError::Unsupported` or a
/// `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum WaitableSetError {
    /// The set handle names a slot that no longer exists (dropped
    /// or was never allocated).
    StaleHandle { raw: u32 },
    /// A `waitable-set.drop` landed on a set whose join list was
    /// non-empty. Alpha refuses; beta may detach + drop.
    DropNonEmpty { raw: u32, len: usize },
    /// A `waitable-set.wait` landed on a set — trap in alpha
    /// because there is no scheduler to suspend into.
    WaitRequiresScheduler,
    /// A `waitable.join` targeted a set that could not accept it —
    /// alpha only fires this on a stale set handle (dedup / kind
    /// checks are beta-only).
    JoinOnStaleSet { raw: u32 },
}

impl core::fmt::Display for WaitableSetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "waitable-set handle 0x{raw:x} refers to a released slot")
            }
            Self::DropNonEmpty { raw, len } => write!(
                f,
                "waitable-set.drop on handle 0x{raw:x} with {len} still-joined waitables — \
                 alpha refuses (spec-strict); a beta scheduler may detach + drop",
            ),
            Self::WaitRequiresScheduler => f.write_str(
                "waitable-set.wait requires a cooperative scheduler that suspends \
                 the calling task until a joined waitable is Ready. M12e-alpha \
                 landed the state-only primitives (see \
                 `docs/m12e-scheduler-design.md` §5) but not the fiber engine — \
                 beta's `scheduler-fiber` cargo feature (recommendation: \
                 corosensei) unblocks this trampoline. `Feature::Async` stays \
                 refused at the eager check for exactly this reason: relaxing it \
                 today would degrade a functional call into a trap rather than a \
                 clean refusal.",
            ),
            Self::JoinOnStaleSet { raw } => write!(
                f,
                "waitable.join on stale waitable-set handle 0x{raw:x}",
            ),
        }
    }
}

impl WaitableSetTable {
    /// Allocate a fresh empty set and return its handle.
    ///
    /// # Panics
    /// If the slot ordinal overflows `u32` (only reachable on hosts
    /// that leak 2^32 sets, which is a diagnostic-worth condition).
    pub(crate) fn allocate(&mut self) -> u32 {
        let idx = self.slots.len();
        assert!(
            u32::try_from(idx).is_ok(),
            "waitable-set handle space exhausted (u32 overflow)",
        );
        self.slots.push(Some(WaitableSetSlot::default()));
        #[allow(clippy::cast_possible_truncation)]
        {
            idx as u32
        }
    }

    /// Push a waitable handle onto the set at `set_handle`.
    /// Beta.2: also records the reverse edge in [`Self::joined_index`]
    /// so the wake-side dispatch on `future.write` / `stream.push` /
    /// subtask completion can look up every subscribing set in O(1).
    pub(crate) fn join(
        &mut self,
        set_handle: u32,
        waitable: u32,
    ) -> Result<(), WaitableSetError> {
        let slot = self
            .slots
            .get_mut(set_handle as usize)
            .and_then(Option::as_mut)
            .ok_or(WaitableSetError::JoinOnStaleSet { raw: set_handle })?;
        slot.waitables.push(waitable);
        // Reverse-index insert — dedupe against the same set to avoid
        // firing the same wake twice on a duplicate join.
        let entry = self.joined_index.entry(waitable).or_default();
        if !entry.contains(&set_handle) {
            entry.push(set_handle);
        }
        Ok(())
    }

    /// Beta.2: every set-handle the given waitable handle is
    /// currently joined into. Stale set handles (dropped since the
    /// join) are filtered out. Empty vec if the waitable was never
    /// joined or every subscribing set has been dropped.
    #[must_use]
    pub(crate) fn sets_for(&self, waitable: u32) -> Vec<u32> {
        let Some(sets) = self.joined_index.get(&waitable) else {
            return Vec::new();
        };
        sets.iter()
            .copied()
            .filter(|s| {
                self.slots
                    .get(*s as usize)
                    .is_some_and(Option::is_some)
            })
            .collect()
    }

    /// Non-blocking check. Alpha returns `None` unconditionally
    /// (no wake-side hookup means no Ready events surface here); beta
    /// walks the joined waitables and returns the first Ready
    /// `(ordinal, payload)` pair — or `None` if the set is genuinely
    /// idle.
    ///
    /// Kept as a method returning `Option` so beta can widen without
    /// moving the trampoline.
    pub(crate) fn poll(
        &self,
        set_handle: u32,
    ) -> Result<Option<(u32, u32)>, WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        // Alpha: no wake-side hookup, so nothing is ever Ready via
        // the set. Returning `Ok(None)` lets the trampoline emit
        // NONE(0) on the CM status word — a spec-strict outcome
        // that a well-behaved guest treats as "try again later".
        Ok(None)
    }

    /// Wait for a Ready waitable. Alpha-shape entry point kept for
    /// the internal cfg-test unit tests that still assert the
    /// state-table's stand-alone refuse behaviour. The public
    /// [`RuntimeInstance::waitable_set_wait`] surface bypasses this
    /// method in M12e-beta.1 so it can consult the scheduler.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn wait(&self, set_handle: u32) -> Result<(u32, u32), WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        Err(WaitableSetError::WaitRequiresScheduler)
    }

    /// Drop a set. Alpha refuses non-empty sets to keep alpha's
    /// state-machine assertions crisp — a leaked waitable would
    /// otherwise silently vanish. Beta may relax this.
    pub(crate) fn drop_set(&mut self, set_handle: u32) -> Result<(), WaitableSetError> {
        let slot = self
            .slots
            .get_mut(set_handle as usize)
            .and_then(Option::as_mut)
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })?;
        if !slot.waitables.is_empty() {
            return Err(WaitableSetError::DropNonEmpty {
                raw: set_handle,
                len: slot.waitables.len(),
            });
        }
        self.slots[set_handle as usize] = None;
        Ok(())
    }

    /// Number of currently-live waitable sets. Used by tests +
    /// host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Whether a given handle names a live slot. Used by
    /// M12e-beta.1's scheduler-aware `waitable-set.wait` trampoline
    /// to short-circuit a stale-handle wait with a crisp diagnostic
    /// before consulting the fiber scheduler.
    #[must_use]
    pub(crate) fn is_live(&self, set_handle: u32) -> bool {
        self.slots
            .get(set_handle as usize)
            .is_some_and(Option::is_some)
    }

    /// Number of waitables currently joined to `set_handle`. Used
    /// by tests + host introspection.
    ///
    /// # Errors
    /// [`WaitableSetError::StaleHandle`] on a released slot.
    pub(crate) fn joined_count(&self, set_handle: u32) -> Result<usize, WaitableSetError> {
        self.slots
            .get(set_handle as usize)
            .and_then(Option::as_ref)
            .map(|s| s.waitables.len())
            .ok_or(WaitableSetError::StaleHandle { raw: set_handle })
    }
}

/// CM canonical-ABI event-code constants for the waitable-set family
/// per `CanonicalABI.md` §Async Return Values. Alpha's `poll`
/// returns NONE unconditionally; the other codes are reserved for
/// the M12e-beta scheduler landing.
#[allow(dead_code)]
/// Ordinal codes the runtime passes as the second argument of a
/// [`WakeSink`] callback. Consumers implementing a wake sink can
/// discriminate the event kind against these constants.
pub mod waitable_event {
    /// Nothing is Ready in the set. `poll` returns this in alpha.
    pub const NONE: i32 = 0;
    /// A subtask returned. Beta code.
    pub const SUBTASK_RETURNED: i32 = 1;
    /// A stream had a read event. Beta code.
    pub const STREAM_READ: i32 = 2;
    /// A future had a read event. Beta code.
    pub const FUTURE_READ: i32 = 3;
}

/// M12d — Streams tier A "bounded buffered producer-then-consumer"
/// state.
///
/// One [`StreamTable`] entry per `stream.new` allocation. Both ends
/// (readable + writable) share the same slot; the slot carries a
/// bounded ring-buffer of [`ComponentValue`] items plus the two
/// alive-bits. When the writer drops with items still buffered, the
/// reader drains them and then sees CLOSED; when the reader drops
/// first the writer's subsequent writes still succeed (the payload is
/// silently discarded at drain) — tier A elides back-pressure into
/// the buffer capacity check.
///
/// # Tier-A boundaries
///
/// - **No scheduler.** `stream.read` on an empty-but-writer-alive
///   slot returns `{count=0, status=BLOCKED}` from the guest side
///   (no scheduler to wake the read); the host-driven
///   [`RuntimeInstance::stream_read_host`] takes what is there
///   without blocking.
/// - **Bounded ring buffer.** [`StreamTable::DEFAULT_CAPACITY`]
///   items; `stream.write` with a full buffer returns `{count=0,
///   status=BLOCKED}` from the guest side.
/// - **Payload representation.** Items are buffered verbatim as
///   [`ComponentValue`]s; the guest-side memory copy (payload lift
///   for `stream.write` and payload lower for `stream.read`) is a
///   follow-up along the same axis as M12c wiring for futures. The
///   host-driven ring-buffer API is the tier-A payload path.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct StreamHandle(u32);

impl StreamHandle {
    /// Package the raw u32 the guest sees on the wire.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }
    /// Unwrap to the wire-level u32.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// A single stream-table entry. Both readable and writable ends refer
/// to the same slot; the two `alive` bits fall to zero when the last
/// end drops, at which point the slot itself is released.
#[derive(Debug)]
pub(crate) struct StreamSlot {
    /// The `stream<T>` type index the slot was minted against. Kept
    /// so per-op canons could sanity-check the caller-supplied ty
    /// matches — reserved for a tier-B invariant check; tier A does
    /// not enforce it.
    #[allow(dead_code)]
    pub(crate) ty: TypeIdx,
    /// Bounded ring buffer of items. FIFO semantics; producer pushes
    /// at the back, consumer pops from the front. Capacity is set at
    /// allocation and enforced by [`StreamTable::push`].
    pub(crate) buffer: alloc::collections::VecDeque<ComponentValue>,
    /// Ring-buffer capacity. Enforced on every push so the producer
    /// sees a clean BLOCKED status word rather than a silent grow.
    pub(crate) capacity: usize,
    /// Whether the readable end has not yet been dropped.
    pub(crate) reader_alive: bool,
    /// Whether the writable end has not yet been dropped.
    pub(crate) writer_alive: bool,
}

/// Handle-tabled streams for a single per-instance canon resource
/// registry.
///
/// Both ends of a stream share one slot ordinal — the readable
/// handle is `slot << 1`, the writable handle is `(slot << 1) | 1`.
/// Same packing as [`FutureTable`] — a downstream tool that pipes
/// futures + streams through the same wire can share a decoder.
#[derive(Debug, Default)]
pub struct StreamTable {
    /// Sparse slot array; entries go `None` when both ends have
    /// dropped. Grow-only in tier A (no free-list); slot indices stay
    /// stable so any handle whose slot is `None` returns
    /// `StaleHandle`.
    pub(crate) slots: Vec<Option<StreamSlot>>,
}

/// Tier-A error family for streams. Kept private to the runtime —
/// the public surface converts these into [`RuntimeError::Unsupported`]
/// or a `HostFuncCallback` trap with a diagnostic-rich message.
#[derive(Debug, Clone)]
pub(crate) enum StreamError {
    /// The handle names a slot that no longer exists (both ends
    /// dropped, or was never allocated).
    StaleHandle { raw: u32 },
    /// A `stream.write` (host-side or guest-side) landed on a slot
    /// whose writable end was already dropped.
    WriterDropped,
    /// A `stream.read` landed on a slot whose readable end was
    /// already dropped.
    ReaderDropped,
    /// A drop op ran on a slot whose corresponding end was never
    /// allocated or was already dropped.
    EndAlreadyDropped {
        /// True for the readable end, false for writable.
        readable: bool,
    },
    /// A guest-side handle used against the wrong end (writer handle
    /// used for read, or reader handle used for write).
    WrongEnd {
        /// True if a reader handle was used where a writer was
        /// expected.
        expected_writer: bool,
    },
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleHandle { raw } => {
                write!(f, "stream handle 0x{raw:x} refers to a released slot")
            }
            Self::WriterDropped => f.write_str(
                "stream.write on a slot whose writable end has already been \
                 dropped — the far end has closed the stream",
            ),
            Self::ReaderDropped => f.write_str(
                "stream.read on a slot whose readable end has already been \
                 dropped — this handle can no longer observe items",
            ),
            Self::EndAlreadyDropped { readable } => {
                let s = if *readable { "readable" } else { "writable" };
                write!(f, "stream.drop-{s} on a slot whose {s} end was already dropped")
            }
            Self::WrongEnd { expected_writer } => {
                if *expected_writer {
                    f.write_str("stream op expected a writable handle but got a readable one")
                } else {
                    f.write_str("stream op expected a readable handle but got a writable one")
                }
            }
        }
    }
}

/// Result of a tier-A guest-side `stream.read` observation. See
/// [`StreamTable::observe_read`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum StreamReadObs {
    /// Buffer is drained and the writable end has been dropped —
    /// the trampoline returns `{count=0, status=CLOSED}`.
    EmptyClosed,
    /// Buffer is drained but the writable end is alive — the
    /// trampoline returns `{count=0, status=BLOCKED}` (no scheduler
    /// to unblock in tier A).
    EmptyOpen,
    /// Buffer has `n` items available; the tier-A trampoline traps
    /// because it cannot lift the payload into guest memory. Use the
    /// host-driven drain API to observe items in tier A.
    ItemsAvailable(usize),
}

/// Result of a tier-A guest-side `stream.write` observation. See
/// [`StreamTable::observe_write`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum StreamWriteObs {
    /// Ring buffer is full — the trampoline returns `{count=0,
    /// status=BLOCKED}`.
    BufferFull,
    /// Ring buffer has capacity for `n` more items; the tier-A
    /// trampoline traps because it cannot lift the payload out of
    /// guest memory. Use the host-driven push API in tier A.
    Capacity(usize),
}

impl StreamTable {
    /// Default ring-buffer capacity per stream slot. Configurable at
    /// allocate-time by the internal `allocate_with_capacity` helper
    /// for callers inside the runtime that want a different bound;
    /// the default matches the "small bounded producer-then-consumer"
    /// scope in the M12d scoping doc — small enough that back-pressure
    /// is observable in tests, large enough that a typical
    /// http-streaming chunk (a few dozen items) fits without a
    /// re-drain.
    pub const DEFAULT_CAPACITY: usize = 256;

    /// Pack a `(slot, is_writer)` pair into the wire-level u32 handle.
    /// Layout mirrors [`FutureTable::pack`]: low bit distinguishes
    /// readable (0) from writable (1); slot index occupies the high
    /// 31 bits.
    #[must_use]
    pub fn pack(slot: usize, is_writer: bool) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        let base = (slot as u32) << 1;
        if is_writer {
            base | 1
        } else {
            base
        }
    }

    /// Reverse of [`Self::pack`].
    #[must_use]
    pub fn unpack(raw: u32) -> (usize, bool) {
        ((raw >> 1) as usize, (raw & 1) == 1)
    }

    /// Allocate a fresh stream of type `ty` with the default capacity
    /// and return the packed `(readable, writable)` handle pair.
    pub(crate) fn allocate(&mut self, ty: TypeIdx) -> (u32, u32) {
        self.allocate_with_capacity(ty, Self::DEFAULT_CAPACITY)
    }

    /// Allocate a fresh stream with an explicit ring-buffer capacity.
    pub(crate) fn allocate_with_capacity(
        &mut self,
        ty: TypeIdx,
        capacity: usize,
    ) -> (u32, u32) {
        let slot = self.slots.len();
        self.slots.push(Some(StreamSlot {
            ty,
            buffer: alloc::collections::VecDeque::with_capacity(capacity),
            capacity,
            reader_alive: true,
            writer_alive: true,
        }));
        (Self::pack(slot, false), Self::pack(slot, true))
    }

    /// Host-driven push: append items into the ring buffer up to the
    /// slot's capacity. Returns the number of items accepted; short
    /// counts mean the buffer filled mid-push.
    ///
    /// A writer-side handle is required; a reader-side handle returns
    /// `WrongEnd { expected_writer: true }`. A dropped writer returns
    /// `WriterDropped`; a stale slot returns `StaleHandle`.
    pub(crate) fn push(
        &mut self,
        raw: u32,
        items: impl IntoIterator<Item = ComponentValue>,
    ) -> Result<usize, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if !is_writer {
            return Err(StreamError::WrongEnd { expected_writer: true });
        }
        if !slot.writer_alive {
            return Err(StreamError::WriterDropped);
        }
        let mut accepted = 0usize;
        for item in items {
            if slot.buffer.len() >= slot.capacity {
                break;
            }
            slot.buffer.push_back(item);
            accepted += 1;
        }
        Ok(accepted)
    }

    /// Host-driven drain: pop up to `max` items off the front of the
    /// ring buffer. Returns the drained items in FIFO order.
    ///
    /// A reader-side handle is required; a writer-side handle returns
    /// `WrongEnd { expected_writer: false }`. A dropped reader returns
    /// `ReaderDropped`; a stale slot returns `StaleHandle`.
    pub(crate) fn pop(
        &mut self,
        raw: u32,
        max: usize,
    ) -> Result<Vec<ComponentValue>, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if is_writer {
            return Err(StreamError::WrongEnd { expected_writer: false });
        }
        if !slot.reader_alive {
            return Err(StreamError::ReaderDropped);
        }
        let take = slot.buffer.len().min(max);
        let mut out = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(v) = slot.buffer.pop_front() {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// Guest-side `stream.read` observation: report the tier-A
    /// status without lifting any payload out of the ring buffer.
    /// See [`StreamReadObs`] for the arms.
    pub(crate) fn observe_read(&mut self, raw: u32) -> Result<StreamReadObs, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if is_writer {
            return Err(StreamError::WrongEnd { expected_writer: false });
        }
        if !slot.reader_alive {
            return Err(StreamError::ReaderDropped);
        }
        if slot.buffer.is_empty() {
            if slot.writer_alive {
                Ok(StreamReadObs::EmptyOpen)
            } else {
                Ok(StreamReadObs::EmptyClosed)
            }
        } else {
            Ok(StreamReadObs::ItemsAvailable(slot.buffer.len()))
        }
    }

    /// Guest-side `stream.write` observation: report the tier-A
    /// status without lifting any payload out of guest memory. See
    /// [`StreamWriteObs`] for the arms.
    pub(crate) fn observe_write(&mut self, raw: u32) -> Result<StreamWriteObs, StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if !is_writer {
            return Err(StreamError::WrongEnd { expected_writer: true });
        }
        if !slot.writer_alive {
            return Err(StreamError::WriterDropped);
        }
        let free = slot.capacity.saturating_sub(slot.buffer.len());
        if free == 0 {
            Ok(StreamWriteObs::BufferFull)
        } else {
            Ok(StreamWriteObs::Capacity(free))
        }
    }

    /// Drop one end of a stream slot. When both ends have dropped,
    /// the slot's entry is retired to `None` (its ordinal is NOT
    /// reused in tier A — grow-only table).
    pub(crate) fn drop_end(&mut self, raw: u32, readable: bool) -> Result<(), StreamError> {
        let (slot_idx, is_writer) = Self::unpack(raw);
        let end_matches = if readable { !is_writer } else { is_writer };
        if !end_matches {
            return Err(StreamError::EndAlreadyDropped { readable });
        }
        let slot = self
            .slots
            .get_mut(slot_idx)
            .and_then(Option::as_mut)
            .ok_or(StreamError::StaleHandle { raw })?;
        if readable {
            if !slot.reader_alive {
                return Err(StreamError::EndAlreadyDropped { readable: true });
            }
            slot.reader_alive = false;
        } else {
            if !slot.writer_alive {
                return Err(StreamError::EndAlreadyDropped { readable: false });
            }
            slot.writer_alive = false;
        }
        if !slot.reader_alive && !slot.writer_alive {
            // Both ends dropped — release the slot. Ordinal stays
            // allocated (tier A: grow-only) so any leaked handle
            // trips `StaleHandle` cleanly rather than aliasing a
            // future re-mint.
            self.slots[slot_idx] = None;
        }
        Ok(())
    }

    /// Best-effort cancellation. Tier A has no scheduler — cancel is
    /// a state-only no-op that returns COMPLETED synchronously.
    #[allow(clippy::unused_self)]
    pub(crate) fn cancel(&self, raw: u32) -> Result<(), StreamError> {
        let (slot_idx, _) = Self::unpack(raw);
        // Only fail on a truly stale handle. Everything else — end
        // dropped, buffer full, buffer empty — becomes a no-op success
        // on the CM COMPLETED status word.
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .ok_or(StreamError::StaleHandle { raw })
            .map(|_| ())
    }

    /// Number of currently live slots (both-ends dropped are
    /// excluded). Exposed for tests + host introspection.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Number of items currently buffered for the given handle's
    /// slot. Convenience for tests + observability; returns 0 for a
    /// stale handle rather than an error because the caller's typical
    /// use is "how much can I still drain".
    #[must_use]
    pub fn buffered_count(&self, raw: u32) -> usize {
        let (slot_idx, _) = Self::unpack(raw);
        self.slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .map_or(0, |s| s.buffer.len())
    }
}

/// Shared resource-table registry for a single [`RuntimeInstance`].
///
/// Owning [`RuntimeInstance`] holds an
/// `Arc<spin::Mutex<CanonResourceRegistry>>` so the two access paths
/// that both need to mutate the tables — the outer `&mut self`
/// canon-lift / drop-resource / call-export code path AND the
/// `'static + Send + Sync` [`HostFuncCallback`] closures the
/// runtime synthesises for `Canon::ResourceNew` / `Canon::ResourceDrop`
/// / `Canon::ResourceRep` core-func imports — reach the same
/// physical BTreeMap.
///
/// The registry is populated at instantiate time (see
/// [`Runtime::instantiate_with_ref_imports`]) *before* the core-instance
/// materialisation loop runs, because that loop can synthesise
/// resource-canon trampolines and each captures a clone of the Arc.
///
/// # Lock discipline
///
/// - `RuntimeInstance::call_export_core` locks around the lower phase
///   of a call, releases the lock before invoking
///   [`HostEngine::call`], and re-locks for the lift phase. Holding
///   the spin-lock across `engine.call` would deadlock the first time
///   the guest invoked a resource-canon trampoline while the outer
///   marshalling still held the lock.
/// - The per-op public methods on [`RuntimeInstance`] (`drop_resource`,
///   `resource_new`, `resource_rep`, `begin_borrow`, `end_borrow`,
///   `transfer_own_to`) lock, delegate to the corresponding inherent
///   method on this struct, and release.
/// - The trampoline closures synthesised by
///   [`RuntimeInstance::synthesize_canon_lower_func`] lock only for the
///   duration of their table op — they never re-enter the engine (dtor
///   invocation from inside a callback is not wired at this
///   milestone; see the ResourceDrop synthesis-time note).
#[derive(Debug)]
pub(crate) struct CanonResourceRegistry {
    /// One table per component-defined resource type, keyed by the
    /// definition-time [`ResourceId`]. Re-projected resource typeidx
    /// slots share the same table via the per-instance
    /// [`InstanceResources::type_idx_to_id`] map.
    ///
    /// Session-14 (m12c follow-up, Option 2): the TypeIdx →
    /// [`ResourceId`] map used to live here too, but a parent-shared
    /// registry then silently merged a nested component's shim
    /// TypeIdx entries into the outer's TypeIdx space (see the
    /// sharpness note removed from `instantiate_with_ref_imports`
    /// at that landing). The map now lives per-instance on
    /// [`InstanceResources`] so shim / outer TypeIdx spaces are
    /// structurally isolated — table sharing (the property the m12c
    /// fix actually needs) stays intact via the shared `tables`
    /// field here.
    pub(crate) tables: BTreeMap<ResourceId, ResourceTable>,
    /// Identity of the owning [`RuntimeInstance`]. Stamped on every
    /// handle minted through this registry so cross-instance drops
    /// surface as [`ResourceError::WrongOwner`].
    pub(crate) owner: InstanceOwner,
    /// M12a: per-instance error-context handle table with slot
    /// recycling.  Mirrors [`ResourceTable`]'s shape (Vec-backed with
    /// a free-list) but carries an owned [`String`] payload rather
    /// than a numeric rep.  Guest-visible handles are `u32` slot
    /// indices.  Sits inside the same registry lock as the resource
    /// tables so a single [`spin::Mutex`] acquire covers both when a
    /// call touches both families (e.g. a lift whose result is
    /// `result<own<T>, error-context>`).  See
    /// [`ErrorContextTable`] for the ops.
    pub(crate) error_contexts: ErrorContextTable,
    /// M12b tier A: per-instance handle table for `future<T>` slots.
    /// Both readable and writable ends dip into the same slot; the
    /// low bit of the packed wire handle distinguishes them. See
    /// [`FutureTable`] for the resolve-then-read invariant + tier-A
    /// boundaries. Sits alongside `tables` because both are (a)
    /// per-instance, (b) mutated from the outer `&mut self` and the
    /// synthesised `HostFuncCallback` trampolines, and (c) discarded
    /// together at instance drop.
    pub(crate) futures: FutureTable,
    /// M12e-alpha: per-instance handle table for `waitable-set` slots.
    /// State-only in alpha — `poll` always emits NONE and `wait`
    /// traps with an M12e-beta scheduler pointer. See
    /// [`WaitableSetTable`] for the tier boundaries and
    /// `docs/m12e-scheduler-design.md` for the fiber-engine
    /// recommendation.
    pub(crate) waitable_sets: WaitableSetTable,
    /// M12d tier A: per-instance handle table for `stream<T>` slots.
    /// Same packing shape as [`FutureTable`] — the low bit of the
    /// wire handle distinguishes readable from writable end. See
    /// [`StreamTable`] for the bounded-ring-buffer producer-then-
    /// consumer invariant + tier-A boundaries.
    pub(crate) streams: StreamTable,
    // §15.7 (option A): the M12c async-task state was moved out of
    // this per-registry field into a per-Runtime
    // [`SharedAsyncTaskTable`] on [`Runtime`]. Trampolines that used
    // to reach `reg.async_task.*` via a locked
    // [`SharedResourceRegistry`] guard now capture their own Arc
    // clone of the runtime table and lock it independently, so
    // outer-with-shim compositions (wit-bindgen 0.60) see the same
    // task table from every instance the composition produces.
}

impl CanonResourceRegistry {
    /// Number of currently-live handles in the resource table backing
    /// `id`.
    pub(crate) fn live_count(&self, id: ResourceId) -> usize {
        self.tables.get(&id).map_or(0, ResourceTable::live_count)
    }

    /// Mint a fresh owning handle stamped with this registry's
    /// [`InstanceOwner`]. Feeds the canon `resource.new T` trampoline
    /// and the M6 lift path. Callers resolve their `TypeIdx` to a
    /// `ResourceId` via [`InstanceResources::resource_id`] before
    /// entering the registry.
    pub(crate) fn new_own(
        &mut self,
        id: ResourceId,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.new_own(rep_value)?)
    }

    /// Read a handle's `rep_value` without consuming it. Feeds the
    /// canon `resource.rep T` trampoline.
    pub(crate) fn rep(&self, id: ResourceId, handle: ResourceHandle) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.rep(handle)?)
    }

    /// Ownership-checked drop.
    ///
    /// The dtor invocation is deliberately NOT wired here — canon-
    /// resource trampolines invoke this from inside a
    /// [`HostFuncCallback`] closure that has no engine handle, so a
    /// dtor call would need re-entry into
    /// [`HostEngine::call`] mid-callback. The trampoline path returns
    /// the rep value the caller can hand off to whatever dtor plumbing
    /// the outer runtime provides; the outer `&mut self` path
    /// ([`RuntimeInstance::drop_resource`]) still fires the dtor
    /// before delegating to this inner method.
    pub(crate) fn drop_own(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        let caller = self.owner;
        Ok(table.drop_own_by(handle, caller)?)
    }

    /// §16.9.1 companion to [`Self::drop_own`] for the canon-resource
    /// drop trampoline path: use an explicit `caller`
    /// ([`InstanceOwner`]) instead of `self.owner`. Under wac-plug
    /// composition the shared registry's `self.owner` names the OUTER
    /// (whichever instance first populated the registry), while a
    /// satisfier's guest-side `[resource-drop]T` runs in the
    /// satisfier's instance and must be attributed as such —
    /// otherwise every self-minted drop trips the ownership check.
    /// Kept as a distinct entry point so the M6/M7 direct-drop path
    /// keeps its `self.owner` semantics without a plumbing change.
    pub(crate) fn drop_own_by(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
        caller: wasmcm_resources::InstanceOwner,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.drop_own_by(handle, caller)?)
    }

    /// Ownership-checked borrow start.
    pub(crate) fn begin_borrow(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.begin_lend(handle, self.owner)?)
    }

    /// Borrow-lease release.
    pub(crate) fn end_borrow(
        &mut self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<(), RuntimeError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownResourceId { id })?;
        Ok(table.end_lend(handle)?)
    }
}

/// M12a: per-instance error-context handle table.
///
/// Mirrors the [`wasmcm_resources::ResourceTable`] shape at a
/// minimum-viable level of fidelity: a dense `Vec` of `Option<String>`
/// slots plus a free-list of previously-dropped indices for slot
/// recycling.  Handles are bare `u32` slot indices — the canon spec
/// (§Error-Context) prescribes no generation-tracking for error-
/// context handles (unlike resource own/borrow which carries a
/// generation to defeat stale-handle forging), so the table stays
/// tag-free.
///
/// Payload is a `String` rather than `Arc<str>` because the M12a.2
/// follow-up wire (guest-memory lift) will populate the string
/// in-place after the slot exists; sharing the payload across
/// callers is a non-goal at this milestone.  A `None` payload marks
/// a slot that was minted by a `error-context.new` trampoline whose
/// invocation-time payload lift is still deferred — see the
/// synthesis notes on
/// [`Runtime::synthesize_error_context_new_trampoline`].
#[derive(Debug, Default)]
pub(crate) struct ErrorContextTable {
    /// Dense slot array.  Index is the guest-visible handle; `Some`
    /// means the slot is live, `None` means recycled (present in
    /// `free`) or newly minted with no payload yet.
    slots: Vec<Option<String>>,
    /// Free-list of dropped slot indices, ready for reuse on the
    /// next `insert`.  Reuse is LIFO to minimise the working set of
    /// live indices in `slots`.
    free: Vec<u32>,
}

impl ErrorContextTable {
    /// Construct an empty table.  Consumers should use
    /// [`Default::default`] where possible; this constructor is kept
    /// public within the crate so the initialisation site inside
    /// [`Runtime::instantiate_with_ref_imports`] reads intentionally.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Insert a payload into a fresh slot, recycling a free index
    /// when one is available.  Returns the guest-visible handle.
    ///
    /// `payload = None` marks a slot minted by
    /// `error-context.new` whose invocation-time payload lift is
    /// deferred (M12a.2).  Host-callers that want a fully-populated
    /// slot pass `Some(msg)`.
    pub(crate) fn insert(&mut self, payload: Option<String>) -> u32 {
        if let Some(idx) = self.free.pop() {
            // Reuse a recycled slot.  Safe because `free` only ever
            // holds indices that were valid at drop time.
            self.slots[idx as usize] = payload;
            return idx;
        }
        // Grow the slot array.  The wasmcm-parser rejects a canon
        // section whose ordinal would overflow `u32`; the same bound
        // applies to error-context handles here.
        let idx = self.slots.len();
        assert!(
            u32::try_from(idx).is_ok(),
            "error-context handle space exhausted (u32 overflow)"
        );
        self.slots.push(payload);
        #[allow(clippy::cast_possible_truncation)]
        {
            idx as u32
        }
    }

    /// Read the debug-message payload for a handle without consuming
    /// the slot.  Returns an empty string for a live slot that has
    /// no payload yet (see [`Self::insert`]).  Fails cleanly on an
    /// unknown or already-dropped handle.
    pub(crate) fn debug_message(&self, handle: u32) -> Result<String, RuntimeError> {
        match self.slots.get(handle as usize) {
            Some(Some(s)) => Ok(s.clone()),
            Some(None) => Ok(String::new()),
            None => Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} is out of range (table len = {})",
                self.slots.len()
            ))),
        }
    }

    /// Drop a handle — vacate the slot and record it on the
    /// free-list for later reuse.  Fails cleanly on an unknown or
    /// already-dropped handle.
    pub(crate) fn drop_handle(&mut self, handle: u32) -> Result<(), RuntimeError> {
        let len = self.slots.len();
        if (handle as usize) >= len {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} is out of range (table len = {len})",
            )));
        }
        // Reject a double-drop.  A slot that is `None` AND already
        // enqueued on `free` was dropped once and hasn't been reused;
        // a fresh un-populated `insert` also stores `None` but never
        // sits on `free`, so the pair-check disambiguates cleanly.
        if self.slots[handle as usize].is_none() && self.free.contains(&handle) {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "error-context handle #{handle} already dropped",
            )));
        }
        self.slots[handle as usize] = None;
        self.free.push(handle);
        Ok(())
    }

    /// Number of currently-live handles in the table.  Used by the
    /// M12a smoke tests to assert insert / drop round-trip
    /// arithmetic.  A live slot is any index whose payload is
    /// present — a `None` slot is either recycled (on `free`) or
    /// awaiting the M12a.2 guest-memory payload lift.  Both count as
    /// "not observed by the caller" for accounting purposes.
    pub(crate) fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// M12c: per-instance async-task state.
///
/// Backs the five concrete async-task canon arms — `task.return`,
/// `context.{get,set}`, `backpressure.{inc,dec}`.  Single-task mode:
/// the runtime treats every canon lift as running one implicit task;
/// there is no scheduler, no fiber engine, no waitables.  A future
/// scheduler-aware tier (M12e) will replace this with a per-`TaskId`
/// shape whose observation surface is identical for host callers who
/// stay in the single-task subset.
///
/// # Single-task correctness rationale
///
/// - `task.return` captures into `return_value`.  There is at most
///   one implicit task in flight per instance, so the "who does the
///   returned value belong to?" ambiguity that a real scheduler
///   would have to resolve does not arise.  A double-call to
///   `task.return` within one guest lift is a wire error (the guest
///   would have called `task.return` twice on the same task) —
///   surface as `TaskReturnAlreadySet` so the diagnostic is
///   attributable.
/// - `context.{get,set}` operate on a per-instance `Vec<Option<u64>>`
///   rather than per-task storage.  In single-task mode the two
///   collapse; every context-slot read/write comes from the one
///   implicit task, and the observation surface (host takes state,
///   host sets state) is identical.  A per-task tier will thread
///   `context` inside a `TaskId`-keyed map without changing the
///   canon-op semantics.
/// - `backpressure.{inc,dec}` maintain an unsigned counter.  No
///   scheduler consults it — the guest can still record hints, and
///   the host-facing `RuntimeInstance::backpressure_count` observes
///   them for a smart embedder.  A tier-B scheduler will consult
///   the same counter before scheduling new work.
/// Task identifier space. Monotonic per-runtime `u32` allocated on
/// [`AsyncTaskTable::begin_task`]. Tier-B: distinct in-flight tasks
/// carry distinct context arrays, so a JSPI-suspended lift's
/// `context.set(0, ptr)` survives across an unwind/resume that re-
/// enters `call_export_async_core` for the callback iteration.
pub(crate) type AsyncTaskId = u32;

/// Reserved id for the implicit task that receives context reads and
/// writes when no explicit task lifecycle is active (i.e. host tests
/// that touch `RuntimeInstance::context_get`/`context_set` directly).
/// Callers that go through [`AsyncTaskTable::begin_task`] get ids
/// starting at 1.
pub(crate) const IMPLICIT_TASK_ID: AsyncTaskId = 0;

/// Per-task storage. Extend this struct as tier-B grows (e.g. add
/// `waitables: Vec<WaitableEntry>` for M12e). Kept small on purpose:
/// creating a fresh entry per lift is the hot path.
#[derive(Debug, Default)]
pub(crate) struct TaskEntry {
    /// Context slots for this task. Grow-on-write; `None` reads back
    /// as zero to match the CM spec's zero-init contract.
    context: Vec<Option<u64>>,
}

#[derive(Debug)]
pub(crate) struct AsyncTaskTable {
    /// Backpressure counter.  Unsigned; `dec` saturates at zero.
    pub(crate) backpressure: u32,
    /// Tier-B per-task storage. Always contains an entry for
    /// [`IMPLICIT_TASK_ID`]; explicit tasks live under monotonic ids
    /// allocated by [`Self::begin_task`].
    pub(crate) tasks: BTreeMap<AsyncTaskId, TaskEntry>,
    /// The currently-in-flight explicit task, or `None` for the
    /// implicit-task fallback. `context.get`/`context.set` route
    /// through this task's [`TaskEntry`].
    current_task: Option<AsyncTaskId>,
    /// Re-entry depth for the currently-in-flight task. §15.9: JSPI
    /// suspend/resume in the browser can cause
    /// `call_export_async_core` to nest inside the callback body's
    /// suspended frame. Without this counter, the nested
    /// [`Self::begin_task`] would silently allocate a fresh id and
    /// strand the outer's context slots. With it, nested begin_task
    /// returns the existing id and increments depth; end_task
    /// decrements and only actually retires the task when depth hits
    /// zero. Behavior on non-nested calls is unchanged (depth cycles
    /// 0 → 1 → 0 per lift).
    current_depth: u32,
    /// Next id to hand out on [`Self::begin_task`]. Starts at 1 (id 0
    /// is [`IMPLICIT_TASK_ID`]).
    next_task_id: AsyncTaskId,
    /// The value captured by the current task's `task.return`.  `None`
    /// if no `task.return` has fired since the last
    /// `Self::clear_return_value` (which the outer host caller invokes
    /// via `RuntimeInstance::take_task_return`).
    return_value: Option<ComponentValue>,
    /// Whether the current task has been marked complete via
    /// `task.return`.  Guest-observable through
    /// `RuntimeInstance::task_return_completed`.
    completed: bool,
}

impl Default for AsyncTaskTable {
    fn default() -> Self {
        let mut tasks = BTreeMap::new();
        tasks.insert(IMPLICIT_TASK_ID, TaskEntry::default());
        Self {
            backpressure: 0,
            tasks,
            current_task: None,
            current_depth: 0,
            next_task_id: IMPLICIT_TASK_ID + 1,
            return_value: None,
            completed: false,
        }
    }
}

/// M12c: dedicated error family for the async-task table, symmetric
/// with [`FutureError`].  Rendered through the same
/// `RuntimeError::Unsupported` diagnostic surface.
#[derive(Debug, Clone)]
pub(crate) enum AsyncTaskError {
    /// A second `task.return` fired within the same lift without an
    /// intervening host take.  Single-task mode: at most one
    /// captured value per task lifetime.
    TaskReturnAlreadySet,
}

impl core::fmt::Display for AsyncTaskError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TaskReturnAlreadySet => f.write_str(
                "task.return fired twice on the same implicit task without a \
                 host-side take — M12c single-task mode captures one value \
                 per task lifetime",
            ),
        }
    }
}

// ---------------------------------------------------------------
// §15.9 diagnostic trace ring.
//
// A fixed-capacity ring of records emitted by `set_context`,
// `get_context`, `begin_task`, and `end_task`. Exposed to the host
// (JS or a native tool) via [`trace_dump`] so the browser spike can
// dump post-panic evidence of exactly what task-id / slot / value
// each op saw. The ring is a static `UnsafeCell` — safe on wasm32-
// unknown-unknown (single-threaded) which is where the browser
// spike runs.
//
// The trace is a pure diagnostic surface — dead code for release
// consumers that never call `trace_dump`. Compiled in unconditionally
// so runtime-guest can export the dump without a cargo feature bit.
// ---------------------------------------------------------------

/// One trace-ring entry. `#[repr(C)]` for a stable wire layout the
/// JS side reads directly from wasm memory. Total 32 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TraceEntry {
    /// Op code — 1=set, 2=get, 3=begin_task, 4=end_task.
    pub op: u8,
    _pad0: [u8; 3],
    pub task_id: u32,
    pub slot: u32,
    _pad1: u32,
    pub value_lo: u64,
    pub value_hi: u64,
}

impl TraceEntry {
    const ZERO: Self = Self {
        op: 0,
        _pad0: [0; 3],
        task_id: 0,
        slot: 0,
        _pad1: 0,
        value_lo: 0,
        value_hi: 0,
    };
}

const TRACE_CAP: usize = 256;
const TRACE_ENTRY_SIZE: usize = core::mem::size_of::<TraceEntry>();

/// Fixed-capacity ring. `cursor` is a MONOTONIC write count (not
/// modulo TRACE_CAP), so the reader can tell whether the ring
/// wrapped and where the oldest entry starts.
pub struct TraceRing {
    entries: [TraceEntry; TRACE_CAP],
    cursor: u32,
}

impl TraceRing {
    const fn new() -> Self {
        Self {
            entries: [TraceEntry::ZERO; TRACE_CAP],
            cursor: 0,
        }
    }
}

struct TraceGlobal {
    inner: UnsafeCell<TraceRing>,
}

// SAFETY: wasm32-unknown-unknown is single-threaded. Native tests
// that touch the ring do so serially through the same static.
#[allow(unsafe_code)]
unsafe impl Sync for TraceGlobal {}

static TRACE: TraceGlobal = TraceGlobal {
    inner: UnsafeCell::new(TraceRing::new()),
};

/// Trace op: `context.set(slot, value)` on active task.
pub const TRACE_OP_SET_CONTEXT: u8 = 1;
/// Trace op: `context.get(slot)` on active task; `value` field is
/// what the read returned.
pub const TRACE_OP_GET_CONTEXT: u8 = 2;
/// Trace op: `begin_task` — `slot` field carries new depth,
/// `value_lo` is 1 if this was a nested reuse (existing task),
/// 0 if a fresh allocation.
pub const TRACE_OP_BEGIN_TASK: u8 = 3;
/// Trace op: `end_task` — `slot` field carries new depth after
/// decrement, `value_lo` is `u64::MAX` if this fired on an
/// already-zero depth (spurious drop / over-end).
pub const TRACE_OP_END_TASK: u8 = 4;

/// Record a diagnostic entry. Cheap: one write into the ring, no
/// allocation. Cursor wraps modulo `TRACE_CAP` for storage but the
/// exposed count is monotonic.
#[allow(unsafe_code)]
pub fn trace_record(op: u8, task_id: u32, slot: u32, value: u64) {
    // SAFETY: single-threaded target; the static is only touched
    // through this function and `trace_dump`, and both hold the
    // reference just long enough for one op.
    unsafe {
        let ring = &mut *TRACE.inner.get();
        let idx = (ring.cursor as usize) % TRACE_CAP;
        ring.entries[idx] = TraceEntry {
            op,
            _pad0: [0; 3],
            task_id,
            slot,
            _pad1: 0,
            value_lo: value,
            value_hi: 0,
        };
        ring.cursor = ring.cursor.wrapping_add(1);
    }
}

/// Copy the ring contents + cursor into `out`. Layout:
///
/// ```text
///   [ TraceEntry × TRACE_CAP | u32 cursor ]
///   = 256 * 32 + 4 = 8196 bytes
/// ```
///
/// Returns the number of bytes actually written (clamped to
/// `out.len()`). Truncating loses tail entries or the cursor — the
/// caller should allocate the full 8196 bytes for a lossless dump.
#[allow(unsafe_code)]
pub fn trace_dump(out: &mut [u8]) -> usize {
    // SAFETY: single-threaded; the read borrow releases before this
    // function returns.
    unsafe {
        let ring = &*TRACE.inner.get();
        let entries_bytes = TRACE_ENTRY_SIZE * TRACE_CAP;
        let total = entries_bytes + 4;
        let n = out.len().min(total);
        let entries_slice = core::slice::from_raw_parts(
            (&ring.entries as *const _) as *const u8,
            entries_bytes,
        );
        let copy_entries = entries_bytes.min(n);
        out[..copy_entries].copy_from_slice(&entries_slice[..copy_entries]);
        if n >= entries_bytes + 4 {
            let cursor_bytes = ring.cursor.to_le_bytes();
            out[entries_bytes..entries_bytes + 4].copy_from_slice(&cursor_bytes);
        }
        n
    }
}

impl AsyncTaskTable {
    /// Which task should host context read/write. Explicit if
    /// [`Self::begin_task`] is active; falls back to
    /// [`IMPLICIT_TASK_ID`] otherwise so direct host tests that
    /// touch context without a lifecycle still round-trip.
    fn active_task(&self) -> AsyncTaskId {
        self.current_task.unwrap_or(IMPLICIT_TASK_ID)
    }

    /// Read a context slot's raw `u64` payload.  Unset slots read
    /// back as zero to match the CM spec's zero-init contract; the
    /// caller narrows to i32 or i64 per the canon op's declared type.
    /// Tier-B: routes through the currently-active task's entry.
    pub(crate) fn get_context(&self, slot: u32) -> u64 {
        let id = self.active_task();
        let value = self
            .tasks
            .get(&id)
            .and_then(|entry| entry.context.get(slot as usize).copied())
            .flatten()
            .unwrap_or(0);
        trace_record(TRACE_OP_GET_CONTEXT, id, slot, value);
        value
    }

    /// Write a context slot.  Grows the active task's context array on
    /// demand. Tier-B: keyed by the currently-active task so a JSPI
    /// suspend/resume that re-enters `call_export_async_core` for the
    /// callback iteration still sees the pointer the lift stashed.
    pub(crate) fn set_context(&mut self, slot: u32, value: u64) {
        let id = self.active_task();
        trace_record(TRACE_OP_SET_CONTEXT, id, slot, value);
        let entry = self.tasks.entry(id).or_default();
        let idx = slot as usize;
        if idx >= entry.context.len() {
            entry.context.resize(idx + 1, None);
        }
        entry.context[idx] = Some(value);
    }

    /// Tier-B: enter an async task scope. Returns the task id whose
    /// context ops (`context.get`/`context.set`) should key against.
    ///
    /// Called from [`RuntimeInstance::call_export_async_core`] at the
    /// start of each async lift. §15.9: nested entry during a
    /// suspended in-flight task (e.g. JSPI resume of a callback body
    /// that re-enters `call_export_async_core`) returns the existing
    /// task id and increments a depth counter. The outer's
    /// `end_task` decrements; the entry only retires when depth hits
    /// zero. Non-nested calls behave exactly as before (0 → 1 → 0).
    ///
    /// The nested-reuse path is why the browser counter's mount
    /// stopped tripping wit-bindgen's
    /// `assert!(!state.is_null())` in the inline-callback body:
    /// before this change, a nested begin_task would allocate a
    /// fresh id and strand the outer's `context.set(state)` pointer.
    pub(crate) fn begin_task(&mut self) -> AsyncTaskId {
        if let Some(existing) = self.current_task {
            self.current_depth = self.current_depth.saturating_add(1);
            trace_record(TRACE_OP_BEGIN_TASK, existing, self.current_depth, 1);
            return existing;
        }
        let id = self.next_task_id;
        self.next_task_id = self.next_task_id.saturating_add(1);
        self.tasks.insert(id, TaskEntry::default());
        self.current_task = Some(id);
        self.current_depth = 1;
        self.return_value = None;
        self.completed = false;
        trace_record(TRACE_OP_BEGIN_TASK, id, 1, 0);
        id
    }

    /// Tier-B: exit an async task scope. Symmetric with
    /// [`Self::begin_task`]. Decrements the re-entry depth counter;
    /// only actually retires the current task's per-task storage
    /// when depth hits zero — so a JSPI-driven nested exit does not
    /// prematurely clear the outer's context.
    ///
    /// Idempotent when no task is in flight (depth already zero).
    pub(crate) fn end_task(&mut self) {
        let cur = self.current_task.unwrap_or(0);
        if self.current_depth == 0 {
            trace_record(TRACE_OP_END_TASK, cur, 0, u64::MAX);
            return;
        }
        self.current_depth -= 1;
        trace_record(TRACE_OP_END_TASK, cur, self.current_depth, 0);
        if self.current_depth == 0 {
            if let Some(id) = self.current_task.take() {
                self.tasks.remove(&id);
            }
        }
    }

    /// Diagnostic accessor — the id of the currently-active task, or
    /// `None` when running against the implicit fallback. Used by
    /// tier-B regression tests to observe that `begin_task`/`end_task`
    /// bracket the lift.
    #[cfg(test)]
    pub(crate) fn current_task(&self) -> Option<AsyncTaskId> {
        self.current_task
    }


    /// Bump the backpressure counter.  Saturating on `u32::MAX`.
    pub(crate) fn backpressure_inc(&mut self) {
        self.backpressure = self.backpressure.saturating_add(1);
    }

    /// Decrement the backpressure counter.  Saturating at zero — a
    /// spurious over-decrement is a benign bookkeeping race in
    /// single-task mode (see the struct-level rationale).
    pub(crate) fn backpressure_dec(&mut self) {
        self.backpressure = self.backpressure.saturating_sub(1);
    }

    /// Current backpressure counter.
    pub(crate) const fn backpressure_count(&self) -> u32 {
        self.backpressure
    }

    /// Capture a `task.return` value.  Fails cleanly on a second
    /// call within the same task lifetime — that would either drop
    /// the earlier value silently or clobber it; both are wrong.
    pub(crate) fn set_return_value(
        &mut self,
        value: ComponentValue,
    ) -> Result<(), AsyncTaskError> {
        if self.completed {
            return Err(AsyncTaskError::TaskReturnAlreadySet);
        }
        self.return_value = Some(value);
        self.completed = true;
        Ok(())
    }

    /// Consume the captured `task.return` value.  Returns `None` if
    /// no `task.return` has fired since the last take (or the
    /// instance is fresh).  Clears the `completed` flag so the next
    /// task can capture cleanly.
    pub(crate) fn take_return_value(&mut self) -> Option<ComponentValue> {
        self.completed = false;
        self.return_value.take()
    }

    /// Whether the current implicit task has fired `task.return`.
    pub(crate) const fn task_return_completed(&self) -> bool {
        self.completed
    }

    /// Legacy tier-A entrypoint retained for direct-host tests that
    /// wrote against the pre-tier-B API. Tier-B replaced the shared
    /// per-instance context array with per-task entries, so "reset"
    /// now means "drop any in-flight task and clear the implicit
    /// fallback's slots". Prefer [`Self::begin_task`] /
    /// [`Self::end_task`] in new code — those bracket the lifetime
    /// wit-bindgen-rt's async_support actually cares about.
    #[allow(dead_code)] // tier-B subsumes this; kept for the reset-still-works regression test
    pub(crate) fn reset_for_new_task(&mut self) {
        // Force full teardown regardless of depth — the legacy caller
        // wants a clean slate, not depth-aware end_task semantics.
        if let Some(id) = self.current_task.take() {
            self.tasks.remove(&id);
        }
        self.current_depth = 0;
        if let Some(entry) = self.tasks.get_mut(&IMPLICIT_TASK_ID) {
            entry.context.clear();
        }
        self.return_value = None;
        self.completed = false;
    }
}

/// Shorthand for the `Arc<Mutex<...>>` shape the trampolines capture.
pub(crate) type SharedResourceRegistry = Arc<nospin::Mutex<CanonResourceRegistry>>;
