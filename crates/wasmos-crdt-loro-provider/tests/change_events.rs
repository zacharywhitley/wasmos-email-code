//! Change-event integration tests for the Loro provider.
//!
//! Exercises the `subscribe_root` → shared-buffer → drain pipeline
//! wired up in the provider's [`crate::events`] module. Every test
//! opens two documents on independent [`LoroProvider`] instances so
//! we cover both the "local write triggers callback" and the "apply
//! remote delta triggers callback" paths.
//!
//! [`crate::events`]: wasmos_crdt_loro_provider

use wasmos_crdt_loro_provider::{LoroProvider, PROVIDER_ID};
use wasmos_crdt_provider::{ChangeEvent, ChangeKind, CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{DocConfig, Value};

fn open(provider: &LoroProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
        })
        .expect("open fresh document")
}

/// Writing into a map surfaces a `MapSet` change on the writer.
#[test]
fn local_map_set_surfaces_map_set() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(42)).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["users"],
        &ChangeKind::MapSet("alice".to_string()),
    );
}

/// Deleting a key surfaces a `MapDelete` change.
#[test]
fn local_map_delete_surfaces_map_delete() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
        m.delete("alice").unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["users"],
        &ChangeKind::MapDelete("alice".to_string()),
    );
}

/// Inserting into a text container surfaces a `TextSplice`.
#[test]
fn local_text_insert_surfaces_text_splice() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.insert(0, "hello").unwrap();
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["body".to_string()]
            && matches!(
                e.kind,
                ChangeKind::TextSplice {
                    at: 0,
                    deleted: 0,
                    inserted_len: 5,
                }
            )
    });
    assert!(
        hit,
        "expected TextSplice(at=0, del=0, ins=5); got {events:?}"
    );
}

/// Deletes in a text container surface as splices with `inserted_len = 0`.
#[test]
fn local_text_delete_surfaces_text_splice() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.insert(0, "hello world").unwrap();
    }
    // Drain the initial insert; we care about the delete below.
    let _initial = d.take_pending_changes();
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.delete(5, 6).unwrap(); // remove " world"
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["body".to_string()]
            && matches!(
                e.kind,
                ChangeKind::TextSplice {
                    at: 5,
                    deleted: 6,
                    inserted_len: 0,
                }
            )
    });
    assert!(
        hit,
        "expected TextSplice(at=5, del=6, ins=0); got {events:?}"
    );
}

/// Array insert / delete pair — verifies the running-index tracking.
#[test]
fn local_array_ops_surface_insert_and_delete() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut a = d.open_array(vec!["list".into()]).unwrap();
        a.push(Value::S64(1)).unwrap();
        a.push(Value::S64(2)).unwrap();
        a.delete(0).unwrap();
    }
    let events = d.take_pending_changes();
    // Two inserts (at 0, at 1) and one delete (at 0).
    assert!(events
        .iter()
        .any(|e| matches!(e.kind, ChangeKind::ArrayInsert(0))));
    assert!(events
        .iter()
        .any(|e| matches!(e.kind, ChangeKind::ArrayInsert(1))));
    assert!(events
        .iter()
        .any(|e| matches!(e.kind, ChangeKind::ArrayDelete(0))));
}

/// Counter increments surface as `CounterDelta` events, and the
/// signed cast follows the documented saturating semantics.
#[test]
fn local_counter_increment_surfaces_counter_delta() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.increment(3).unwrap();
        c.decrement(1).unwrap();
    }
    let events = d.take_pending_changes();
    let deltas: Vec<i64> = events
        .iter()
        .filter_map(|e| match e.kind {
            ChangeKind::CounterDelta(v) => Some(v),
            _ => None,
        })
        .collect();
    // Loro coalesces per-container within one commit; both a +3 and
    // -1 across separate commits produce two events. Sum honesty:
    assert_eq!(deltas.iter().sum::<i64>(), 2, "got {deltas:?}");
}

/// Applying a remote peer's delta surfaces changes on the receiver.
/// This is the load-bearing path — subscription must fire on
/// `import`, not just on local mutations.
#[test]
fn apply_delta_surfaces_events_on_receiver() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    {
        let mut m = a.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
        m.set("bob", Value::String("hi".into())).unwrap();
    }
    // Discard A's own events; we only care about B seeing the import.
    let _ = a.take_pending_changes();
    // Also flush B's baseline (empty since we haven't touched it).
    let _ = b.take_pending_changes();

    let delta = a.export_state();
    b.apply_delta(&delta).unwrap();

    let events = b.take_pending_changes();
    assert_events_contain(
        &events,
        &["users"],
        &ChangeKind::MapSet("alice".to_string()),
    );
    assert_events_contain(&events, &["users"], &ChangeKind::MapSet("bob".to_string()));
}

