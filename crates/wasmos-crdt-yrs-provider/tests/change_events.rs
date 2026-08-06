//! Change-event integration tests for the yrs provider.
//!
//! Same shape as the Loro provider's `change_events.rs`, but the
//! yrs observers are attached per-root-container on `open_*` (see
//! `events` module docs). Every test opens the containers it cares
//! about before triggering the change so the observer is in place.
//!
//! # Splice unit reminder
//!
//! yrs's default `OffsetKind` is `Bytes`; text splice `deleted` /
//! `inserted_len` values in these assertions are UTF-8 byte counts.
//! Tests use ASCII inputs so byte-length equals char-length.

use wasmos_crdt_provider::{ChangeEvent, ChangeKind, CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{ContainerKind, DocConfig, Value};
use wasmos_crdt_yrs_provider::{YrsProvider, PROVIDER_ID};

fn open(provider: &YrsProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
            ..Default::default()
        })
        .expect("open fresh document")
}

#[test]
fn local_map_set_surfaces_map_set() {
    let p = YrsProvider::new();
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

#[test]
fn local_map_delete_surfaces_map_delete() {
    let p = YrsProvider::new();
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

#[test]
fn local_text_insert_surfaces_text_splice() {
    let p = YrsProvider::new();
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

#[test]
fn local_text_delete_surfaces_text_splice() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.insert(0, "hello world").unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let mut t = d.open_text(vec!["body".into()]).unwrap();
        t.delete(5, 6).unwrap();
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

#[test]
fn local_array_ops_surface_insert_and_delete() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut a = d.open_array(vec!["list".into()]).unwrap();
        a.push(Value::S64(1)).unwrap();
        a.push(Value::S64(2)).unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let mut a = d.open_array(vec!["list".into()]).unwrap();
        a.delete(0).unwrap();
    }
    let events = d.take_pending_changes();
    assert!(events
        .iter()
        .any(|e| matches!(e.kind, ChangeKind::ArrayDelete(0))));
}

#[test]
fn local_set_ops_surface_set_add_and_delete() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut s = d.open_set(vec!["team".into()]).unwrap();
        s.add("alice").unwrap();
        s.add("bob").unwrap();
    }
    let after_adds = d.take_pending_changes();
    assert_events_contain(
        &after_adds,
        &["team"],
        &ChangeKind::SetAdd("alice".to_string()),
    );
    assert_events_contain(
        &after_adds,
        &["team"],
        &ChangeKind::SetAdd("bob".to_string()),
    );

    {
        let mut s = d.open_set(vec!["team".into()]).unwrap();
        s.remove("alice").unwrap();
    }
    let after_remove = d.take_pending_changes();
    assert_events_contain(
        &after_remove,
        &["team"],
        &ChangeKind::SetDelete("alice".to_string()),
    );
}

/// Cross-peer: applying B's remote delta surfaces map events on the
/// receiver — but only for containers the receiver has opened
/// (documented caveat of the fine-grained observer model).
#[test]
fn apply_delta_surfaces_events_on_receiver() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Both sides must have observed the container before the delta
    // arrives — that's the fine-grained observer contract.
    let _ = b.open_map(vec!["users".into()]).unwrap();

    {
        let mut m = a.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
        m.set("bob", Value::String("hi".into())).unwrap();
    }
    let _ = a.take_pending_changes();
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

/// Concurrent edits between two peers. Same shape as the Loro test:
/// A and B each write, B pulls A's delta, B's `take_pending_changes`
/// reflects A's write on B.
#[test]
fn concurrent_edits_surface_on_apply() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Both sides must open the container so their observers exist
    // before the delta arrives — the fine-grained observer contract.
    let _ = a.open_map(vec!["nodes".into()]).unwrap();
    let _ = b.open_map(vec!["nodes".into()]).unwrap();
    b.apply_delta(&a.export_state()).unwrap();
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("from-a", Value::S64(1)).unwrap();
    }
    {
        let mut mb = b.open_map(vec!["nodes".into()]).unwrap();
        mb.set("from-b", Value::S64(2)).unwrap();
    }
    let b_after_local = b.take_pending_changes();
    assert!(b_after_local
        .iter()
        .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "from-b")));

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

#[test]
fn second_drain_returns_empty() {
    let p = YrsProvider::new();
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

/// Reopening the same container twice must not double-fire on a
/// subsequent write. The `ensure_*_observer` guard tracks
/// `(path, flavour)` pairs (path-based since 2026-08-05).
#[test]
fn reopening_container_does_not_double_fire() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let _ = d.open_map(vec!["users".into()]).unwrap();
    }
    {
        let _ = d.open_map(vec!["users".into()]).unwrap();
    }
    {
        let mut m = d.open_map(vec!["users".into()]).unwrap();
        m.set("k", Value::S64(1)).unwrap();
    }
    let events = d.take_pending_changes();
    let count = events
        .iter()
        .filter(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k == "k"))
        .count();
    assert_eq!(
        count, 1,
        "MapSet fired {count} times; expected 1 (events: {events:?})"
    );
}

