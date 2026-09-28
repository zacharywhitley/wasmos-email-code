//! WasmOS Execution Model — [`CancellationTree`].
//!
//! Slice 4 (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.
//!
//! An instance owns an execution tree. Cancellation
//! propagates downward — cancelling an invocation cancels
//! every child task, HTTP operation, SQLite query, or
//! chained work-item under it:
//!
//! ```text
//! Instance
//!  └─ invocation (task_id=1)
//!       ├─ HTTP operation (task_id=2)
//!       ├─ SQLite query    (task_id=3)
//!       └─ child task      (task_id=4)
//! ```
//!
//! Slice 4 lands the tree bookkeeping + the propagation
//! semantics. The `cancelled()` accessor on
//! [`crate::host_imports::HostCallContext`] (landed in the
//! engine-independence arc) is the OBSERVATION side; this
//! module is the DECISION side — where cancellation signals
//! originate and how they flow.
//!
//! ## What this slice does NOT ship
//!
//! * Adapter integration. Adapters observe a
//!   [`CancellationTree`] read-only via a snapshot the
//!   consumer takes and threads through their `HostCall`
//!   handler; the adapter itself doesn't consult the tree.
//!   Slice 6's live-instance work threads the tree into
//!   the adapter's cancellation source of truth (typically
//!   wasmtime's `Store` epoch or wamr-cm's `has_exception`
//!   check), so `HostCallContext::cancelled()` reports the
//!   tree state directly. Until then, consumers who want
//!   the propagation semantics call
//!   [`CancellationTree::is_cancelled`] themselves.
//! * Deadline propagation. Slice 4 does the discrete
//!   cancel-signal case. Deadline inheritance (child's
//!   deadline = min(child's own, parent's)) is a follow-on
//!   because it needs a separate model — a tree of
//!   Instants rather than a tree of bools.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

extern crate alloc;

/// Task identifier. Matches the `u64` shape that
/// [`crate::host_imports::HostCallContext::task_id`] already
/// exposes.
pub type TaskId = u64;

/// Reason a task was cancelled — either directly cancelled by
/// the consumer, or transitively cancelled because a parent
/// task was cancelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancellationCause {
    /// Consumer called [`CancellationTree::cancel`] on this
    /// task directly.
    Direct,

    /// A parent task at [`CancellationCause::Propagated::from`]
    /// was cancelled, which propagated down the tree to this
    /// task.
    Propagated {
        /// The nearest cancelled ancestor whose cancellation
        /// propagated to this task. Not necessarily the
        /// original source of the cancel (may itself be
        /// `Propagated`) — the chain is walkable via
        /// [`CancellationTree::cause_of`] on `from`.
        from: TaskId,
    },
}

/// One recorded parent→child edge in the task tree. Mirrors
/// [`crate::resource_hierarchy::HierarchyEdge`] but for tasks
/// instead of resources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEdge {
    /// The parent task. `None` means this task is a root
    /// under the instance (a top-level invocation).
    pub parent: Option<TaskId>,

    /// The child task.
    pub child: TaskId,

    /// Optional diagnostic label (e.g. `"http:GET /x"`).
    pub label: Option<alloc::string::String>,
}

/// Cancellation propagation tree for tasks within one
/// instance. Consumers spawn work under a parent, ask the
/// tree "is this cancelled?" at cooperative check-in points,
/// and cancel a subtree with a single call — every descendant
/// picks up a `Propagated` cause.
///
/// The type has no `unsafe`, no lifetimes, no drop callbacks.
/// It's a plain graph + a `BTreeMap<TaskId, CancellationCause>`
/// tracking who's cancelled and why.
///
/// ```
/// use wasmos_runtime_api::cancellation::{CancellationTree, CancellationCause};
///
/// let mut tree = CancellationTree::new();
/// let invocation = tree.spawn_root(1, Some("invocation"));   // 1
/// let http = tree.spawn_child(1, 2, Some("http")).unwrap();  // 2
/// let sql  = tree.spawn_child(1, 3, Some("sqlite")).unwrap();// 3
///
/// // Cancel the invocation — both children pick up
/// // Propagated { from: 1 }.
/// tree.cancel(1);
/// assert!(tree.is_cancelled(2));
/// assert!(tree.is_cancelled(3));
/// assert_eq!(tree.cause_of(2), Some(&CancellationCause::Propagated { from: 1 }));
/// # let _ = (invocation, http, sql);
/// ```
#[derive(Debug, Default)]
pub struct CancellationTree {
    edges: Vec<TaskEdge>,
    parent_of: BTreeMap<TaskId, Option<TaskId>>,
    children_of: BTreeMap<TaskId, Vec<TaskId>>,
    roots: Vec<TaskId>,
    cancelled: BTreeMap<TaskId, CancellationCause>,
}

