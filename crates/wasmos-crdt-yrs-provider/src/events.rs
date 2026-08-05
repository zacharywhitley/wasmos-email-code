//! yrs typed-event → wasmos [`ChangeEvent`] translation.
//!
//! # Subscription shape (0.1 pick)
//!
//! **Fine-grained**: per-root-container observers, installed lazily
//! the first time the caller opens a root container through
//! `open_map` / `open_array` / `open_text` / `open_set`.
//!
//! Rationale:
//!
//! * **Precision.** yrs exposes typed events (`MapEvent`,
//!   `ArrayEvent`, `TextEvent`) that translate directly to the
//!   [`ChangeKind`] variants — one event per changed key / range /
//!   splice. The alternative (a single [`Doc::observe_update_v2`])
//!   only yields opaque update bytes; decoding them would duplicate
//!   what yrs already computed for us.
//! * **Matches Loro's shape.** Both providers emit the same event
//!   granularity, so consumers can write portable polling code.
//! * **Awareness stays out.** Awareness updates are not part of
//!   `take_pending_changes` under either backend (design §11 P2:
//!   awareness is a side-channel; it has no CRDT delta path).
//!
//! # Caveat: containers opened after the first `apply_delta`
//!
//! Observers are attached on `open_*`. A remote peer's update that
//! touches a root container this side has *never* opened will not
//! surface in `take_pending_changes` — no observer, no event. The
//! consumer contract on the WIT side ("something at this path
//! changed") only holds for containers the consumer has expressed
//! interest in by opening. This matches the WIT `path: list<string>`
//! discipline: to observe a path, you first open it. Documented on
//! `YrsDocument::open_*`.
//!
//! # Translation table
//!
//! | yrs event              | Emitted [`ChangeKind`]                                                                   |
//! |------------------------|-------------------------------------------------------------------------------------------|
//! | `MapEvent.keys()`      | `Inserted`/`Updated` → [`ChangeKind::MapSet`], `Removed` → [`ChangeKind::MapDelete`]      |
//! | `ArrayEvent.delta()`   | `Added(vec)` → one [`ChangeKind::ArrayInsert`] per element; `Removed(n)` → n [`ChangeKind::ArrayDelete`] at the running position |
//! | `TextEvent.delta()`    | one [`ChangeKind::TextSplice`] per non-`Retain` op; adjacent `Inserted` + `Deleted` coalesced |
//! | `YrsSet` (=`MapEvent`) | `Inserted` → [`ChangeKind::SetAdd`], `Removed` → [`ChangeKind::SetDelete`], `Updated` folded into `SetAdd` |
//!
//! Text `deleted` / `inserted_len` are in whatever unit the doc's
//! `OffsetKind` uses (default `Bytes`); yrs is UTF-8 byte-indexed
//! there, in contrast to Loro's Unicode-scalar indexing. Documented
//! on [`crate::YrsDocument::take_pending_changes`].

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use wasmos_crdt_provider::{ChangeEvent, ChangeKind};
use wasmos_crdt_types::Path;
use yrs::types::map::MapEvent;
use yrs::types::text::TextEvent;
use yrs::types::{array::ArrayEvent, Change, Delta, EntryChange, Observable};
use yrs::{ArrayRef, MapRef, Subscription, TextRef, TransactionMut};

/// Buffer of pending events. Shared between the per-container
/// callbacks and [`crate::YrsDocument::take_pending_changes`].
pub(crate) type PendingBuffer = Arc<Mutex<Vec<ChangeEvent>>>;

/// Marker distinguishing a container's *observer flavour* — a
/// yrs-side `MapRef` may be observed as either a wasmos `Map` (emit
/// `MapSet`/`MapDelete`) or as a wasmos `Set` (emit `SetAdd`/
/// `SetDelete`). Sets are modelled on `YMap` in the yrs provider, so
/// the same underlying event has to fork per surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ObservedAs {
    Map,
    Array,
    Text,
    Set,
}

/// State shared between the [`YrsDocument`](crate::YrsDocument)
/// struct and the observer callbacks. Kept in one place so the
/// per-root-container `ensure_*` helpers can consult "have we already
/// observed this?" and stash the [`Subscription`] handle in the same
/// mutex round-trip.
#[derive(Default)]
pub(crate) struct ObserverState {
    /// Which `(root name, flavour)` pairs already have an observer
    /// installed. Guards against double-install if the caller opens
    /// the same container twice.
    installed: HashSet<(String, ObservedAs)>,
    /// Handles kept alive so the observers keep firing. Dropped only
    /// when the document is dropped.
    subs: Vec<Subscription>,
}

/// Shared handle bundling the pending buffer and the observer-state
/// map. Both need to live on the document *and* be reachable from the
/// registration helpers.
#[derive(Default, Clone)]
pub(crate) struct Observers {
    pub(crate) pending: PendingBuffer,
    pub(crate) state: Arc<Mutex<ObserverState>>,
}