// --- Counter-flavour observer tests --------------------------------

/// Two `increment` calls in separate transactions surface as two
/// separate `CounterDelta` events — one per commit — because yrs's
/// observer callback fires per committed transaction and each
/// counter mutation opens its own `transact_mut`. Documented on
/// `events::push_counter_event`.
#[test]
fn counter_local_increment_surfaces_counter_delta() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.increment(3).unwrap();
        c.increment(5).unwrap();
    }
    let events = d.take_pending_changes();
    let deltas: Vec<i64> = events
        .iter()
        .filter(|e| e.path == vec!["hits".to_string()])
        .filter_map(|e| match e.kind {
            ChangeKind::CounterDelta(d) => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas,
        vec![3, 5],
        "expected two CounterDelta events (per-transaction fire), got {events:?}"
    );
    // No MapSet leakage on the counter path — the whole point of the
    // Counter flavour is to hide the pos:/neg: storage detail.
    assert!(
        !events
            .iter()
            .any(|e| matches!(&e.kind, ChangeKind::MapSet(k) if k.starts_with("pos:") || k.starts_with("neg:"))),
        "counter observer must not emit MapSet(pos:*/neg:*) events; got {events:?}"
    );
}

/// Applying a remote counter delta on the receiving side surfaces
/// as a `CounterDelta` (positive net) — even though the underlying
/// storage change is a `MapSet(pos:<A's client id>)`. The receiver
/// must have opened the counter before the delta arrives so its
/// observer is in place (fine-grained observer contract, same as
/// the other flavours).
#[test]
fn counter_apply_delta_surfaces_counter_delta_on_receiver() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Both sides open the counter so their observers exist before
    // the delta flows.
    let _ = a.open_counter(vec!["hits".into()]).unwrap();
    let _ = b.open_counter(vec!["hits".into()]).unwrap();
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    {
        let mut c = a.open_counter(vec!["hits".into()]).unwrap();
        c.increment(7).unwrap();
    }
    let _ = a.take_pending_changes();

    let delta = a.export_state();
    b.apply_delta(&delta).unwrap();

    let events = b.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["hits".to_string()] && matches!(e.kind, ChangeKind::CounterDelta(7))
    });
    assert!(
        hit,
        "expected CounterDelta(7) on B after apply_delta; got {events:?}"
    );
}

// --- Nested-container observer tests -------------------------------

/// A write into a nested map at `["outer", "inner"]` surfaces a
/// `MapSet` event whose path is the full `["outer", "inner"]`, not
/// just the root `["outer"]`. Path-based observer keying is what
/// makes this work (previously the observer was only wired at
/// `path[0]` and nested writes surfaced no events).
#[test]
fn nested_map_set_surfaces_at_full_path() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut m = d.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        m.set("k", Value::S64(42)).unwrap();
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["outer".to_string(), "inner".to_string()]
            && matches!(&e.kind, ChangeKind::MapSet(k) if k == "k")
    });
    assert!(hit, "expected MapSet on [outer, inner]; got {events:?}");
}

/// A text insert into a nested text at `["doc", "body"]` surfaces a
/// `TextSplice` event whose path is the full `["doc", "body"]`.
#[test]
fn nested_text_insert_surfaces_at_full_path() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut t = d.open_text(vec!["doc".into(), "body".into()]).unwrap();
        t.insert(0, "hi").unwrap();
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["doc".to_string(), "body".to_string()]
            && matches!(
                e.kind,
                ChangeKind::TextSplice {
                    at: 0,
                    deleted: 0,
                    inserted_len: 2,
                }
            )
    });
    assert!(hit, "expected TextSplice on [doc, body]; got {events:?}");
}

/// A counter increment on a nested counter at `["metrics", "hits"]`
/// surfaces a `CounterDelta` event whose path is the full
/// `["metrics", "hits"]`.
#[test]
fn nested_counter_increment_surfaces_at_full_path() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut c = d
            .open_counter(vec!["metrics".into(), "hits".into()])
            .unwrap();
        c.increment(11).unwrap();
    }
    let events = d.take_pending_changes();
    let hit = events.iter().any(|e| {
        e.path == vec!["metrics".to_string(), "hits".to_string()]
            && matches!(e.kind, ChangeKind::CounterDelta(11))
    });
    assert!(
        hit,
        "expected CounterDelta(11) on [metrics, hits]; got {events:?}"
    );
}

// --- ContainerCreated tests ---------------------------------------
//
// Detection point: the `MapEvent` / `ArrayEvent` observer sees an
// `EntryChange::Inserted(Out::YMap|YArray|YText)` or `Change::Added`
// entry carrying a container handle. Emitted as
// `ContainerCreated(kind)` at the child's own path (parent + slot),
// matching the Automerge / Loro providers.
//
// The fine-grained observer contract applies: the **parent** must
// have been opened at least once before the plant lands, otherwise
// no observer covers the parent and the plant surfaces no event.
// The tests below open each ancestor in sequence, drain the
// bootstrap events, and then plant the container under test.

