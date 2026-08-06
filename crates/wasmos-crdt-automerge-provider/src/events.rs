//! Automerge [`Patch`] → wasmos [`ChangeEvent`] translation.
//!
//! # Observation shape (0.1 pick)
//!
//! **`AutoCommit::diff_incremental()`**: harvested opportunistically
//! from [`crate::AutomergeDocument::take_pending_changes`] and from
//! every [`crate::AutomergeDocument::apply_delta`]. `AutoCommit`
//! carries an internal `PatchLog` that records both local mutations
//! (via `ensure_transaction_open`/`ensure_transaction_closed`) and
//! remote-imported ops (via `load_incremental`); `diff_incremental`
//! drains that log and re-arms the diff cursor to the current heads,
//! so subsequent calls yield only new patches. The shared buffer this
//! module maintains — [`PendingBuffer`] — accumulates translated
//! `ChangeEvent`s from each harvest until the caller drains via
//! `take_pending_changes`.
//!
//! Rationale for this shape (vs. the alternatives explored in the
//! task's Automerge API research):
//!
//! * **No callback surface.** Automerge 0.10 has no equivalent to
//!   Loro's `subscribe_root` — the observation model is
//!   pull-based (`make_patches` / `diff_incremental`), not
//!   push-based. Wiring per-container observers the way the yrs
//!   provider does would require reimplementing what
//!   `PatchLog` + `diff_incremental` already do.
//! * **Uniform local + remote.** The same internal `PatchLog`
//!   captures ops from local `Transactable` calls and from
//!   `load_incremental` (see `AutoCommit::load_incremental` in the
//!   0.10 source — it hands `self.patch_log` in as the accumulator).
//!   One harvest path covers both change origins.
//! * **No subscription-handle lifetime bookkeeping.** Loro/yrs each
//!   store a `Subscription` on the document struct so the observer
//!   stays live; here there is no observer to keep alive — the
//!   `PatchLog` lives on the `AutoCommit` itself.
//!
//! # Translation table
//!
//! | Automerge [`PatchAction`]      | Emitted [`ChangeKind`]                              |
//! |--------------------------------|-----------------------------------------------------|
//! | `PutMap` w/ scalar `Counter`   | [`ChangeKind::ContainerCreated`]`(Counter)` at `path + [key]` |
//! | `PutMap` w/ scalar (other)     | [`ChangeKind::MapSet`]`(key)` at `path`             |
//! | `PutMap` w/ object             | [`ChangeKind::ContainerCreated`]`(kind)` at `path + [key]` |
//! | `DeleteMap { key }`            | [`ChangeKind::MapDelete`]`(key)` at `path`          |
//! | `PutSeq` w/ scalar             | [`ChangeKind::ArrayDelete`]`(index)` + [`ChangeKind::ArrayInsert`]`(index)` (LWW replace) |
//! | `PutSeq` w/ object             | [`ChangeKind::ContainerCreated`]`(kind)` at `path + [index]` |
//! | `Insert { index, values }`     | one [`ChangeKind::ArrayInsert`] per element, running index |
//! | `SpliceText { index, value }`  | [`ChangeKind::TextSplice`]`{ at, deleted: 0, inserted_len }` |
//! | `DeleteSeq { index, length }`  | if parent is Text → one [`ChangeKind::TextSplice`]`{ deleted: length, inserted_len: 0 }`; if List → `length` [`ChangeKind::ArrayDelete`]`(index)` events at the same running index |
//! | `Increment { prop, value }`    | [`ChangeKind::CounterDelta`]`(value)` at `path + [prop]` |
//! | `Conflict` / `Mark`            | Skipped in 0.1 — no wasmos [`ChangeKind`] variant fits |
//!
//! # Path shape
//!
//! Each `Patch` carries `path: Vec<(ObjId, Prop)>` from the document
//! root to the object being modified. The wasmos [`Path`] is derived
//! by walking that vector and stringifying each `Prop`
//! (`Prop::Map(k) → k`, `Prop::Seq(n) → n.to_string()`). Automerge's
//! root map has no name, so a patch acting *directly* on the root
//! (empty `path` with a `PutMap` / `DeleteMap`) surfaces at an empty
//! wasmos `Path` after translation — those events are **dropped** so
//! consumers only see events addressable through the wasmos
//! `open_map` / `open_array` / … surface. The Loro provider's
//! callback follows the same posture for its "detached / not-yet-
//! reachable" case (see [`crate::events`] in `wasmos-crdt-loro-provider`).
//!
//! For [`PatchAction::Increment`] the counter lives at `(obj, prop)`
//! — the container path (walked from `patch.path`) points to the
//! parent object, so the emitted event's path appends the `prop` so
//! the wasmos view of the counter's own path is preserved.
//!
//! Similarly, [`PatchAction::PutMap`] / [`PatchAction::PutSeq`] with
//! an `Object` value describe a container being planted at a slot on
//! the parent object; the emitted [`ChangeKind::ContainerCreated`]
//! event's path names the new container (parent path + slot), not
//! the parent.
//!
//! # Text splice units
//!
//! Automerge's default `TextEncoding` is `UnicodeCodePoint`; splice
//! `inserted_len` here is a unicode-scalar count (`str::chars`),
//! matching what [`crate::containers::AutomergeTextAdapter::len`]
//! reports. Consumers reading a provider-branded event stream stay
//! honest about the unit because the WIT `text-splice-detail`
//! deliberately doesn't specify one — see design §12.1.

