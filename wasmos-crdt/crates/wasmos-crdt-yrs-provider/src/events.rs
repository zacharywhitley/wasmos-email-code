//! yrs typed-event → wasmos [`ChangeEvent`] translation.
//!
//! # Subscription shape (0.1 pick)
//!
//! **Fine-grained**: per-container observers, installed lazily
//! the first time the caller opens a container through
//! `open_map` / `open_array` / `open_text` / `open_set` /
//! `open_counter`. Since 2026-08-05 the observer keying is
//! *path-based* (`Vec<String>` + [`ObservedAs`]) rather than
//! root-name-based, so a nested container at
//! `["outer", "inner"]` gets its own observer distinct from the
//! `["outer"]` observer above it.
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
//! touches a container this side has *never* opened will not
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
//! | `MapEvent.keys()` scalar `Inserted`/`Updated` | [`ChangeKind::MapSet`] at `path`                                    |
//! | `MapEvent.keys()` container `Inserted`/`Updated` | [`ChangeKind::ContainerCreated`] at `path + [key]` — a nested map/array/text just got planted at that slot |
//! | `MapEvent.keys()` `Removed`     | [`ChangeKind::MapDelete`] at `path`                                    |
//! | `ArrayEvent.delta()` scalar `Added` | one [`ChangeKind::ArrayInsert`] per element                        |
//! | `ArrayEvent.delta()` container `Added` | [`ChangeKind::ContainerCreated`] at `path + [pos]` per planted container; running index still advances |
//! | `ArrayEvent.delta()` `Removed(n)` | n [`ChangeKind::ArrayDelete`] at the running position                |
//! | `TextEvent.delta()`    | one [`ChangeKind::TextSplice`] per non-`Retain` op; adjacent `Inserted` + `Deleted` coalesced |
//! | `YrsSet` (=`MapEvent`) | `Inserted` → [`ChangeKind::SetAdd`], `Removed` → [`ChangeKind::SetDelete`], `Updated` folded into `SetAdd`. yrs sets never carry container values (the Set adapter writes `Any::Null` only) so no `ContainerCreated` event is possible on this flavour. |
//! | `YrsCounter` (=`MapEvent`) | one [`ChangeKind::CounterDelta`] summing `pos:*` (positive) and `neg:*` (negative) contributions across the callback fire |
//!
//! # ContainerCreated path shape and observer contract
//!
//! Matches the Automerge / Loro providers: the event's path names
//! the **new** container (parent path + slot), not the parent
//! itself. A consumer wanting the parent walks `path[..path.len()-1]`.
//!
//! Because this backend attaches observers per container on
//! `open_*`, a container plant only surfaces if the **parent**
//! container already has an observer installed — i.e. it must have
//! been opened at least once. A caller opening `["a", "b", "c"]`
//! directly (with no prior `open_*(["a"])` / `open_*(["a", "b"])`)
//! will not see `ContainerCreated` events for the intermediate `b`
//! or terminal `c` plants; those plants happened before any
//! observer covered their respective parents. This is the same
//! fine-grained observer contract that applies to every other
//! `ChangeEvent` this backend emits.
//!
//! Root-container creation (`doc.get_or_insert_map("outer")` via a
//! first `open_map(["outer"])`) does NOT surface a
//! `ContainerCreated` event: the observer is installed after the
//! walker has already handed back the (possibly-newly-created)
//! root handle, and there is no parent observer to fire against
//! anyway. Matches Loro's posture on root containers and
//! Automerge's empty-path drop.
//!
//! Text `deleted` / `inserted_len` are in whatever unit the doc's
//! `OffsetKind` uses (default `Bytes`); yrs is UTF-8 byte-indexed
//! there, in contrast to Loro's Unicode-scalar indexing. Documented
//! on [`crate::YrsDocument::take_pending_changes`].

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use wasmos_crdt_provider::{ChangeEvent, ChangeKind};
use wasmos_crdt_types::{ContainerKind, Path};
use yrs::types::map::MapEvent;
use yrs::types::text::TextEvent;
use yrs::types::{array::ArrayEvent, Change, Delta, EntryChange, Observable};
use yrs::{Any, ArrayRef, MapRef, Out, Subscription, TextRef, TransactionMut};

/// Buffer of pending events. Shared between the per-container
/// callbacks and [`crate::YrsDocument::take_pending_changes`].
pub(crate) type PendingBuffer = Arc<Mutex<Vec<ChangeEvent>>>;

