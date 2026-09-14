//! Change-event integration tests for the Automerge provider.
//!
//! Exercises the `AutoCommit::diff_incremental` → shared-buffer →
//! drain pipeline wired up in the provider's [`events`] module.
//! Every test opens two documents on independent
//! [`AutomergeProvider`] instances so we cover both the "local write
//! reaches the pending buffer" and the "apply remote delta pushes
//! events on the receiver" paths.
//!
//! # Text splice units
//!
//! Automerge's default `TextEncoding` is `UnicodeCodePoint`; splice
//! lengths in these assertions are unicode-scalar counts. Tests use
//! ASCII inputs so char-length equals byte-length equals code-point
//! length.
//!
//! # Container-creation events
//!
//! `open_map` / `open_array` / `open_text` / `open_counter` plant a
//! root-level object at `ROOT[slot]`. That triggers a `PutMap` patch
//! on the (unnamed) root Map — the wasmos [`Path`] for it would be
//! empty and gets dropped, so the containing-map event never
//! surfaces. What DOES surface is a
//! [`ChangeKind::ContainerCreated`] event at the new container's own
//! path (single-element for our v0.1 root-slot access). Some tests
//! drain-and-discard that initial ContainerCreated event before
//! exercising the mutation they care about; others assert on it
//! directly.
//!
//! [`events`]: wasmos_crdt_automerge_provider
//! [`Path`]: wasmos_crdt_types::Path
//! [`ChangeKind::ContainerCreated`]: wasmos_crdt_provider::ChangeKind::ContainerCreated

use automerge::transaction::Transactable;
use automerge::{AutoCommit, ObjType, ReadDoc, ROOT};
use wasmos_crdt_automerge_provider::{AutomergeProvider, PROVIDER_ID};
use wasmos_crdt_provider::{ChangeEvent, ChangeKind, CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{ContainerKind, DocConfig, FramedDelta, Value};

fn open(provider: &AutomergeProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
            ..Default::default()
        })
        .expect("open fresh document")
}

/// Writing into a root-level map surfaces a `MapSet` event at the
/// map's own path (single element).
#[test]
fn local_map_set_surfaces_map_set() {
    let p = AutomergeProvider::new();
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

/// Deleting a key surfaces a `MapDelete` event.
#[test]
fn local_map_delete_surfaces_map_delete() {
    let p = AutomergeProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let mut m = d.open_map(vec!["users".into()]).unwrap();
        m.delete("alice").unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["users"],
        &ChangeKind::MapDelete("alice".to_string()),
    );
}

/// Array push then delete surfaces the running-index tracking:
/// inserts at 0 and 1, delete at 0.
#[test]
fn local_array_ops_surface_insert_and_delete() {
    let p = AutomergeProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut a = d.open_array(vec!["list".into()]).unwrap();
        a.push(Value::S64(1)).unwrap();
        a.push(Value::S64(2)).unwrap();
        a.delete(0).unwrap();
    }
    let events = d.take_pending_changes();
    let list_events: Vec<&ChangeEvent> = events
        .iter()
        .filter(|e| e.path == vec!["list".to_string()])
        .collect();
    assert!(
        list_events
            .iter()
            .any(|e| matches!(e.kind, ChangeKind::ArrayInsert(0))),
        "expected ArrayInsert(0) in {list_events:?}"
    );
    assert!(
        list_events
            .iter()
            .any(|e| matches!(e.kind, ChangeKind::ArrayInsert(1))),
        "expected ArrayInsert(1) in {list_events:?}"
    );
    assert!(
        list_events
            .iter()
            .any(|e| matches!(e.kind, ChangeKind::ArrayDelete(0))),
        "expected ArrayDelete(0) in {list_events:?}"
    );
}

/// Inserting into a root-level text container surfaces a
/// `TextSplice` at the correct position and unicode-scalar length.
#[test]
fn local_text_insert_surfaces_text_splice() {
    let p = AutomergeProvider::new();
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
        "expected TextSplice(at=0, del=0, ins=5) at [body]; got {events:?}"
    );
}

/// Deleting from a text container surfaces a `TextSplice` with
/// `inserted_len == 0`. This exercises the `DeleteSeq` →
/// `object_type` disambiguation: without the Text lookup a
/// `DeleteSeq` would be misclassified as `ArrayDelete`.
#[test]
fn local_text_delete_surfaces_text_splice() {
    let p = AutomergeProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.insert(0, "hello world").unwrap();
    }
    let _ = d.take_pending_changes();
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
        "expected TextSplice(at=5, del=6, ins=0) at [body]; got {events:?}"
    );
}

