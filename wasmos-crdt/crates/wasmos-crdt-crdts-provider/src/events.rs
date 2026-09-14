//! State-based diff → wasmos [`ChangeEvent`] translation.
//!
//! rust-crdt is a state-based CRDT library (`crdts::CvRDT::merge`),
//! so there is no per-op observation callback to hook. Events reach
//! `pending` via two independent paths:
//!
//! # Path A — local mutations (direct emission)
//!
//! Container adapters know exactly which op they just performed —
//! `increment(3)` is unambiguously a [`ChangeKind::CounterDelta(3)`]
//! for the local peer, `add("x")` is a [`ChangeKind::SetAdd("x")`].
//! Each mutating call pushes the corresponding event straight into
//! the shared `pending` buffer after applying the op locally. No
//! diffing required; the emission is one-to-one with the trait
//! call.
//!
//! # Path B — remote `apply_delta` (pre/post-state diff)
//!
//! [`crate::CrdtsDocument::apply_delta`] decodes the peer's framed
//! `DocState` and merges each named primitive into the local copy.
//! Because state-based merge surfaces no per-op information, events
//! are reconstructed by snapshotting the local primitive *before*
//! merge, merging, then diffing the two readings:
//!
//! * **Counter** — [`PNCounter::read`] returns a [`BigInt`] total.
//!   If the post-merge total differs from the pre-merge total, emit
//!   one [`ChangeKind::CounterDelta`] carrying `post - pre`
//!   saturated to `i64`. This is coarse: a batch of remote
//!   increments folded across multiple peers surfaces as a single
//!   scalar `CounterDelta` rather than one per peer or per op.
//!   Consumers wanting per-peer attribution should pick an op-based
//!   provider (Loro / yrs / Automerge).
//! * **Set** — snapshot [`Orswot::read`]`.val` as a
//!   [`HashSet<String>`]. Elements in `post \ pre` become
//!   [`ChangeKind::SetAdd`]; elements in `pre \ post` become
//!   [`ChangeKind::SetDelete`]. Observed-remove semantics on the
//!   underlying OR-set mean an add + causally-later remove from
//!   another peer nets to a `SetDelete` on our side once we merge
//!   the peer's state.
//!
//! Idempotent re-apply is naturally quiet: the second merge of the
//! same state finds `pre == post` for the counter (no event) and
//! empty symmetric-difference for the set (no events).
//!
//! # Path shape
//!
//! rust-crdt has no nested-container model — [`crate::root_slot`]
//! rejects any path whose length is not exactly 1 — so every
//! emitted event carries a single-element `[name]` path.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crdts::{Orswot, PNCounter};
use num_bigint::BigInt;

use wasmos_crdt_provider::{ChangeEvent, ChangeKind};

use crate::containers::bigint_to_i64_saturating;

/// Shared buffer of pending change-events. The document holds one;
/// every open container adapter holds an [`Arc`] clone of the same
/// buffer so local mutations (Path A) and `apply_delta` diffs
/// (Path B) both land in the same drain sink.
pub(crate) type PendingBuffer = Arc<Mutex<Vec<ChangeEvent>>>;

/// Fresh empty buffer, allocated at document open time.
pub(crate) fn new_buffer() -> PendingBuffer {
    Arc::new(Mutex::new(Vec::new()))
}

/// Snapshot a counter's total for diffing. Thin wrapper so callers
/// don't have to import [`crdts`] traits at each use.
pub(crate) fn counter_snapshot(pnc: &PNCounter<u64>) -> BigInt {
    pnc.read()
}

/// Snapshot a set's live element view for diffing.
/// [`Orswot::read`] materialises the observed-set once; the
/// resulting [`HashSet<String>`] backs the two-sided difference
/// [`diff_set`] performs below.
pub(crate) fn set_snapshot(orswot: &Orswot<String, u64>) -> HashSet<String> {
    orswot.read().val
}

/// Emit a single [`ChangeKind::CounterDelta`] event if the
/// counter's total changed across the merge. Zero-delta emits are
/// suppressed — they carry no information for a polling consumer.
///
/// `post - pre` is evaluated in [`BigInt`] space and then saturated
/// to `i64` at the interface boundary because rust-crdt's PN
/// counter reads a `BigInt` that can, in adversarial cross-peer
/// arithmetic, sit outside the `i64` range.
pub(crate) fn diff_counter(pending: &PendingBuffer, name: &str, pre: &BigInt, post: &BigInt) {
    if pre == post {
        return;
    }
    let delta = post - pre;
    let delta_i64 = bigint_to_i64_saturating(&delta);
    push(
        pending,
        ChangeEvent {
            path: vec![name.to_string()],
            kind: ChangeKind::CounterDelta(delta_i64),
        },
    );
}

/// Emit [`ChangeKind::SetAdd`] events for every element newly
/// present after merge and [`ChangeKind::SetDelete`] events for
/// every element the merge caused to disappear. Ordering of the
/// emitted events within a single diff is unspecified — the
/// underlying [`HashSet`] iterators are unordered.
pub(crate) fn diff_set(
    pending: &PendingBuffer,
    name: &str,
    pre: &HashSet<String>,
    post: &HashSet<String>,
) {
    for added in post.difference(pre) {
        push(
            pending,
            ChangeEvent {
                path: vec![name.to_string()],
                kind: ChangeKind::SetAdd(added.clone()),
            },
        );
    }
    for removed in pre.difference(post) {
        push(
            pending,
            ChangeEvent {
                path: vec![name.to_string()],
                kind: ChangeKind::SetDelete(removed.clone()),
            },
        );
    }
}

/// Push one event into the pending buffer. A poisoned mutex here
/// means the drain side panicked while collecting the last batch;
/// dropping the event is the safe choice — a subsequent drain will
/// observe the fresh state naturally once the panic unwinds.
pub(crate) fn push(pending: &PendingBuffer, event: ChangeEvent) {
    if let Ok(mut sink) = pending.lock() {
        sink.push(event);
    }
}

/// Take the buffer's contents, leaving it empty. A poisoned mutex
/// yields an empty vec — matches the "second drain returns empty"
/// contract the other providers ship.
pub(crate) fn drain(pending: &PendingBuffer) -> Vec<ChangeEvent> {
    pending
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default()
}