/// Marker distinguishing a container's *observer flavour* — a
/// yrs-side `MapRef` may be observed as either a wasmos `Map` (emit
/// `MapSet`/`MapDelete`), a wasmos `Set` (emit `SetAdd`/`SetDelete`),
/// or a wasmos `Counter` (emit a summed [`ChangeKind::CounterDelta`]
/// across every `pos:*` / `neg:*` key touched in one callback fire).
/// The three surfaces share `MapRef` storage in the yrs provider, so
/// the same underlying event has to fork per surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ObservedAs {
    Map,
    Array,
    Text,
    Set,
    Counter,
}

/// State shared between the [`YrsDocument`](crate::YrsDocument)
/// struct and the observer callbacks. Kept in one place so the
/// per-container `ensure_*` helpers can consult "have we already
/// observed this?" and stash the [`Subscription`] handle in the same
/// mutex round-trip.
#[derive(Default)]
pub(crate) struct ObserverState {
    /// Which `(path, flavour)` pairs already have an observer
    /// installed. Path-based since 2026-08-05 so nested containers
    /// register their own observers independent of any parent-path
    /// observer above them. Guards against double-install if the
    /// caller opens the same container twice at the same path.
    installed: HashSet<(Vec<String>, ObservedAs)>,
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

/// Install a `MapRef` observer at the given path if one is not
/// already installed for that flavour. Reentrant across repeated
/// `open_map` / `open_set` / `open_counter` calls on the same path.
///
/// `flavour` must be one of [`ObservedAs::Map`], [`ObservedAs::Set`],
/// or [`ObservedAs::Counter`] — the three surfaces that ride on the
/// yrs `MapRef` type. Array and Text observers use the dedicated
/// helpers below.
pub(crate) fn ensure_map_observer(
    obs: &Observers,
    path: &[String],
    map_ref: &MapRef,
    flavour: ObservedAs,
) {
    debug_assert!(matches!(
        flavour,
        ObservedAs::Map | ObservedAs::Set | ObservedAs::Counter
    ));
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    let key = (path.to_vec(), flavour);
    if state.installed.contains(&key) {
        return;
    }
    // Snapshot the path into an Arc<[String]> once at install time so
    // the observer closure holds a single ref-counted view instead of
    // cloning per event fire. Every emitted `ChangeEvent.path` clones
    // this snapshot to a fresh Vec so the buffered value stays
    // independent of the observer's lifetime.
    let path_snapshot: Arc<[String]> = Arc::from(path.to_vec());
    let pending = Arc::clone(&obs.pending);
    let sub = map_ref.observe(move |txn: &TransactionMut, e: &MapEvent| match flavour {
        ObservedAs::Counter => push_counter_event(&pending, &path_snapshot, e, txn),
        _ => push_map_event(&pending, &path_snapshot, flavour, e, txn),
    });
    state.subs.push(sub);
    state.installed.insert(key);
}

/// Install an `ArrayRef` observer at the given path.
pub(crate) fn ensure_array_observer(obs: &Observers, path: &[String], array_ref: &ArrayRef) {
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    let key = (path.to_vec(), ObservedAs::Array);
    if state.installed.contains(&key) {
        return;
    }
    let path_snapshot: Arc<[String]> = Arc::from(path.to_vec());
    let pending = Arc::clone(&obs.pending);
    let sub = array_ref.observe(move |txn: &TransactionMut, e: &ArrayEvent| {
        push_array_event(&pending, &path_snapshot, e, txn);
    });
    state.subs.push(sub);
    state.installed.insert(key);
}

/// Install a `TextRef` observer at the given path.
pub(crate) fn ensure_text_observer(obs: &Observers, path: &[String], text_ref: &TextRef) {
    let Ok(mut state) = obs.state.lock() else {
        return;
    };
    let key = (path.to_vec(), ObservedAs::Text);
    if state.installed.contains(&key) {
        return;
    }
    let path_snapshot: Arc<[String]> = Arc::from(path.to_vec());
    let pending = Arc::clone(&obs.pending);
    let sub = text_ref.observe(move |txn: &TransactionMut, e: &TextEvent| {
        push_text_event(&pending, &path_snapshot, e, txn);
    });
    state.subs.push(sub);
    state.installed.insert(key);
}

// --- translators -----------------------------------------------------

fn push_map_event(
    pending: &PendingBuffer,
    path: &[String],
    flavour: ObservedAs,
    event: &MapEvent,
    txn: &TransactionMut,
) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    for (key, change) in event.keys(txn) {
        let key_str = key.to_string();
        // Container-plant discrimination on the Map flavour: an
        // `Inserted` / `Updated` whose new value is a yrs container
        // handle surfaces as `ContainerCreated` at the child's own
        // path (parent + slot), matching the Automerge / Loro
        // providers. Set flavour never sees a container (adapter
        // writes `Any::Null` only), so it stays on the SetAdd
        // route; the `entry_container_kind` guard is a defensive
        // check rather than a real branch on that path.
        let new_value = match change {
            EntryChange::Inserted(v) | EntryChange::Updated(_, v) => Some(v),
            EntryChange::Removed(_) => None,
        };
        let container_kind = new_value.and_then(entry_container_kind);
        let kind = match (flavour, change, container_kind) {
            (ObservedAs::Map, EntryChange::Inserted(_) | EntryChange::Updated(_, _), Some(k)) => {
                let mut event_path = path.to_vec();
                event_path.push(key_str);
                sink.push(ChangeEvent {
                    path: event_path,
                    kind: ChangeKind::ContainerCreated(k),
                });
                continue;
            }
            (ObservedAs::Map, EntryChange::Inserted(_) | EntryChange::Updated(_, _), None) => {
                ChangeKind::MapSet(key_str)
            }
            (ObservedAs::Map, EntryChange::Removed(_), _) => ChangeKind::MapDelete(key_str),
            (ObservedAs::Set, EntryChange::Inserted(_) | EntryChange::Updated(_, _), _) => {
                ChangeKind::SetAdd(key_str)
            }
            (ObservedAs::Set, EntryChange::Removed(_), _) => ChangeKind::SetDelete(key_str),
            // Array / Text / Counter flavours never route here; the
            // debug_assert in ensure_map_observer + the Counter arm
            // in the observer closure guard installation and dispatch.
            _ => continue,
        };
        sink.push(ChangeEvent {
            path: path.to_vec(),
            kind,
        });
    }
}

