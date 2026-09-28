//! WasmOS Execution Model — [`ResourceHierarchy`].
//!
//! Slice 3 (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.
//!
//! Instances own everything transitively:
//!
//! ```text
//! Instance
//!  └─ Service instance
//!       ├─ Database
//!       │    ├─ Connection
//!       │    │    ├─ Statement
//!       │    │    └─ ResultSet
//!       │    └─ Transaction
//!       └─ …
//! ```
//!
//! Destroying an instance releases every child. Destroying a
//! connection invalidates its dependent statements/results.
//! WasmOS expresses that hierarchy at the API level as pure
//! Rust bookkeeping — [`ResourceHierarchy`] tracks
//! parent/child edges keyed by opaque handle IDs; adapters
//! keep using their engine-native resource table for the
//! storage half. The two layers together give consumers a
//! deterministic-cleanup guarantee independent of whether the
//! adapter uses `wasmtime::ResourceTable`, a WAMR handle map,
//! or a browser-side JS registry.
//!
//! ## What Slice 3 lands
//!
//! * The [`ResourceHierarchy`] type — flat records of
//!   `(child, parent)` edges keyed by [`ResourceKey`].
//! * `register_root` / `register_child` for building the tree
//!   as consumers construct resources.
//! * `release_subtree` — returns keys in **post-order** so
//!   consumers call their destruction API in the right
//!   sequence (destroy `Statement` before `Connection`).
//! * `descendants_of` / `parent_of` inspection.
//!
//! ## What Slice 3 does NOT ship
//!
//! * Adapter-level integration. The hierarchy is a metadata
//!   layer today; Instance doesn't own one automatically.
//!   Slice 3 lets a consumer construct one and drive cleanup
//!   themselves. Slice 6 wires it into the instance-lifecycle
//!   invariant that walks the AuthorityGraph — once a service
//!   destructor runs, its subtree in the hierarchy releases
//!   and the invariant check confirms no dangling authority
//!   survived.
//! * Typed edges. `ResourceKey` is a `u32` alias today,
//!   matching [`crate::resource::Resource::handle`]. A future
//!   revision may add a phantom-type wrapper if practice
//!   shows we need it.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

extern crate alloc;

/// Opaque key identifying a resource in the hierarchy.
/// Matches [`crate::resource::Resource::handle`]'s raw shape —
/// a `u32` chosen by whichever component created the resource.
/// The hierarchy layer does not interpret the value; it uses
/// keys only for tree bookkeeping.
pub type ResourceKey = u32;

/// A record of a single parent→child edge in the hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HierarchyEdge {
    /// The parent resource. `None` means the child is
    /// registered as a root under the instance.
    pub parent: Option<ResourceKey>,

    /// The child resource.
    pub child: ResourceKey,

    /// Optional diagnostic label. Free-form; used by
    /// [`ResourceHierarchy::debug_render`] and by adapters
    /// wanting to attach a hint like `"connection"` or
    /// `"statement"` to a node.
    pub label: Option<alloc::string::String>,
}

/// Ownership hierarchy for resources within one instance.
/// Consumers build one as they create resources, and call
/// [`Self::release_subtree`] on shutdown or on scoped-release
/// to get keys in the correct destruction order.
///
/// The type is intentionally light: no drop callbacks, no
/// unsafe, no lifetime bounds. It's a graph that answers
/// "in what order do I destroy things".
///
/// ```
/// use wasmos_runtime_api::resource_hierarchy::ResourceHierarchy;
///
/// let mut tree = ResourceHierarchy::new();
/// let db = tree.register_root(1, Some("database")); // 1
/// let conn = tree.register_child(1, 2, Some("connection")).unwrap(); // 2
/// let stmt = tree.register_child(2, 3, Some("statement")).unwrap(); // 3
///
/// // Post-order: statement → connection → database.
/// let order = tree.release_subtree(1);
/// assert_eq!(order, vec![3, 2, 1]);
/// # let _ = (db, conn, stmt);
/// ```
#[derive(Debug, Default)]
pub struct ResourceHierarchy {
    /// Each edge as `(parent, child)`. `parent = None` on
    /// roots. Ordered by insertion for reproducible
    /// diagnostics.
    edges: Vec<HierarchyEdge>,