/// Planting a nested Map inside an already-observed root map surfaces
/// `ContainerCreated(Map)` at the new map's own path
/// (`["outer", "inner"]`).
#[test]
fn nested_map_plant_surfaces_container_created() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    // Install an observer on the parent BEFORE the plant. Without
    // this, the walker's insert of `inner` into `outer` fires no
    // event (no observer covers `outer` yet).
    {
        let _ = d.open_map(vec!["outer".into()]).unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let _ = d.open_map(vec!["outer".into(), "inner".into()]).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::ContainerCreated(ContainerKind::Map),
    );
    // Regression guard: no MapSet('inner') at ['outer'] — that would
    // be the pre-ContainerCreated shape treating a container plant as
    // a scalar set.
    let stray = events.iter().any(|e| {
        e.path == vec!["outer".to_string()]
            && matches!(&e.kind, ChangeKind::MapSet(k) if k == "inner")
    });
    assert!(
        !stray,
        "unexpected MapSet('inner') at ['outer'] in {events:?}"
    );
}

/// Planting a nested Array surfaces `ContainerCreated(Array)`.
#[test]
fn nested_array_plant_surfaces_container_created() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let _ = d.open_map(vec!["outer".into()]).unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let _ = d.open_array(vec!["outer".into(), "items".into()]).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "items"],
        &ChangeKind::ContainerCreated(ContainerKind::Array),
    );
}

/// Planting a nested Text surfaces `ContainerCreated(Text)`.
#[test]
fn nested_text_plant_surfaces_container_created() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let _ = d.open_map(vec!["outer".into()]).unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let _ = d.open_text(vec!["outer".into(), "body".into()]).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "body"],
        &ChangeKind::ContainerCreated(ContainerKind::Text),
    );
}

/// A container planted three levels deep surfaces at its own
/// (immediate-parent + slot) path, not at any shorter prefix.
/// Each ancestor is opened in sequence so its observer is in place
/// before its child is planted — that's the fine-grained observer
/// contract documented in the `events` module.
#[test]
fn deeply_nested_plant_surfaces_at_immediate_parent() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let _ = d.open_map(vec!["a".into()]).unwrap();
        let _ = d.open_map(vec!["a".into(), "b".into()]).unwrap();
        let _ = d
            .open_map(vec!["a".into(), "b".into(), "c".into()])
            .unwrap();
    }
    let _ = d.take_pending_changes();
    {
        let _ = d
            .open_map(vec!["a".into(), "b".into(), "c".into(), "d".into()])
            .unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(
        &events,
        &["a", "b", "c", "d"],
        &ChangeKind::ContainerCreated(ContainerKind::Map),
    );
    // Regression guard: no leak to bare ["d"] or to ["a"] alone.
    let stray_short = events.iter().any(|e| {
        matches!(&e.kind, ChangeKind::ContainerCreated(_)) && e.path == vec!["d".to_string()]
    });
    assert!(!stray_short, "plant leaked to bare ['d'] in {events:?}");
    let stray_root = events.iter().any(|e| {
        matches!(&e.kind, ChangeKind::ContainerCreated(_))
            && (e.path.is_empty() || e.path == vec!["a".to_string()])
    });
    assert!(
        !stray_root,
        "plant leaked to doc root / ['a'] in {events:?}"
    );
}

/// Cross-peer sync: A plants a nested container, B applies A's
/// delta, and B's `take_pending_changes` includes the same
/// `ContainerCreated` event. B must have opened `outer` before the
/// delta arrives — otherwise no observer covers the parent and the
/// plant of `inner` into `outer` surfaces silently (documented
/// fine-grained observer contract; parallels the other per-flavour
/// cross-peer tests).
#[test]
fn apply_delta_surfaces_container_created_on_receiver() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();
    let mut a = open(&pa, "docs/x");
    let mut b = open(&pb, "docs/x");

    // Install the parent observer on B before the delta arrives.
    {
        let _ = b.open_map(vec!["outer".into()]).unwrap();
    }
    // A plants the nested container.
    {
        let _ = a.open_map(vec!["outer".into()]).unwrap();
        let _ = a.open_map(vec!["outer".into(), "inner".into()]).unwrap();
    }
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    let delta = a.export_state();
    b.apply_delta(&delta).unwrap();

    let events = b.take_pending_changes();
    assert_events_contain(
        &events,
        &["outer", "inner"],
        &ChangeKind::ContainerCreated(ContainerKind::Map),
    );
}

#[track_caller]
fn assert_events_contain(events: &[ChangeEvent], path: &[&str], kind: &ChangeKind) {
    let path_v: Vec<String> = path.iter().map(|s| (*s).to_string()).collect();
    let hit = events.iter().any(|e| e.path == path_v && &e.kind == kind);
    assert!(
        hit,
        "expected event {{path: {path:?}, kind: {kind:?}}} but got {events:?}"
    );
}