/// Map a yrs [`Out`] variant to the wasmos [`ContainerKind`] it
/// represents, or `None` for scalars (`Out::Any`) and container
/// shapes with no wasmos analogue in 0.1
/// ([`Out::YXmlElement`]/[`Out::YXmlFragment`]/[`Out::YXmlText`] —
/// xml is not part of the wasmos surface — plus [`Out::YDoc`]
/// subdocuments and [`Out::UndefinedRef`]; the "weak"-feature
/// [`Out::YWeakLink`] variant is not compiled in). A `None` here
/// means "don't emit a `ContainerCreated` event"; the caller falls
/// back to the scalar-appropriate variant.
fn entry_container_kind(out: &Out) -> Option<ContainerKind> {
    match out {
        Out::YMap(_) => Some(ContainerKind::Map),
        Out::YArray(_) => Some(ContainerKind::Array),
        Out::YText(_) => Some(ContainerKind::Text),
        Out::Any(_)
        | Out::YXmlElement(_)
        | Out::YXmlFragment(_)
        | Out::YXmlText(_)
        | Out::YDoc(_)
        | Out::UndefinedRef(_) => None,
    }
}

/// Counter-flavour translator: converts a `MapEvent` on the counter's
/// backing YMap into a single [`ChangeKind::CounterDelta`] carrying
/// the net numeric change across every `pos:*` / `neg:*` key touched
/// in this callback fire.
///
/// # Batching shape
///
/// yrs's observer callback fires once *per committed transaction*:
/// every `Doc::transact_mut` scope produces a single fire when it is
/// dropped, and every `apply_delta` produces a single fire for the
/// incoming update. The counter adapter opens a fresh
/// `transact_mut` per `increment` / `decrement`, so a sequence of
/// `c.increment(3); c.increment(5);` produces **two** separate
/// events — `CounterDelta(3)` followed by `CounterDelta(5)` — not a
/// single `CounterDelta(8)`. Where a batching-shaped emission does
/// happen is on a peer that receives multiple remote pos/neg
/// updates in a single `apply_delta`; those are summed to one
/// `CounterDelta` because they arrive in one yrs transaction.
///
/// Per-callback (not per-key) is the correct granularity: the
/// counter's public surface is a single scalar `value()`, so an
/// observer-fire should surface as a single scalar delta. Consumers
/// wanting per-peer attribution can drop back to `open_map` on the
/// same path and consume the raw `MapSet(pos:<peer>)` events, but
/// the counter sub-cap contract is one scalar `CounterDelta` per
/// observer fire.
///
/// # Delta math
///
/// * `EntryChange::Inserted(Any::BigInt(v))` on `pos:*` → `+v`;
///   on `neg:*` → `-v`.
/// * `EntryChange::Updated(Any::BigInt(old), Any::BigInt(new))` on
///   `pos:*` → `+(new - old)`; on `neg:*` → `-(new - old)`.
/// * `EntryChange::Removed(_)` — skipped. The counter adapter never
///   removes keys; a remote peer that has removed them (say via
///   direct `open_map` on the same path) is stepping outside the
///   counter contract and gets no summed event.
/// * Non-`BigInt` values are skipped defensively — the counter
///   adapter only ever writes `Any::BigInt`, and matches the
///   `out_as_i64` policy in `containers.rs`.
///
/// Every arithmetic step uses `saturating_add` / `saturating_sub` /
/// `saturating_neg` so an adversarial pos/neg accumulator overflow
/// clamps at `i64::MAX` / `i64::MIN` rather than wrapping — matches
/// the `value()` policy in the counter adapter.
///
/// If the net delta is zero (e.g. two peers concurrently canceled
/// out, or a defensive skip absorbed every contribution) no event
/// is pushed — a zero-delta event carries no information for the
/// consumer.
fn push_counter_event(
    pending: &PendingBuffer,
    path: &[String],
    event: &MapEvent,
    txn: &TransactionMut,
) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    let mut delta: i64 = 0;
    for (key, change) in event.keys(txn) {
        // Sign gate: only pos:*/neg:* keys contribute. Defensive skip
        // for anything else the counter adapter would never write.
        let is_pos = key.starts_with("pos:") && key.len() > "pos:".len();
        let is_neg = key.starts_with("neg:") && key.len() > "neg:".len();
        if !is_pos && !is_neg {
            continue;
        }
        let magnitude: i64 = match change {
            EntryChange::Inserted(new) => big_int(new).unwrap_or(0),
            EntryChange::Updated(old, new) => {
                let old_i = big_int(old).unwrap_or(0);
                let new_i = big_int(new).unwrap_or(0);
                new_i.saturating_sub(old_i)
            }
            // Counter adapter never removes; treat as no-op.
            EntryChange::Removed(_) => continue,
        };
        let signed = if is_pos {
            magnitude
        } else {
            magnitude.saturating_neg()
        };
        delta = delta.saturating_add(signed);
    }
    if delta != 0 {
        sink.push(ChangeEvent {
            path: path.to_vec(),
            kind: ChangeKind::CounterDelta(delta),
        });
    }
}