    /// child → parent, for O(log n) parent lookup.
    parent_of: BTreeMap<ResourceKey, Option<ResourceKey>>,

    /// parent → children, in insertion order.
    children_of: BTreeMap<ResourceKey, Vec<ResourceKey>>,

    /// Root-level children (children of the implicit instance
    /// root), in insertion order.
    roots: Vec<ResourceKey>,
}

/// Error from a [`ResourceHierarchy`] mutation.
#[derive(Debug, PartialEq, Eq)]
pub enum HierarchyError {
    /// A `register_child` call named a `parent` that is not
    /// present in the hierarchy.
    ParentNotPresent {
        /// The missing parent key the caller supplied.
        parent: ResourceKey,
    },

    /// A `register_root` / `register_child` call reused a
    /// `child` key that is already registered.
    DuplicateChild {
        /// The duplicate child key the caller supplied.
        child: ResourceKey,
    },

    /// A `release_subtree` call named a `root` that is not
    /// present in the hierarchy.
    NotPresent {
        /// The missing key the caller supplied.
        key: ResourceKey,
    },
}

impl core::fmt::Display for HierarchyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HierarchyError::ParentNotPresent { parent } => {
                write!(f, "resource-hierarchy: parent {parent} not registered")
            }
            HierarchyError::DuplicateChild { child } => write!(
                f,
                "resource-hierarchy: child {child} already registered"
            ),
            HierarchyError::NotPresent { key } => write!(
                f,
                "resource-hierarchy: resource {key} not present in hierarchy"
            ),
        }
    }
}

impl core::error::Error for HierarchyError {}

impl ResourceHierarchy {
    /// A hierarchy with zero resources.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every recorded edge in insertion order. Useful for
    /// diagnostics + invariant tests.
    pub fn edges(&self) -> &[HierarchyEdge] {
        &self.edges
    }

    /// Number of edges (equal to the number of registered
    /// resources, since every registration creates one edge).
    pub fn len(&self) -> usize {
        self.edges.len()
    }

    /// True if no resources are registered.
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// Register a resource as a root under the instance.
    /// Returns the key for chaining.
    pub fn register_root(
        &mut self,
        child: ResourceKey,
        label: Option<&str>,
    ) -> ResourceKey {
        self.record(None, child, label).expect(
            "register_root cannot fail — no parent constraint; \
             a duplicate key is a Bug caller wants to see",
        );
        child
    }

    /// Register a resource as a child of `parent`. Returns the
    /// child key for chaining. Errs if `parent` is not present
    /// or if `child` is already present.
    pub fn register_child(
        &mut self,
        parent: ResourceKey,
        child: ResourceKey,
        label: Option<&str>,
    ) -> Result<ResourceKey, HierarchyError> {
        if !self.contains(parent) {
            return Err(HierarchyError::ParentNotPresent { parent });
        }
        self.record(Some(parent), child, label)?;
        Ok(child)
    }

    /// True if `key` is registered anywhere in the hierarchy.
    pub fn contains(&self, key: ResourceKey) -> bool {
        self.parent_of.contains_key(&key)
    }

    /// The parent of `key`, or `None` if `key` is a root.
    /// Errs if `key` is not present.
    pub fn parent_of(&self, key: ResourceKey) -> Result<Option<ResourceKey>, HierarchyError> {
        self.parent_of
            .get(&key)
            .copied()
            .ok_or(HierarchyError::NotPresent { key })
    }