/// Error from a [`CancellationTree`] mutation.
#[derive(Debug, PartialEq, Eq)]
pub enum CancellationError {
    /// A `spawn_child` call named a `parent` not in the tree.
    ParentNotPresent {
        /// The missing parent id.
        parent: TaskId,
    },
    /// A `spawn_*` call reused a `child` id already in the
    /// tree.
    DuplicateChild {
        /// The reused id.
        child: TaskId,
    },
}

impl core::fmt::Display for CancellationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CancellationError::ParentNotPresent { parent } => write!(
                f,
                "cancellation-tree: parent task {parent} not present"
            ),
            CancellationError::DuplicateChild { child } => write!(
                f,
                "cancellation-tree: task id {child} already in the tree"
            ),
        }
    }
}

impl core::error::Error for CancellationError {}

impl CancellationTree {
    /// A tree with no tasks.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every recorded edge in insertion order.
    pub fn edges(&self) -> &[TaskEdge] {
        &self.edges
    }

    /// True if no tasks are registered.
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// The instance-level root task ids in insertion order.
    pub fn roots(&self) -> &[TaskId] {
        &self.roots
    }

    /// Register a top-level task under the instance. Returns
    /// the id for chaining.
    pub fn spawn_root(&mut self, id: TaskId, label: Option<&str>) -> TaskId {
        self.record(None, id, label).expect(
            "spawn_root cannot fail on parent — a duplicate id is a bug \
             the caller wants to see",
        );
        id
    }

    /// Register a task as a child of `parent`. Errs on unknown
    /// parent or duplicate id.
    pub fn spawn_child(
        &mut self,
        parent: TaskId,
        id: TaskId,
        label: Option<&str>,
    ) -> Result<TaskId, CancellationError> {
        if !self.contains(parent) {
            return Err(CancellationError::ParentNotPresent { parent });
        }
        self.record(Some(parent), id, label)?;
        Ok(id)
    }

    /// True if `id` is registered anywhere in the tree.
    pub fn contains(&self, id: TaskId) -> bool {
        self.parent_of.contains_key(&id)
    }

    /// True if `id` has been directly cancelled or propagated
    /// to. Cheap `BTreeMap` lookup. Consumers call this at
    /// cooperative check-in points.
    pub fn is_cancelled(&self, id: TaskId) -> bool {
        self.cancelled.contains_key(&id)
    }

    /// The reason `id` is cancelled, or `None` if it isn't.
    pub fn cause_of(&self, id: TaskId) -> Option<&CancellationCause> {
        self.cancelled.get(&id)
    }

    /// Cancel `id` and propagate the signal to every
    /// descendant. A task that's already cancelled keeps its
    /// existing cause (`Direct` stays `Direct`, an existing
    /// `Propagated` doesn't flip to a different source).
    ///
    /// Returns every task that transitioned from
    /// not-cancelled to cancelled in this call, in
    /// **pre-order** (root of the subtree first, then
    /// children). Pre-order matters here: a consumer that
    /// observes the returned list should notify the root
    /// first so listeners see the cancel start at the top.
    ///
    /// A no-op cancel (id not present) returns an empty vec.
    pub fn cancel(&mut self, id: TaskId) -> Vec<TaskId> {
        if !self.contains(id) {
            return Vec::new();
        }
        let mut newly = Vec::new();
        self.cancel_recursive(id, None, &mut newly);
        newly
    }