/// Extract `i64` from an `Out` if it wraps `Any::BigInt`. The
/// counter adapter only ever writes `BigInt`; anything else here is
/// out-of-contract and folded to `None` for the caller to skip.
fn big_int(out: &Out) -> Option<i64> {
    match out {
        Out::Any(Any::BigInt(i)) => Some(*i),
        _ => None,
    }
}

fn push_array_event(
    pending: &PendingBuffer,
    path: &[String],
    event: &ArrayEvent,
    txn: &TransactionMut,
) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    let event_path: Path = path.to_vec();
    let mut pos: u32 = 0;
    for change in event.delta(txn) {
        match change {
            Change::Retain(n) => {
                pos = pos.saturating_add(*n);
            }
            Change::Added(values) => {
                for value in values {
                    // Container-plant discrimination: an added value
                    // that is a nested container handle surfaces as
                    // `ContainerCreated` at `path + [pos]` — the new
                    // container's own path — matching the Automerge /
                    // Loro providers. A scalar added value stays on
                    // the `ArrayInsert(pos)` route. Running index
                    // advances regardless of the value shape so
                    // subsequent siblings' positions stay honest.
                    if let Some(kind) = entry_container_kind(value) {
                        let mut child_path = event_path.clone();
                        child_path.push(pos.to_string());
                        sink.push(ChangeEvent {
                            path: child_path,
                            kind: ChangeKind::ContainerCreated(kind),
                        });
                    } else {
                        sink.push(ChangeEvent {
                            path: event_path.clone(),
                            kind: ChangeKind::ArrayInsert(pos),
                        });
                    }
                    pos = pos.saturating_add(1);
                }
            }
            Change::Removed(n) => {
                for _ in 0..*n {
                    sink.push(ChangeEvent {
                        path: event_path.clone(),
                        kind: ChangeKind::ArrayDelete(pos),
                    });
                }
            }
        }
    }
}

fn push_text_event(
    pending: &PendingBuffer,
    path: &[String],
    event: &TextEvent,
    txn: &TransactionMut,
) {
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    let event_path: Path = path.to_vec();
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
                    path: event_path.clone(),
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
                    path: event_path.clone(),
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