impl Observers {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

/// Install a `MapRef` observer under the given root name if one is
/// not already installed for that flavour. Reentrant across repeated
/// `open_map` / `open_set` calls.
pub(crate) fn ensure_map_observer(
    obs: &Observers,
    root_name: &str,
    map_ref: &MapRef,
    flavour: ObservedAs,
) {
    debug_assert!(matches!(flavour, ObservedAs::Map | ObservedAs::Set));
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    if state.installed.contains(&(root_name.to_string(), flavour)) {
        return;
    }
    let name = Arc::<str>::from(root_name);
    let pending = Arc::clone(&obs.pending);
    let sub = map_ref.observe(move |txn: &TransactionMut, e: &MapEvent| {
        push_map_event(&pending, &name, flavour, e, txn);
    });
    state.subs.push(sub);
    state.installed.insert((root_name.to_string(), flavour));
}

/// Install an `ArrayRef` observer under the given root name.
pub(crate) fn ensure_array_observer(obs: &Observers, root_name: &str, array_ref: &ArrayRef) {
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    if state
        .installed
        .contains(&(root_name.to_string(), ObservedAs::Array))
    {
        return;
    }
    let name = Arc::<str>::from(root_name);
    let pending = Arc::clone(&obs.pending);
    let sub = array_ref.observe(move |txn: &TransactionMut, e: &ArrayEvent| {
        push_array_event(&pending, &name, e, txn);
    });
    state.subs.push(sub);
    state
        .installed
        .insert((root_name.to_string(), ObservedAs::Array));
}

/// Install a `TextRef` observer under the given root name.
pub(crate) fn ensure_text_observer(obs: &Observers, root_name: &str, text_ref: &TextRef) {
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    if state
        .installed
        .contains(&(root_name.to_string(), ObservedAs::Text))
    {
        return;
    }
    let name = Arc::<str>::from(root_name);
    let pending = Arc::clone(&obs.pending);
    let sub = text_ref.observe(move |txn: &TransactionMut, e: &TextEvent| {
        push_text_event(&pending, &name, e, txn);
    });
    state.subs.push(sub);
    state
        .installed
        .insert((root_name.to_string(), ObservedAs::Text));
}

// --- translators -----------------------------------------------------

fn push_map_event(
    pending: &PendingBuffer,
    name: &str,
    flavour: ObservedAs,
    event: &MapEvent,
    txn: &TransactionMut,
) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    for (key, change) in event.keys(txn) {
        let key_str = key.to_string();
        let kind = match (flavour, change) {
            (ObservedAs::Map, EntryChange::Inserted(_) | EntryChange::Updated(_, _)) => {
                ChangeKind::MapSet(key_str)
            }
            (ObservedAs::Map, EntryChange::Removed(_)) => ChangeKind::MapDelete(key_str),
            (ObservedAs::Set, EntryChange::Inserted(_) | EntryChange::Updated(_, _)) => {
                ChangeKind::SetAdd(key_str)
            }
            (ObservedAs::Set, EntryChange::Removed(_)) => ChangeKind::SetDelete(key_str),
            // Array / Text flavours never call this helper; the
            // debug_assert in ensure_map_observer guards installation.
            _ => continue,
        };
        sink.push(ChangeEvent {
            path: vec![name.to_string()],
            kind,
        });
    }
}

fn push_array_event(pending: &PendingBuffer, name: &str, event: &ArrayEvent, txn: &TransactionMut) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    let path: Path = vec![name.to_string()];
    let mut pos: u32 = 0;
    for change in event.delta(txn) {
        match change {
            Change::Retain(n) => {
                pos = pos.saturating_add(*n);
            }
            Change::Added(values) => {
                for _ in values {
                    sink.push(ChangeEvent {
                        path: path.clone(),
                        kind: ChangeKind::ArrayInsert(pos),
                    });
                    pos = pos.saturating_add(1);
                }
            }
            Change::Removed(n) => {
                for _ in 0..*n {
                    sink.push(ChangeEvent {
                        path: path.clone(),
                        kind: ChangeKind::ArrayDelete(pos),
                    });
                }
            }
        }
    }
}

fn push_text_event(pending: &PendingBuffer, name: &str, event: &TextEvent, txn: &TransactionMut) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    let path: Path = vec![name.to_string()];
    let mut pos: u32 = 0;
    let deltas = event.delta(txn);
    let mut i = 0;
    while i < deltas.len() {
        match &deltas[i] {
            Delta::Retain(n, _) => {
                pos = pos.saturating_add(*n);
                i += 1;
            }
            Delta::Inserted(value, _) => {
                let inserted_len = insert_len(value);
                // Coalesce with an immediately-following Deleted so
                // a single replacement surfaces as one splice.
                let mut deleted = 0u32;
                if let Some(Delta::Deleted(d)) = deltas.get(i + 1) {
                    deleted = *d;
                    i += 1;
                }
                sink.push(ChangeEvent {
                    path: path.clone(),
                    kind: ChangeKind::TextSplice {
                        at: pos,
                        deleted,
                        inserted_len,
                    },
                });
                pos = pos.saturating_add(inserted_len);
                i += 1;
            }
            Delta::Deleted(n) => {
                sink.push(ChangeEvent {
                    path: path.clone(),
                    kind: ChangeKind::TextSplice {
                        at: pos,
                        deleted: *n,
                        inserted_len: 0,
                    },
                });
                i += 1;
            }
        }
    }
}

/// yrs `Delta::Inserted` for text always contains a scalar string
/// value wrapped in [`yrs::Out::Any(Any::String(...))`]. Length is
/// measured in the doc's `OffsetKind` unit; the default (Bytes) means
/// UTF-8 bytes.
fn insert_len(out: &yrs::Out) -> u32 {
    match out {
        yrs::Out::Any(yrs::Any::String(s)) => u32::try_from(s.len()).unwrap_or(u32::MAX),
        // Non-string inserts (rare in text — happens if a consumer
        // inserted an embed) surface as one-unit splices so the
        // caller sees "something changed here".
        _ => 1,
    }
}
