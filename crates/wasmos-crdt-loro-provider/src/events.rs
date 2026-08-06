//! Loro `DiffEvent` → wasmos [`ChangeEvent`] translation.
//!
//! Wired from `subscribe_root` on the [`LoroDoc`] at open time. Each
//! event fires with a batch of per-container diffs; we walk the batch,
//! translate each container's diff into one or more [`ChangeEvent`]s,
//! and push them into a shared pending buffer that the polling
//! `take_pending_changes` drains.
//!
//! # Path shape
//!
//! Every emitted event carries a `path: Vec<String>` walked from the
//! document root to the container the diff fired on. For root
//! containers this is a single-element `[name]`; for nested containers
//! the path is the full chain of parent-map keys (or list indices /
//! tree-node ids at intermediate hops that Loro admits — the wasmos
//! `Path` is stringly-typed, so [`Index::Seq`] and [`Index::Node`]
//! serialise through `Display`).
//!
//! The path is read straight off [`ContainerDiff::path`] — Loro
//! populates it at event-dispatch time from the same arena walk
//! [`LoroDoc::get_path_to_container`] would use, so we avoid the extra
//! lock hop the standalone API would take. A container whose path is
//! empty (a rare "detached / not yet reachable" case Loro documents on
//! its own path helper) is skipped rather than surfaced with a bogus
//! zero-length path.
//!
//! # Translation table
//!
//! | Loro `Diff`     | Emitted [`ChangeKind`]                                  |
//! |-----------------|---------------------------------------------------------|
//! | `Map`           | [`ChangeKind::MapSet`] per `Some` update, [`ChangeKind::MapDelete`] per `None` |
//! | `List`          | [`ChangeKind::ArrayInsert`] per inserted value (position-tracked), [`ChangeKind::ArrayDelete`] per removed element — covers both plain lists and movable lists (moves fold into inserts; movable-list identity is not part of [`ChangeKind`] in 0.1) |
//! | `Text`          | [`ChangeKind::TextSplice`] per non-retain op (insert + delete coalesced when adjacent) |
//! | `Counter`       | [`ChangeKind::CounterDelta`] with the `f64` change cast to `i64` (precision cap noted below) |
//! | `Tree`          | Per [`TreeDiffItem`]: `Create` → [`ChangeKind::TreeCreateNode`], `Move` → [`ChangeKind::TreeMoveNode`], `Delete` → [`ChangeKind::TreeDeleteNode`]. Node ids surface as `TreeID::to_string()` (`peer@counter`) — the same shape the [`crate::containers::LoroTreeAdapter`] hands to callers, so consumers can feed a `TreeCreateNode.node` straight back into `tree.move_node(node, …)` |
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
//!
//! [`ContainerDiff::path`]: loro::event::ContainerDiff::path
//! [`LoroDoc::get_path_to_container`]: loro::LoroDoc::get_path_to_container
//! [`TreeDiffItem`]: loro::TreeDiffItem

use std::sync::{Arc, Mutex};

use loro::event::{Diff, DiffEvent, ListDiffItem};
use loro::{ContainerID, Index, Subscription, TextDelta, TreeExternalDiff, TreeParentId};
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
            translate_container(&mut sink, container.path, &container.diff);
        }
    }));
    (pending, sub)
}

/// Walk one container's diff and push the corresponding
/// [`ChangeEvent`]s into `sink`. Root and nested containers alike are
/// translated; only the empty-path corner case is skipped (see the
/// module comment).
fn translate_container(
    sink: &mut Vec<ChangeEvent>,
    path_segments: &[(ContainerID, Index)],
    diff: &Diff<'_>,
) {
    let Some(path) = walk_path(path_segments) else {
        // Loro handed us a diff with no path — treat as unaddressable
        // and drop. Matches the None arm of `get_path_to_container`
        // (deleted / detached intermediate). Rare in practice; a debug
        // build under `RUST_LOG=loro=trace` will surface Loro's own
        // trace line at the arena-walk site.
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
        Diff::Tree(tree_diff) => {
            translate_tree(sink, &path, &tree_diff.diff);
        }
        Diff::Unknown => {
            // Unknown carries no useful payload — Loro's own docs
            // describe it as "reserved for future container kinds".
            // Consumers observing a convergence pass should re-read
            // via the typed handle if they hit one in the wild.
        }
    }
}