use std::sync::{Arc, Mutex};

use automerge::patches::{Patch, PatchAction};
use automerge::{AutoCommit, ObjType, ReadDoc, ScalarValue, Value as AmValue};
use wasmos_crdt_provider::{ChangeEvent, ChangeKind};
use wasmos_crdt_types::{ContainerKind, Path};

/// Buffer of pending events. Shared between the harvest calls and
/// [`crate::AutomergeDocument::take_pending_changes`].
pub(crate) type PendingBuffer = Arc<Mutex<Vec<ChangeEvent>>>;

/// Fresh empty pending buffer.
pub(crate) fn new_pending() -> PendingBuffer {
    Arc::new(Mutex::new(Vec::new()))
}

/// Drain `AutoCommit`'s internal `PatchLog` via `diff_incremental`,
/// translate every patch into one or more [`ChangeEvent`]s, and push
/// them into `pending`.
///
/// Called with the document mutex already held (`doc`) so the harvest
/// and any adjacent `AutoCommit` mutation stay serialised.
///
/// A poisoned pending mutex here is treated as "drop this batch" —
/// same posture as the Loro provider's callback. Consumers rely on
/// eventual convergence, not on any single harvest fire.
pub(crate) fn harvest(doc: &mut AutoCommit, pending: &PendingBuffer) {
    let patches = doc.diff_incremental();
    if patches.is_empty() {
        return;
    }
    let Ok(mut sink) = pending.lock() else {
        return;
    };
    for patch in &patches {
        translate_patch(doc, patch, &mut sink);
    }
}

/// Translate one [`Patch`] into zero-or-more [`ChangeEvent`]s and
/// push them into `sink`.
fn translate_patch(doc: &AutoCommit, patch: &Patch, sink: &mut Vec<ChangeEvent>) {
    let base_path = walk_base_path(patch);
    match &patch.action {
        PatchAction::PutMap { key, value, .. } => {
            translate_put_map(sink, base_path, key, value);
        }
        PatchAction::DeleteMap { key } => {
            if !base_path.is_empty() {
                sink.push(ChangeEvent {
                    path: base_path,
                    kind: ChangeKind::MapDelete(key.clone()),
                });
            }
        }
        PatchAction::PutSeq { index, value, .. } => {
            translate_put_seq(sink, base_path, *index, value);
        }
        PatchAction::Insert { index, values } => {
            translate_insert(sink, &base_path, *index, values.len());
        }
        PatchAction::SpliceText { index, value, .. } => {
            if base_path.is_empty() {
                return;
            }
            let inserted_len = u32_try(value.make_string().chars().count());
            sink.push(ChangeEvent {
                path: base_path,
                kind: ChangeKind::TextSplice {
                    at: u32_try(*index),
                    deleted: 0,
                    inserted_len,
                },
            });
        }
        PatchAction::DeleteSeq { index, length } => {
            translate_delete_seq(sink, doc, patch, base_path, *index, *length);
        }
        PatchAction::Increment { prop, value } => {
            let mut event_path = base_path;
            event_path.push(prop.to_string());
            if !event_path.is_empty() {
                sink.push(ChangeEvent {
                    path: event_path,
                    kind: ChangeKind::CounterDelta(*value),
                });
            }
        }
        PatchAction::Conflict { .. } | PatchAction::Mark { .. } => {
            // No wasmos ChangeKind variant fits these in 0.1.
            // Conflict re-notifies for a slot already covered by a
            // PutMap/PutSeq event; Mark is text-marks metadata the
            // WIT doesn't model. Both drop silently.
        }
    }
}