/// Concurrent edits between two peers: A writes, B writes locally,
/// then B applies A's delta. B's `take_pending_changes` reflects
/// the writes A shipped over — the receiver's stream is the union of
/// its own writes plus what it just imported.
#[test]
fn concurrent_edits_surface_on_apply() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Seed so both know about `nodes`.
    b.apply_delta(&a.export_state()).unwrap();
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    // Concurrent writes — neither peer has seen the other yet.
    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("from-a", Value::S64(1)).unwrap();
    }
    {
        let mut mb = b.open_map(vec!["nodes".into()]).unwrap();
        mb.set("from-b", Value::S64(2)).unwrap();
    }
    // B has seen its own from-b write; A's write is not visible yet.
    let b_after_local = b.take_pending_changes();
    assert!(b_after_local
        .iter()
        .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "from-b")));

    // B receives A's delta — the from-a change should surface.
    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    let a_to_b = a.export_delta_since(&b_vv);
    b.apply_delta(&a_to_b).unwrap();

    let b_after_apply = b.take_pending_changes();
    assert!(
        b_after_apply
            .iter()
            .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "from-a")),
        "B should see from-a after apply_delta; got {b_after_apply:?}"
    );

    // Mirror on A so both are converged and the test is symmetric.
    let b_to_a = b.export_delta_since(&a_vv);
    a.apply_delta(&b_to_a).unwrap();
    let a_events = a.take_pending_changes();
    assert!(
        a_events
            .iter()
            .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "from-b")),
        "A should see from-b after mutual sync; got {a_events:?}"
    );
}

/// Nested-container path resolution: writing into a map that lives
/// two hops deep surfaces with the full `["outer", "inner"]` path,
/// not the truncated `["outer"]` a root-only translation would give.
#[test]
fn nested_map_set_surfaces_at_full_path() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        m.set("k", Value::S64(7)).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::MapSet("k".to_string()),
    );
    // Guard against a regression that would re-emit at the parent Map
    // as well: a MapSet on the outer container is not what happened
    // here (the outer only holds a container ref, not a plain value).
    let stray = events.iter().any(|e| {
        e.path == vec!["outer".to_string()] && matches!(&e.kind, ChangeKind::MapSet(k) if k == "k")
    });
    assert!(!stray, "unexpected parent-path MapSet in {events:?}");
}

/// Nested-container path resolution for a list nested inside a map.
/// The event's `path` names the array, not the parent Map.
#[test]
fn nested_array_insert_surfaces_at_full_path() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut a = d.open_array(vec!["root".into(), "items".into()]).unwrap();
        a.push(Value::String("first".into())).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(&events, &["root", "items"], &ChangeKind::ArrayInsert(0));
}

/// Nested-container path resolution for a text container nested
/// inside a map.
#[test]
fn nested_text_insert_surfaces_at_full_path() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["doc".into(), "body".into()]).unwrap();
        t.insert(0, "hello").unwrap();
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["doc".to_string(), "body".to_string()]
            && matches!(
                e.kind,
                ChangeKind::TextSplice {
                    at: 0,
                    deleted: 0,
                    inserted_len: 5,
                }
            )
    });
    assert!(
        hit,
        "expected TextSplice at ['doc','body'] (at=0, del=0, ins=5); got {events:?}"
    );
}

/// Cross-peer sync of a nested write surfaces on the receiver with
/// the full nested path — the import path exercises the same
/// [`subscribe_root`] callback and must resolve nested containers the
/// same way a local mutation does.
#[test]
fn apply_delta_surfaces_nested_events_on_receiver() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    {
        let mut m = a.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
        m.set("bob", Value::String("hi".into())).unwrap();
    }
    // Discard A's local events and any B baseline; we care about B
    // observing the imported changes at the nested path.
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    let delta = a.export_state();
    b.apply_delta(&delta).unwrap();

    let events = b.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::MapSet("alice".to_string()),
    );
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::MapSet("bob".to_string()),
    );
}

/// Draining twice returns an empty vec the second time — the buffer
/// must actually be taken, not cloned.
#[test]
fn second_drain_returns_empty() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["m".into()]).unwrap();
        m.set("k", Value::S64(1)).unwrap();
    }
    let first = d.take_pending_changes();
    assert!(!first.is_empty(), "first drain should surface events");
    let second = d.take_pending_changes();
    assert!(
        second.is_empty(),
        "second drain must be empty (got {second:?})"
    );
}