/// Translate a [`TreeDiff`] into one [`ChangeEvent`] per contained
/// [`TreeDiffItem`]. Emission order matches the order of the items in
/// the diff, which is the causal order Loro dispatched them in for
/// this transaction (Loro appends items to `TreeDiff::diff` in the
/// order the underlying operations were applied — see
/// `TreeDiff::compose` in `loro-internal`). A single commit that
/// creates a node under a fresh parent will therefore surface the
/// parent's [`ChangeKind::TreeCreateNode`] before the child's, which
/// matters when a downstream consumer walks the emitted stream to
/// rebuild a mirror tree.
///
/// [`TreeDiff`]: loro::TreeDiff
/// [`TreeDiffItem`]: loro::TreeDiffItem
fn translate_tree(sink: &mut Vec<ChangeEvent>, path: &Path, items: &[loro::TreeDiffItem]) {
    for item in items {
        let node = item.target.to_string();
        let kind = match &item.action {
            TreeExternalDiff::Create { parent, .. } => ChangeKind::TreeCreateNode {
                node,
                parent: parent_id_to_option(parent),
            },
            TreeExternalDiff::Move { parent, .. } => ChangeKind::TreeMoveNode {
                node,
                new_parent: parent_id_to_option(parent),
            },
            TreeExternalDiff::Delete { .. } => ChangeKind::TreeDeleteNode { node },
        };
        sink.push(ChangeEvent {
            path: path.clone(),
            kind,
        });
    }
}

/// Project Loro's [`TreeParentId`] onto the wasmos option-of-string
/// shape. [`TreeParentId::Root`] is the natural `None` — the caller
/// passed `None` to `create_node` / `move_node` to reach this branch.
/// [`TreeParentId::Deleted`] and [`TreeParentId::Unexist`] collapse
/// into `None` as well: at the wasmos `ChangeKind` surface neither
/// state is addressable (the parent id would not round-trip through
/// `tree.move_node` in either case), and both signal "no observable
/// parent right now" from a consumer's perspective. This matches the
/// projection [`crate::containers::LoroTreeAdapter::parent`] already
/// applies when it reports a node's current parent through the
/// [`wasmos_crdt_provider::CrdtTree`] surface.
fn parent_id_to_option(parent: &TreeParentId) -> Option<String> {
    match parent {
        TreeParentId::Node(id) => Some(id.to_string()),
        TreeParentId::Root | TreeParentId::Deleted | TreeParentId::Unexist => None,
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

/// Convert Loro's arena-walked path (`Vec<(ContainerID, Index)>`) into
/// a wasmos `Path` (`Vec<String>`). Returns `None` for an empty slice
/// — Loro's `get_path_to_container` uses the same convention when the
/// target has been detached. Loro's `Index` variants stringify as:
///
/// * [`Index::Key`] — the map key verbatim.
/// * [`Index::Seq`] — the numeric position as decimal.
/// * [`Index::Node`] — the tree-node id via its `Display` impl
///   (`peer@counter`).
///
/// A container reached through a list or tree hop still surfaces
/// through the string path even though wasmos's own walker only
/// admits map-keyed intermediates: the change stream reflects Loro's
/// underlying structure honestly rather than filtering silently.
fn walk_path(segments: &[(ContainerID, Index)]) -> Option<Path> {
    if segments.is_empty() {
        return None;
    }
    Some(
        segments
            .iter()
            .map(|(_, idx)| index_to_string(idx))
            .collect(),
    )
}

fn index_to_string(idx: &Index) -> String {
    match idx {
        Index::Key(k) => k.to_string(),
        Index::Seq(n) => n.to_string(),
        Index::Node(node) => node.to_string(),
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