/// Counter increments and decrements surface as one
/// [`ChangeKind::CounterDelta`] per operation. Automerge's counter
/// is integer-native (`ScalarValue::Counter(i64)`) so no
/// float-precision saturation to note like the Loro provider.
#[test]
fn local_counter_increment_surfaces_counter_delta() {
    let p = AutomergeProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.increment(3).unwrap();
        c.decrement(1).unwrap();
    }
    let events = d.take_pending_changes();
    let deltas: Vec<i64> = events
        .iter()
        .filter(|e| e.path == vec!["hits".to_string()])
        .filter_map(|e| match e.kind {
            ChangeKind::CounterDelta(v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas.iter().sum::<i64>(),
        2,
        "expected CounterDelta events to sum to +2; got {deltas:?}"
    );
    // The counter's own opening event should also have surfaced as a
    // ContainerCreated(Counter) at ["hits"]. Locks the counter-slot
    // ScalarValue::counter(0) seed → ContainerCreated route.
    let has_created = events.iter().any(|e| {
        e.path == vec!["hits".to_string()]
            && matches!(e.kind, ChangeKind::ContainerCreated(ContainerKind::Counter))
    });
    assert!(
        has_created,
        "expected ContainerCreated(Counter) at [hits]; got {events:?}"
    );
}

/// Applying a remote peer's delta surfaces changes on the receiver.
/// This is the load-bearing path — the harvest inside `apply_delta`
/// must translate the imported patches, not just the local ones.
#[test]
fn apply_delta_surfaces_events_on_receiver() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Automerge's root-slot bootstrap is per-actor; both peers must
    // observe the same map ExId before diverging or their "users"
    // writes go into concurrently-created maps that lose one side on
    // merge (design §7.1). Seed on A, sync to B.
    {
        let mut ma = a.open_map(vec!["users".into()]).unwrap();
        ma.set("_seed", Value::Null).unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();
    // Now do the writes we care about surfacing on B.
    {
        let mut ma = a.open_map(vec!["users".into()]).unwrap();
        ma.set("alice", Value::S64(1)).unwrap();
        ma.set("bob", Value::String("hi".into())).unwrap();
    }
    // Discard A's local events and B's baseline apply-events so only
    // the receiver's view of the incremental sync remains.
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    let b_vv = b.state_vector();
    let delta = a.export_delta_since(&b_vv);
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
/// A's writes as well as its own — the receiver's stream is the
/// union of its local writes and what it just imported.
#[test]
fn concurrent_edits_surface_on_apply() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Seed the root map on A, sync to B so both agree on the ExId
    // (design §7.1). This is a plain sync step, not the "concurrent
    // edits" the test exercises.
    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("_seed", Value::Null).unwrap();
    }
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
    assert!(
        b_after_local
            .iter()
            .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "from-b")),
        "expected B's local from-b write; got {b_after_local:?}"
    );

    // B receives A's delta.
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

    // Mirror on A so both are converged and the test stays symmetric.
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

/// Draining twice returns an empty vec the second time — the buffer
/// must actually be taken, not cloned.
#[test]
fn second_drain_returns_empty() {
    let p = AutomergeProvider::new();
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

/// Nested-container path resolution: our v0.1 `open_map` rejects
/// nested paths, but the walker in `events.rs` doesn't — it maps
/// `patch.path` verbatim. To verify that, we mint a nested structure
/// on a bare [`AutoCommit`], frame the export as an Automerge delta,
/// and `apply_delta` it into a wasmos document. The resulting patches
/// carry a two-hop `path: [(ROOT, "outer"), (outer_id, "inner")]`
/// which the walker must translate to `["outer", "inner"]`.
///
/// This locks the "nested-container support goes through the same
/// walker as root" property — closing an easy regression where the
/// walker special-cased single-element paths.
#[test]
fn nested_map_set_surfaces_at_full_path() {
    // Build the nested structure directly through Automerge; wasmos
    // v0.1 does not (yet) expose nested-open, but the on-wire patches
    // exercise the same translation path.
    let mut src = AutoCommit::new();
    let outer = src.put_object(ROOT, "outer", ObjType::Map).unwrap();
    let inner = src.put_object(&outer, "inner", ObjType::Map).unwrap();
    src.put(&inner, "k", 7_i64).unwrap();
    // Sanity: the src doc really has the value at the nested path.
    let (v, _) = src.get(&inner, "k").unwrap().unwrap();
    assert_eq!(v.to_i64(), Some(7));

    let payload = src.save();
    let framed = FramedDelta::encode(PROVIDER_ID, &payload);

    let p = AutomergeProvider::new();
    let mut d = open(&p, "docs/nested");
    d.apply_delta(&framed).unwrap();
    let events = d.take_pending_changes();

    // The nested MapSet at ["outer", "inner"] must surface with the
    // full two-hop path.
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::MapSet("k".to_string()),
    );
    // Container-creation for `inner` fires at ["outer", "inner"];
    // container-creation for `outer` itself fires at path=["outer"]
    // (its wrapping patch has base_path=[] — the root — and appends
    // the "outer" key). Both must be present so consumers can react
    // to the nested layout being materialised.
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::ContainerCreated(ContainerKind::Map),
    );
    assert_events_contain(
        &events,
        &["outer"],
        &ChangeKind::ContainerCreated(ContainerKind::Map),
    );
    // Regression guard: a MapSet at the parent [outer] path with key
    // "k" would be a mis-attribution of the nested write to the outer
    // map. It must not appear.
    let stray = events.iter().any(|e| {
        e.path == vec!["outer".to_string()] && matches!(&e.kind, ChangeKind::MapSet(k) if k == "k")
    });
    assert!(!stray, "unexpected parent-path MapSet in {events:?}");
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