    /// The immediate children of `key`, in insertion order.
    /// Empty vec if `key` is a leaf.
    pub fn children_of(&self, key: ResourceKey) -> &[ResourceKey] {
        self.children_of
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The instance-level roots.
    pub fn roots(&self) -> &[ResourceKey] {
        &self.roots
    }

    /// Every descendant of `key`, transitively, in
    /// **post-order** — children before parent, deepest first.
    /// Includes `key` itself as the final element.
    ///
    /// Errs if `key` is not registered.
    pub fn descendants_of(&self, key: ResourceKey) -> Result<Vec<ResourceKey>, HierarchyError> {
        if !self.contains(key) {
            return Err(HierarchyError::NotPresent { key });
        }
        let mut out = Vec::new();
        self.visit_post_order(key, &mut out);
        Ok(out)
    }

    /// Release the subtree rooted at `root`, returning every
    /// descendant + `root` itself in **post-order**. Removes
    /// each returned key from the hierarchy — the consumer is
    /// expected to run destructors (or equivalent
    /// engine-native cleanup) in the returned order.
    ///
    /// Post-order matters: destroying a `Statement` before its
    /// `Connection` is correct; the reverse invalidates the
    /// statement mid-drop.
    ///
    /// A no-op release (root not present) returns an empty
    /// vec — matches the "destroying something already
    /// destroyed is fine" semantics consumers usually want.
    pub fn release_subtree(&mut self, root: ResourceKey) -> Vec<ResourceKey> {
        let order = match self.descendants_of(root) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        for key in &order {
            self.remove_key(*key);
        }
        order
    }

    /// Release the whole hierarchy — every resource in
    /// post-order. Called on instance destroy.
    pub fn release_all(&mut self) -> Vec<ResourceKey> {
        let mut out = Vec::new();
        // Snapshot roots because release_subtree mutates
        // self.roots.
        let roots: Vec<_> = self.roots.clone();
        for r in roots {
            out.extend(self.release_subtree(r));
        }
        out
    }

    /// Human-readable rendering of the tree — useful for
    /// diagnostics + test failure output. One line per node,
    /// indented by depth.
    pub fn debug_render(&self) -> alloc::string::String {
        use core::fmt::Write;
        let mut s = alloc::string::String::new();
        for root in &self.roots {
            self.render_node(*root, 0, &mut s);
        }
        // Also render any orphans (parent was removed but
        // children weren't — shouldn't happen with the public
        // API but is worth surfacing in debug).
        let mut in_tree = BTreeSet::new();
        for root in &self.roots {
            self.collect_reachable(*root, &mut in_tree);
        }
        for key in self.parent_of.keys() {
            if !in_tree.contains(key) {
                let _ = writeln!(s, "(orphan) {key}");
            }
        }
        s
    }

    // ---- internal helpers ----

    fn record(
        &mut self,
        parent: Option<ResourceKey>,
        child: ResourceKey,
        label: Option<&str>,
    ) -> Result<(), HierarchyError> {
        if self.parent_of.contains_key(&child) {
            return Err(HierarchyError::DuplicateChild { child });
        }
        self.parent_of.insert(child, parent);
        match parent {
            Some(p) => self.children_of.entry(p).or_default().push(child),
            None => self.roots.push(child),
        }
        self.edges.push(HierarchyEdge {
            parent,
            child,
            label: label.map(alloc::string::ToString::to_string),
        });
        Ok(())
    }

    fn visit_post_order(&self, key: ResourceKey, out: &mut Vec<ResourceKey>) {
        if let Some(kids) = self.children_of.get(&key) {
            // Clone to a local snapshot so we don't hold a
            // borrow across recursion.
            let kids = kids.clone();
            for k in kids {
                self.visit_post_order(k, out);
            }
        }
        out.push(key);
    }

    fn remove_key(&mut self, key: ResourceKey) {
        let parent = self.parent_of.remove(&key).flatten();
        self.children_of.remove(&key);
        if let Some(p) = parent {
            if let Some(siblings) = self.children_of.get_mut(&p) {
                siblings.retain(|c| *c != key);
            }
        } else {
            self.roots.retain(|r| *r != key);
        }
        self.edges.retain(|e| e.child != key);
    }

    fn render_node(
        &self,
        key: ResourceKey,
        depth: usize,
        out: &mut alloc::string::String,
    ) {
        use core::fmt::Write;
        let indent = "  ".repeat(depth);
        let label = self
            .edges
            .iter()
            .find(|e| e.child == key)
            .and_then(|e| e.label.as_deref())
            .unwrap_or("");
        let _ = writeln!(out, "{indent}{key} {label}");
        if let Some(kids) = self.children_of.get(&key) {
            for k in kids {
                self.render_node(*k, depth + 1, out);
            }
        }
    }

    fn collect_reachable(&self, key: ResourceKey, out: &mut BTreeSet<ResourceKey>) {
        out.insert(key);
        if let Some(kids) = self.children_of.get(&key) {
            for k in kids.clone() {
                self.collect_reachable(k, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_hierarchy_is_empty() {
        let h = ResourceHierarchy::new();
        assert!(h.is_empty());
        assert_eq!(h.len(), 0);
        assert!(h.roots().is_empty());
        assert!(!h.contains(1));
    }

    #[test]
    fn register_root_appears_in_roots() {
        let mut h = ResourceHierarchy::new();
        let k = h.register_root(42, Some("database"));
        assert_eq!(k, 42);
        assert_eq!(h.roots(), &[42]);
        assert!(h.contains(42));
        assert_eq!(h.parent_of(42).unwrap(), None);
    }

    #[test]
    fn register_child_links_to_parent() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, Some("db"));
        let k = h
            .register_child(1, 2, Some("connection"))
            .expect("register_child ok");
        assert_eq!(k, 2);
        assert_eq!(h.parent_of(2).unwrap(), Some(1));
        assert_eq!(h.children_of(1), &[2]);
    }

    #[test]
    fn register_child_fails_when_parent_missing() {
        let mut h = ResourceHierarchy::new();
        let err = h
            .register_child(99, 2, None)
            .expect_err("must reject unknown parent");
        assert_eq!(err, HierarchyError::ParentNotPresent { parent: 99 });
    }

    #[test]
    fn duplicate_child_key_rejected() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, None);
        let err = h
            .register_child(1, 1, None)
            .expect_err("must reject duplicate");
        assert_eq!(err, HierarchyError::DuplicateChild { child: 1 });
    }

    #[test]
    fn descendants_returned_in_post_order() {
        // db (1)
        //   conn-a (2)
        //     stmt (4)
        //   conn-b (3)
        let mut h = ResourceHierarchy::new();
        h.register_root(1, Some("db"));
        h.register_child(1, 2, Some("conn-a")).unwrap();
        h.register_child(1, 3, Some("conn-b")).unwrap();
        h.register_child(2, 4, Some("stmt")).unwrap();
        let order = h.descendants_of(1).unwrap();
        // Post-order: statement before its connection,
        // connections before database.
        assert_eq!(order, vec![4, 2, 3, 1]);
    }

    #[test]
    fn release_subtree_removes_every_descendant() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, Some("db"));
        h.register_child(1, 2, Some("conn")).unwrap();
        h.register_child(2, 3, Some("stmt")).unwrap();
        let released = h.release_subtree(1);
        assert_eq!(released, vec![3, 2, 1]);
        assert!(h.is_empty());
    }

    #[test]
    fn release_subtree_leaves_siblings_alone() {
        // db (1)
        //   conn-a (2)   ← released
        //     stmt (3)
        //   conn-b (4)   ← survives
        let mut h = ResourceHierarchy::new();
        h.register_root(1, Some("db"));
        h.register_child(1, 2, Some("conn-a")).unwrap();
        h.register_child(2, 3, Some("stmt")).unwrap();
        h.register_child(1, 4, Some("conn-b")).unwrap();
        let released = h.release_subtree(2);
        assert_eq!(released, vec![3, 2]);
        assert!(!h.contains(2));
        assert!(!h.contains(3));
        assert!(h.contains(1));
        assert!(h.contains(4));
        assert_eq!(h.children_of(1), &[4]);
    }

    #[test]
    fn release_subtree_missing_root_is_noop() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, None);
        let released = h.release_subtree(99);
        assert!(released.is_empty());
        assert!(h.contains(1));
    }

    #[test]
    fn release_all_returns_every_key_in_post_order() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, None); // root A
        h.register_child(1, 2, None).unwrap();
        h.register_root(3, None); // root B
        h.register_child(3, 4, None).unwrap();
        let released = h.release_all();
        // Roots in insertion order; within each root,
        // post-order.
        assert_eq!(released, vec![2, 1, 4, 3]);
        assert!(h.is_empty());
    }

    #[test]
    fn debug_render_shows_indented_tree() {
        let mut h = ResourceHierarchy::new();
        h.register_root(1, Some("db"));
        h.register_child(1, 2, Some("conn")).unwrap();
        h.register_child(2, 3, Some("stmt")).unwrap();
        let s = h.debug_render();
        assert!(s.contains("1 db"), "render = {s:?}");
        assert!(s.contains("  2 conn"), "render = {s:?}");
        assert!(s.contains("    3 stmt"), "render = {s:?}");
    }
}