    fn cancel_recursive(
        &mut self,
        id: TaskId,
        propagate_from: Option<TaskId>,
        newly: &mut Vec<TaskId>,
    ) {
        let already = self.cancelled.contains_key(&id);
        if !already {
            let cause = match propagate_from {
                Some(from) => CancellationCause::Propagated { from },
                None => CancellationCause::Direct,
            };
            self.cancelled.insert(id, cause);
            newly.push(id);
        }
        // Propagate to children regardless of whether this
        // node newly-transitioned or was already cancelled —
        // handles the case where a new child was spawned
        // after an ancestor was cancelled (see
        // `spawn_child_under_cancelled_parent` test).
        let children = self.children_of.get(&id).cloned().unwrap_or_default();
        for c in children {
            self.cancel_recursive(c, Some(id), newly);
        }
    }

    /// Every task in the subtree rooted at `id`, in pre-order
    /// (parent first, then children in insertion order).
    /// Includes `id` itself.
    pub fn subtree(&self, id: TaskId) -> Vec<TaskId> {
        if !self.contains(id) {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.visit_pre_order(id, &mut out);
        out
    }

    /// The parent of `id`, or `None` if `id` is a root or not
    /// present.
    pub fn parent_of(&self, id: TaskId) -> Option<TaskId> {
        self.parent_of.get(&id).copied().flatten()
    }

    /// A snapshot of the currently-cancelled task ids.
    pub fn cancelled_ids(&self) -> BTreeSet<TaskId> {
        self.cancelled.keys().copied().collect()
    }

    /// Remove `id` and its subtree from the tree. Mirrors
    /// [`crate::resource_hierarchy::ResourceHierarchy::release_subtree`]
    /// — post-order, returns everything removed. Consumers
    /// call this when a task actually finishes (successfully
    /// or after cancellation propagated).
    pub fn release_subtree(&mut self, root: TaskId) -> Vec<TaskId> {
        if !self.contains(root) {
            return Vec::new();
        }
        let mut order = Vec::new();
        self.visit_post_order(root, &mut order);
        for id in &order {
            self.remove_id(*id);
        }
        order
    }

    // ---- helpers ----

    fn record(
        &mut self,
        parent: Option<TaskId>,
        child: TaskId,
        label: Option<&str>,
    ) -> Result<(), CancellationError> {
        if self.parent_of.contains_key(&child) {
            return Err(CancellationError::DuplicateChild { child });
        }
        self.parent_of.insert(child, parent);
        match parent {
            Some(p) => self.children_of.entry(p).or_default().push(child),
            None => self.roots.push(child),
        }
        self.edges.push(TaskEdge {
            parent,
            child,
            label: label.map(alloc::string::ToString::to_string),
        });
        // If the parent is already cancelled, the newly-spawned
        // child inherits the propagated state immediately.
        if let Some(p) = parent
            && self.cancelled.contains_key(&p)
        {
            self.cancelled
                .insert(child, CancellationCause::Propagated { from: p });
        }
        Ok(())
    }

    fn visit_pre_order(&self, id: TaskId, out: &mut Vec<TaskId>) {
        out.push(id);
        if let Some(kids) = self.children_of.get(&id) {
            let kids = kids.clone();
            for k in kids {
                self.visit_pre_order(k, out);
            }
        }
    }

    fn visit_post_order(&self, id: TaskId, out: &mut Vec<TaskId>) {
        if let Some(kids) = self.children_of.get(&id) {
            let kids = kids.clone();
            for k in kids {
                self.visit_post_order(k, out);
            }
        }
        out.push(id);
    }

    fn remove_id(&mut self, id: TaskId) {
        let parent = self.parent_of.remove(&id).flatten();
        self.children_of.remove(&id);
        self.cancelled.remove(&id);
        if let Some(p) = parent {
            if let Some(siblings) = self.children_of.get_mut(&p) {
                siblings.retain(|c| *c != id);
            }
        } else {
            self.roots.retain(|r| *r != id);
        }
        self.edges.retain(|e| e.child != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_tree_is_empty() {
        let t = CancellationTree::new();
        assert!(t.is_empty());
        assert!(t.roots().is_empty());
        assert!(!t.is_cancelled(1));
    }

    #[test]
    fn direct_cancel_marks_task_directly() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, Some("invocation"));
        let newly = t.cancel(1);
        assert_eq!(newly, vec![1]);
        assert_eq!(t.cause_of(1), Some(&CancellationCause::Direct));
    }

    #[test]
    fn cancel_propagates_to_children() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, Some("invocation"));
        t.spawn_child(1, 2, Some("http")).unwrap();
        t.spawn_child(1, 3, Some("sql")).unwrap();
        let newly = t.cancel(1);
        // Pre-order: root first, then children.
        assert_eq!(newly, vec![1, 2, 3]);
        assert!(t.is_cancelled(1));
        assert!(t.is_cancelled(2));
        assert!(t.is_cancelled(3));
        assert_eq!(
            t.cause_of(2),
            Some(&CancellationCause::Propagated { from: 1 })
        );
    }

    #[test]
    fn cancel_propagates_through_multiple_levels() {
        // 1 → 2 → 3
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.spawn_child(1, 2, None).unwrap();
        t.spawn_child(2, 3, None).unwrap();
        t.cancel(1);
        // 3's `from` is 2 (nearest cancelled ancestor), not 1.
        assert_eq!(
            t.cause_of(3),
            Some(&CancellationCause::Propagated { from: 2 })
        );
    }

    #[test]
    fn cancelling_subtree_leaves_siblings_alone() {
        // 1 → { 2 → 3, 4 }
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.spawn_child(1, 2, None).unwrap();
        t.spawn_child(2, 3, None).unwrap();
        t.spawn_child(1, 4, None).unwrap();
        t.cancel(2);
        assert!(t.is_cancelled(2));
        assert!(t.is_cancelled(3));
        assert!(!t.is_cancelled(1));
        assert!(!t.is_cancelled(4));
    }

    #[test]
    fn spawn_child_under_cancelled_parent_inherits_immediately() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.cancel(1);
        // Spawn a child after the parent was cancelled — the
        // child inherits the propagated state on spawn.
        t.spawn_child(1, 2, None).unwrap();
        assert!(t.is_cancelled(2));
        assert_eq!(
            t.cause_of(2),
            Some(&CancellationCause::Propagated { from: 1 })
        );
    }

    #[test]
    fn cancel_of_missing_task_is_noop() {
        let mut t = CancellationTree::new();
        let newly = t.cancel(999);
        assert!(newly.is_empty());
    }

    #[test]
    fn cancel_already_cancelled_task_returns_empty_no_flip() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.cancel(1);
        let newly = t.cancel(1);
        assert!(newly.is_empty(), "no new transitions");
        // Direct stays Direct.
        assert_eq!(t.cause_of(1), Some(&CancellationCause::Direct));
    }

    #[test]
    fn subtree_returns_pre_order() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.spawn_child(1, 2, None).unwrap();
        t.spawn_child(1, 3, None).unwrap();
        t.spawn_child(2, 4, None).unwrap();
        assert_eq!(t.subtree(1), vec![1, 2, 4, 3]);
    }

    #[test]
    fn release_subtree_removes_ids_in_post_order() {
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.spawn_child(1, 2, None).unwrap();
        t.spawn_child(2, 3, None).unwrap();
        let removed = t.release_subtree(1);
        assert_eq!(removed, vec![3, 2, 1]);
        assert!(t.is_empty());
    }

    #[test]
    fn spawn_child_rejects_unknown_parent() {
        let mut t = CancellationTree::new();
        let err = t.spawn_child(99, 1, None).unwrap_err();
        assert_eq!(err, CancellationError::ParentNotPresent { parent: 99 });
    }

    #[test]
    fn spawn_root_rejects_duplicate_id_via_record() {
        // spawn_root panics on duplicate (documented); use a
        // second spawn_child under a parent to observe the
        // Err path.
        let mut t = CancellationTree::new();
        t.spawn_root(1, None);
        t.spawn_child(1, 2, None).unwrap();
        let err = t.spawn_child(1, 2, None).unwrap_err();
        assert_eq!(err, CancellationError::DuplicateChild { child: 2 });
    }
}