/// Tree `create_node(None)` surfaces one `TreeCreateNode` with no
/// parent; the node id is non-empty and matches the one Loro returned
/// to the caller.
#[test]
fn local_tree_create_node_surfaces_tree_create_node() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    let root_id = {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        t.create_node(None).unwrap()
    };
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeCreateNode {
            node: root_id.clone(),
            parent: None,
        },
    );
    // Guard the invariants callers rely on when feeding a node id back
    // into `move_node` / `delete_node`: the string is non-empty and
    // matches what `create_node` handed back verbatim.
    assert!(!root_id.is_empty(), "tree node id must be non-empty");
}

/// Creating a root then a child surfaces two `TreeCreateNode` events;
/// the child's event carries the root's id as `parent`.
#[test]
fn local_tree_child_create_surfaces_with_parent() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    let (root_id, child_id) = {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        let root = t.create_node(None).unwrap();
        let child = t.create_node(Some(&root)).unwrap();
        (root, child)
    };
    let events = d.take_pending_changes();
    let tree_events: Vec<&ChangeEvent> = events
        .iter()
        .filter(|e| {
            matches!(
                &e.kind,
                ChangeKind::TreeCreateNode { .. }
                    | ChangeKind::TreeMoveNode { .. }
                    | ChangeKind::TreeDeleteNode { .. }
            )
        })
        .collect();
    assert_eq!(
        tree_events.len(),
        2,
        "expected exactly two tree events; got {tree_events:?}"
    );
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeCreateNode {
            node: root_id.clone(),
            parent: None,
        },
    );
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeCreateNode {
            node: child_id,
            parent: Some(root_id),
        },
    );
}

/// Moving a node under a different parent surfaces `TreeMoveNode`
/// with the new parent id.
#[test]
fn local_tree_move_node_surfaces_tree_move_node() {
    let provider = LoroProvider::new();
    let mut d = open(&provider, "docs/x");
    let (a_id, b_id, c_id) = {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        let first = t.create_node(None).unwrap();
        let second = t.create_node(None).unwrap();
        let third = t.create_node(Some(&first)).unwrap();
        (first, second, third)
    };
    // Drain the create events; the move below is what we assert on.
    let _initial = d.take_pending_changes();
    {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        t.move_node(&c_id, Some(&b_id)).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeMoveNode {
            node: c_id,
            new_parent: Some(b_id),
        },
    );
    // Sanity: the `a`-rooted create is not re-emitted as a move.
    assert!(
        !events.iter().any(|e| matches!(
            &e.kind,
            ChangeKind::TreeMoveNode { node, .. } if node == &a_id
        )),
        "unmoved node A must not surface a move event; got {events:?}"
    );
}

/// Deleting a node surfaces `TreeDeleteNode` carrying that node's id.
#[test]
fn local_tree_delete_node_surfaces_tree_delete_node() {
    let p = LoroProvider::new();
    let mut d = open(&p, "docs/x");
    let node_id = {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        t.create_node(None).unwrap()
    };
    let _initial = d.take_pending_changes();
    {
        let mut t = d.open_tree(vec!["hierarchy".into()]).unwrap();
        t.delete_node(&node_id).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeDeleteNode { node: node_id },
    );
}

/// Cross-peer sync: A creates a small tree, syncs to B. B's stream
/// reflects the creations with the correct parent-child structure.
/// This exercises the import path of the subscribe_root callback for
/// tree diffs — the same code the local paths above go through, just
/// dispatched from `apply_delta`.
#[test]
fn apply_delta_surfaces_tree_events_on_receiver() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    let (root_id, child_id) = {
        let mut t = a.open_tree(vec!["hierarchy".into()]).unwrap();
        let root = t.create_node(None).unwrap();
        let child = t.create_node(Some(&root)).unwrap();
        (root, child)
    };
    // Discard A's local events and B's baseline; we care about what B
    // observes after applying A's delta.
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    let delta = a.export_state();
    b.apply_delta(&delta).unwrap();

    let events = b.take_pending_changes();
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeCreateNode {
            node: root_id.clone(),
            parent: None,
        },
    );
    assert_events_contain(
        &events,
        &["hierarchy"],
        &ChangeKind::TreeCreateNode {
            node: child_id,
            parent: Some(root_id),
        },
    );
}

/// Helper: assert `events` contains an entry with the given path
/// components and kind, or panic with a readable diff.
#[track_caller]
fn assert_events_contain(events: &[ChangeEvent], path: &[&str], kind: &ChangeKind) {
    let path_v: Vec<String> = path.iter().map(|s| (*s).to_string()).collect();
    let hit = events.iter().any(|e| e.path == path_v && &e.kind == kind);
    assert!(
        hit,
        "expected event {{path: {path:?}, kind: {kind:?}}} but got {events:?}"
    );
}
