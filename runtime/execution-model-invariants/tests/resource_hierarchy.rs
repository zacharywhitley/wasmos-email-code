//! Slice 3 (2026-09-27) — hierarchical resource ownership +
//! authority-graph interaction tests.
//!
//! The hierarchy on its own is exercised by
//! `runtime/api/src/resource_hierarchy.rs`'s unit tests. What
//! lives here is the invariant Slice 3 promises: **releasing
//! a parent resource releases every child in post-order**, so
//! a consumer walking `authority_graph()` after cleanup finds
//! no dangling authority for the destroyed subtree.
//!
//! This test uses `AuthorityGraph` + `ResourceHierarchy`
//! together to demonstrate the pattern Slice 6 will formalize.

use std::collections::BTreeSet;

use wasmos_runtime_api::{
    AuthorityGraph, HierarchyError, ResourceHierarchy, ResourceKey,
};

/// Compact model of "instance destroys its subtree". A
/// consumer registers each resource creation on the hierarchy
/// AND records its capability on the authority graph; on
/// cleanup, `release_subtree` walks post-order and the
/// consumer removes the corresponding authority records.
fn release_subtree_and_revoke_authority(
    hierarchy: &mut ResourceHierarchy,
    authority: &mut Vec<(ResourceKey, String)>,
    root: ResourceKey,
) -> Vec<ResourceKey> {
    let released = hierarchy.release_subtree(root);
    let released_set: BTreeSet<_> = released.iter().copied().collect();
    authority.retain(|(k, _)| !released_set.contains(k));
    released
}

#[test]
fn releasing_database_subtree_drops_connection_and_statements() {
    // Instance-scoped model:
    //   database (1)
    //     connection (2)
    //       statement (3)
    //       result-set (4)
    //     transaction (5)
    let mut hierarchy = ResourceHierarchy::new();
    hierarchy.register_root(1, Some("database"));
    hierarchy.register_child(1, 2, Some("connection")).unwrap();
    hierarchy.register_child(2, 3, Some("statement")).unwrap();
    hierarchy.register_child(2, 4, Some("result-set")).unwrap();
    hierarchy.register_child(1, 5, Some("transaction")).unwrap();

    // Authority: each resource carries a distinct capability
    // identity. In real code these are ServiceGrant.identity
    // strings; the test uses free-form.
    let mut authority: Vec<(ResourceKey, String)> = vec![
        (1, "database:patients".to_string()),
        (2, "connection:patients-1".to_string()),
        (3, "statement:s-1".to_string()),
        (4, "result-set:rs-1".to_string()),
        (5, "transaction:tx-1".to_string()),
    ];

    // Destroy the whole subtree — everything descended from
    // (1) is invalidated in post-order.
    let released = release_subtree_and_revoke_authority(
        &mut hierarchy,
        &mut authority,
        1,
    );

    // Post-order: leaves before parents, siblings in
    // insertion order.
    assert_eq!(released, vec![3, 4, 2, 5, 1]);
    // Authority list is now empty — no lingering capability
    // records.
    assert!(authority.is_empty());
    assert!(hierarchy.is_empty());
}

#[test]
fn releasing_connection_leaves_transaction_alive() {
    // Same model as above; release the connection subtree only.
    let mut hierarchy = ResourceHierarchy::new();
    hierarchy.register_root(1, Some("database"));
    hierarchy.register_child(1, 2, Some("connection")).unwrap();
    hierarchy.register_child(2, 3, Some("statement")).unwrap();
    hierarchy.register_child(1, 5, Some("transaction")).unwrap();

    let mut authority: Vec<(ResourceKey, String)> = vec![
        (1, "database:x".to_string()),
        (2, "connection:x".to_string()),
        (3, "statement:x".to_string()),
        (5, "transaction:x".to_string()),
    ];

    let released = release_subtree_and_revoke_authority(
        &mut hierarchy,
        &mut authority,
        2,
    );
    // Statement destroyed before its connection.
    assert_eq!(released, vec![3, 2]);
    // Database + transaction survive.
    assert!(hierarchy.contains(1));
    assert!(hierarchy.contains(5));
    assert!(!hierarchy.contains(2));
    assert!(!hierarchy.contains(3));

    // Authority: only database + transaction remain.
    let remaining: BTreeSet<_> =
        authority.iter().map(|(k, _)| *k).collect();
    assert_eq!(remaining, [1, 5].into_iter().collect());
}

#[test]
fn release_all_walks_every_root_in_post_order() {
    // Two independent service subtrees under the instance:
    //   sqlite (1) → conn (2)
    //   http   (3) → session (4)
    let mut hierarchy = ResourceHierarchy::new();
    hierarchy.register_root(1, Some("sqlite"));
    hierarchy.register_child(1, 2, Some("conn")).unwrap();
    hierarchy.register_root(3, Some("http"));
    hierarchy.register_child(3, 4, Some("session")).unwrap();

    let released = hierarchy.release_all();
    // Roots in insertion order; within each root, children
    // before parent.
    assert_eq!(released, vec![2, 1, 4, 3]);
    assert!(hierarchy.is_empty());
}

#[test]
fn hierarchy_rejects_child_before_parent() {
    let mut hierarchy = ResourceHierarchy::new();
    let err = hierarchy
        .register_child(999, 1, None)
        .expect_err("must reject unknown parent");
    assert_eq!(err, HierarchyError::ParentNotPresent { parent: 999 });
    // Hierarchy remains unchanged.
    assert!(hierarchy.is_empty());
}

#[test]
fn authority_graph_and_hierarchy_are_independent_bookkeeping() {
    // Slice 3 keeps hierarchy + authority as separate types.
    // A consumer that walks both must correlate manually
    // (typically by using the ServiceGrant.identity from
    // Slice 1c as the hierarchy label). Test the correlation
    // pattern.
    let mut hierarchy = ResourceHierarchy::new();
    hierarchy.register_root(10, Some("wasmos:sqlite/database"));
    hierarchy
        .register_child(10, 20, Some("connection"))
        .unwrap();

    let mut authority = AuthorityGraph::new();
    authority.record_declared("wasmos:sqlite/database");
    authority.record_delegated(
        "storage:blob:patients",
        "wasmos:sqlite/database",
    );

    // Correlation: the hierarchy's root label matches the
    // authority-graph's declared identity — the pattern
    // Slice 5+6 formalize.
    let root_label = hierarchy
        .edges()
        .iter()
        .find(|e| e.parent.is_none())
        .and_then(|e| e.label.as_deref())
        .unwrap();
    assert!(authority.contains(root_label));
    assert_eq!(root_label, "wasmos:sqlite/database");
}
