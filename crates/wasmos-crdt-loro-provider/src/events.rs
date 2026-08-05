//! Loro `DiffEvent` → wasmos [`ChangeEvent`] translation.
//!
//! Wired from `subscribe_root` on the [`LoroDoc`] at open time. Each
//! event fires with a batch of per-container diffs; we walk the batch,
//! translate each container's diff into one or more [`ChangeEvent`]s,
//! and push them into a shared pending buffer that the polling
//! `take_pending_changes` drains.
//!
//! # Path shape (v0.1)
//!
//! Every emitted event carries a single-element `path = [name]` where
//! `name` is the target's root-container name. Non-root targets (i.e.
//! events on nested containers) are skipped in 0.1 — the same policy
//! the container adapters enforce on `open_*`. Nested-container paths
//! land with the nested-open surface in a follow-up.
//!
//! # Translation table
//!
//! | Loro `Diff`     | Emitted [`ChangeKind`]                                  |
//! |-----------------|---------------------------------------------------------|
//! | `Map`           | [`ChangeKind::MapSet`] per `Some` update, [`ChangeKind::MapDelete`] per `None` |
//! | `List`          | [`ChangeKind::ArrayInsert`] per inserted value (position-tracked), [`ChangeKind::ArrayDelete`] per removed element |
//! | `Text`          | [`ChangeKind::TextSplice`] per non-retain op (insert + delete coalesced when adjacent) |
//! | `Counter`       | [`ChangeKind::CounterDelta`] with the `f64` change cast to `i64` (precision cap noted below) |
//! | `Tree`          | Skipped in 0.1 — no tree-shaped [`ChangeKind`] exists yet and the tree diff surface is richer than the flat variants |
//! | `Unknown`       | Skipped                                                 |
//!
//! # Precision notes
//!
//! * Loro's counter is `f64`; casting to `i64` for
//!   [`ChangeKind::CounterDelta`] is exact for magnitudes ≤ 2^53 and
//!   saturates at [`i64::MIN`] / [`i64::MAX`] outside that range —
//!   `NaN` maps to zero per `as`-cast semantics. Consumers needing
//!   exact large-integer deltas should pick a counter-native
//!   provider (Automerge in P3).
//! * Text splice `deleted` / `inserted_len` are in Unicode scalar
//!   units, matching Loro's default text API surface
//!   (`LoroText::insert` / `delete_unicode`).

use std::sync::{Arc, Mutex};

use loro::event::{Diff, DiffEvent, ListDiffItem};
use loro::{ContainerID, Subscription, TextDelta};
use wasmos_crdt_provider::{ChangeEvent, ChangeKind};
use wasmos_crdt_types::Path;

/// Buffer of pending events shared between the `subscribe_root`
/// callback and [`crate::LoroDocument::take_pending_changes`].
pub(crate) type PendingBuffer = Arc<Mutex<Vec<ChangeEvent>>>;

/// Install the root subscription and return the buffer + subscription
/// handle. The handle must live at least as long as any subsequent
/// events we want to observe; the caller stores it on the document
/// struct so it is dropped when the document is dropped.
pub(crate) fn subscribe(doc: &loro::LoroDoc) -> (PendingBuffer, Subscription) {
    let pending: PendingBuffer = Arc::new(Mutex::new(Vec::new()));
    let pending_cb = Arc::clone(&pending);
    let sub = doc.subscribe_root(Arc::new(move |event: DiffEvent<'_>| {
        // Poisoned means the take_pending_changes side panicked
        // while draining. Best-effort: drop the batch rather than
        // propagating; a follow-up call will still observe an empty
        // pending vector and things stay recoverable.
        let Ok(mut sink) = pending_cb.lock() else {
            return;
        };
        for container in event.events {
            translate_container(&mut sink, container.target, &container.diff);
        }
    }));
    (pending, sub)
}