/// `PutMap` split-out: emits [`ChangeKind::ContainerCreated`] for
/// object-or-counter values (at `path + [key]`), otherwise
/// [`ChangeKind::MapSet`] at `path`. Empty-path events are dropped.
fn translate_put_map(
    sink: &mut Vec<ChangeEvent>,
    base_path: Path,
    key: &str,
    value: &(AmValue<'_>, automerge::ObjId),
) {
    if let Some(container_kind) = value_container_kind(&value.0) {
        let mut event_path = base_path;
        event_path.push(key.to_string());
        if !event_path.is_empty() {
            sink.push(ChangeEvent {
                path: event_path,
                kind: ChangeKind::ContainerCreated(container_kind),
            });
        }
    } else if !base_path.is_empty() {
        sink.push(ChangeEvent {
            path: base_path,
            kind: ChangeKind::MapSet(key.to_string()),
        });
    }
}

/// `PutSeq` split-out. Container values become [`ChangeKind::ContainerCreated`];
/// scalar puts become an [`ChangeKind::ArrayDelete`] + [`ChangeKind::ArrayInsert`]
/// pair at the same index (LWW replace, no dedicated wasmos variant
/// for "sequence element replaced in place").
fn translate_put_seq(
    sink: &mut Vec<ChangeEvent>,
    base_path: Path,
    index: usize,
    value: &(AmValue<'_>, automerge::ObjId),
) {
    if let Some(container_kind) = value_container_kind(&value.0) {
        let mut event_path = base_path;
        event_path.push(index.to_string());
        if !event_path.is_empty() {
            sink.push(ChangeEvent {
                path: event_path,
                kind: ChangeKind::ContainerCreated(container_kind),
            });
        }
    } else if !base_path.is_empty() {
        let idx = u32_try(index);
        sink.push(ChangeEvent {
            path: base_path.clone(),
            kind: ChangeKind::ArrayDelete(idx),
        });
        sink.push(ChangeEvent {
            path: base_path,
            kind: ChangeKind::ArrayInsert(idx),
        });
    }
}

/// `Insert` split-out: one [`ChangeKind::ArrayInsert`] per element,
/// running index.
fn translate_insert(sink: &mut Vec<ChangeEvent>, base_path: &Path, index: usize, count: usize) {
    if base_path.is_empty() {
        return;
    }
    let mut idx = u32_try(index);
    for _ in 0..count {
        sink.push(ChangeEvent {
            path: base_path.clone(),
            kind: ChangeKind::ArrayInsert(idx),
        });
        idx = idx.saturating_add(1);
    }
}

/// `DeleteSeq` split-out. Discriminates on the parent object's kind:
/// Text → one [`ChangeKind::TextSplice`] with `inserted_len = 0`;
/// List → `length` [`ChangeKind::ArrayDelete`] events at the same
/// running index (each pop shifts subsequent elements down so the
/// "next" delete still lives at `idx`).
fn translate_delete_seq(
    sink: &mut Vec<ChangeEvent>,
    doc: &AutoCommit,
    patch: &Patch,
    base_path: Path,
    index: usize,
    length: usize,
) {
    if base_path.is_empty() {
        return;
    }
    let idx = u32_try(index);
    let is_text = matches!(doc.object_type(&patch.obj), Ok(ObjType::Text));
    if is_text {
        sink.push(ChangeEvent {
            path: base_path,
            kind: ChangeKind::TextSplice {
                at: idx,
                deleted: u32_try(length),
                inserted_len: 0,
            },
        });
    } else {
        for _ in 0..length {
            sink.push(ChangeEvent {
                path: base_path.clone(),
                kind: ChangeKind::ArrayDelete(idx),
            });
        }
    }
}

/// Walk `patch.path` into a wasmos [`Path`] (`Vec<String>`).
/// `Prop::Map(k)` maps to `k`; `Prop::Seq(n)` maps to `n.to_string()`.
fn walk_base_path(patch: &Patch) -> Path {
    patch
        .path
        .iter()
        .map(|(_, prop)| prop.to_string())
        .collect()
}

/// Return `Some(kind)` if `value` describes a container being
/// planted at a map/list slot — either a genuine `Value::Object`, or
/// a `ScalarValue::Counter` (which the wasmos surface models as its
/// own [`ContainerKind::Counter`], see design §7 counter modelling).
///
/// Returns `None` for every other scalar shape — those surface as
/// [`ChangeKind::MapSet`] / the sequence-replace pair.
fn value_container_kind(value: &AmValue<'_>) -> Option<ContainerKind> {
    match value {
        AmValue::Object(obj_type) => Some(obj_type_to_kind(*obj_type)),
        AmValue::Scalar(cow) => match cow.as_ref() {
            ScalarValue::Counter(_) => Some(ContainerKind::Counter),
            _ => None,
        },
    }
}

// `ObjType::Map` and `ObjType::Table` both map to
// [`ContainerKind::Map`] because Automerge's Table is documented as
// "identical to Map, retained for backwards compatibility" —
// mirroring [`crate::value::obj_type_to_kind`] for the
// container-event surface.
#[allow(clippy::match_same_arms)]
fn obj_type_to_kind(t: ObjType) -> ContainerKind {
    match t {
        ObjType::Map => ContainerKind::Map,
        ObjType::Table => ContainerKind::Map,
        ObjType::List => ContainerKind::Array,
        ObjType::Text => ContainerKind::Text,
    }
}

/// `usize` → `u32` saturating at `u32::MAX`. Only used for indices
/// and lengths we surface as `u32` per the WIT.
fn u32_try(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}