/// Walk one container's diff and push the corresponding
/// [`ChangeEvent`]s into `sink`. Skips events whose target is not a
/// root container (v0.1 path shape).
fn translate_container(sink: &mut Vec<ChangeEvent>, target: &ContainerID, diff: &Diff<'_>) {
    let Some(path) = root_path(target) else {
        return;
    };
    match diff {
        Diff::Map(map_delta) => {
            for (key, updated) in &map_delta.updated {
                let kind = if updated.is_some() {
                    ChangeKind::MapSet(key.to_string())
                } else {
                    ChangeKind::MapDelete(key.to_string())
                };
                sink.push(ChangeEvent {
                    path: path.clone(),
                    kind,
                });
            }
        }
        Diff::List(items) => {
            translate_list(sink, &path, items);
        }
        Diff::Text(deltas) => {
            translate_text(sink, &path, deltas);
        }
        Diff::Counter(delta) => {
            sink.push(ChangeEvent {
                path,
                kind: ChangeKind::CounterDelta(counter_delta_as_i64(*delta)),
            });
        }
        Diff::Tree(_) | Diff::Unknown => {
            // 0.1: no ChangeKind variant fits the tree diff shape and
            // Unknown carries no useful payload. Consumers observing
            // convergence on a tree should re-read via the tree
            // handle for now.
        }
    }
}

/// Translate a list-diff into per-position [`ChangeKind::ArrayInsert`] /
/// [`ChangeKind::ArrayDelete`] events. Retain advances the running
/// index; `Insert{is_move: true}` (movable-list moves) is folded into
/// plain inserts here — movable-list identity does not surface in
/// [`ChangeKind`] in 0.1.
fn translate_list(sink: &mut Vec<ChangeEvent>, path: &Path, items: &[ListDiffItem]) {
    let mut pos: u32 = 0;
    for item in items {
        match item {
            ListDiffItem::Retain { retain } => {
                pos = pos.saturating_add(u32_try(*retain));
            }
            ListDiffItem::Insert { insert, .. } => {
                for _ in 0..insert.len() {
                    sink.push(ChangeEvent {
                        path: path.clone(),
                        kind: ChangeKind::ArrayInsert(pos),
                    });
                    pos = pos.saturating_add(1);
                }
            }
            ListDiffItem::Delete { delete } => {
                // Deletes remove from the same running index — every
                // Delete pops the element at `pos`.
                for _ in 0..*delete {
                    sink.push(ChangeEvent {
                        path: path.clone(),
                        kind: ChangeKind::ArrayDelete(pos),
                    });
                }
            }
        }
    }
}

/// Translate a text-diff into [`ChangeKind::TextSplice`] events.
/// Retain advances the running position; adjacent Insert + Delete
/// pairs coalesce into a single splice describing the replacement.
fn translate_text(sink: &mut Vec<ChangeEvent>, path: &Path, deltas: &[TextDelta]) {
    let mut pos: u32 = 0;
    let mut i = 0;
    while i < deltas.len() {
        match &deltas[i] {
            TextDelta::Retain { retain, .. } => {
                pos = pos.saturating_add(u32_try(*retain));
                i += 1;
            }
            TextDelta::Insert { insert, .. } => {
                let inserted_len = u32_try(insert.chars().count());
                // Coalesce with an immediately-following Delete so a
                // single replacement surfaces as one splice.
                let mut deleted = 0u32;
                if let Some(TextDelta::Delete { delete }) = deltas.get(i + 1) {
                    deleted = u32_try(*delete);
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
            TextDelta::Delete { delete } => {
                let deleted = u32_try(*delete);
                sink.push(ChangeEvent {
                    path: path.clone(),
                    kind: ChangeKind::TextSplice {
                        at: pos,
                        deleted,
                        inserted_len: 0,
                    },
                });
                i += 1;
                // Position stays where it is — the following text is
                // now sitting at `pos`.
            }
        }
    }
}

/// Extract a v0.1 single-element path from a container id. Returns
/// `None` for non-root containers so events on nested containers are
/// silently skipped (matches the `open_*` v0.1 policy).
fn root_path(id: &ContainerID) -> Option<Path> {
    match id {
        ContainerID::Root { name, .. } => Some(vec![name.to_string()]),
        ContainerID::Normal { .. } => None,
    }
}

/// See translation-table note on counter precision.
#[allow(clippy::cast_possible_truncation)]
fn counter_delta_as_i64(delta: f64) -> i64 {
    delta as i64
}

/// `usize` → `u32` saturating at `u32::MAX`. Only used for indices
/// and lengths we surface as `u32` per the WIT.
fn u32_try(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}
