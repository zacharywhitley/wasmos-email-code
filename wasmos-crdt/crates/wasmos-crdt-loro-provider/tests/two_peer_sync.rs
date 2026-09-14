//! Two-peer sync integration test.
//!
//! Exercises the framing + `export-state` / `apply-delta` /
//! `export-delta-since` / `state-vector` contract with two live Loro
//! documents on independent [`LoroProvider`] instances — the same
//! shape wasmos will have across two hosts on either side of a Zenoh
//! link. The provider-mismatch and already-open assertions live in
//! `src/lib.rs` unit tests; this file is about convergence.

use wasmos_crdt_loro_provider::{LoroProvider, PROVIDER_ID};
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Value};

fn open(provider: &LoroProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
            ..Default::default()
        })
        .expect("open fresh document")
}

/// A → B one-shot state transfer. Peer A writes a few map entries,
/// exports a snapshot, peer B imports it and observes the same
/// values.
#[test]
fn snapshot_export_then_import_converges() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/topology");
    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("alpha", Value::S64(1)).unwrap();
        m.set("beta", Value::String("edge-1".into())).unwrap();
    }

    let snapshot = a.export_state();
    // Snapshot must be framed with our provider stamp.
    let framed = FramedDelta::decode(&snapshot).expect("framed");
    assert_eq!(framed.provider_id, PROVIDER_ID);

    let mut b = open(&pb, "docs/topology");
    b.apply_delta(&snapshot).expect("apply snapshot on B");

    let mb = b.open_map(vec!["nodes".into()]).unwrap();
    assert_eq!(mb.get("alpha"), Some(Value::S64(1)));
    assert_eq!(mb.get("beta"), Some(Value::String("edge-1".into())));
    assert_eq!(mb.len(), 2);
}

/// Incremental sync via state-vector. Peer B catches up with peer
/// A's earlier snapshot; A then makes further edits; B fetches only
/// the delta since its state-vector.
#[test]
fn delta_since_state_vector_converges() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/topology");
    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("alpha", Value::S64(1)).unwrap();
    }
    let snapshot = a.export_state();

    let mut b = open(&pb, "docs/topology");
    b.apply_delta(&snapshot).expect("apply initial snapshot");
    let b_vv = b.state_vector();

    // A makes further writes.
    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("gamma", Value::Bool(true)).unwrap();
        m.delete("alpha").unwrap();
    }

    // B asks A for a delta since its state-vector, applies it.
    let delta = a.export_delta_since(&b_vv);
    let framed = FramedDelta::decode(&delta).expect("framed");
    assert_eq!(framed.provider_id, PROVIDER_ID);
    assert!(
        !framed.payload.is_empty(),
        "delta since older vv should not be empty"
    );

    b.apply_delta(&delta).expect("apply delta");

    let mb = b.open_map(vec!["nodes".into()]).unwrap();
    assert!(mb.get("alpha").is_none(), "alpha should be deleted on B");
    assert_eq!(mb.get("gamma"), Some(Value::Bool(true)));
}

/// Cross-provider deltas fail fast with `ProviderMismatch`, not with
/// garbage decoding. The synthetic non-loro frame simulates a peer
/// running a different backend.
#[test]
fn wrong_provider_delta_rejected() {
    let pb = LoroProvider::new();
    let mut b = open(&pb, "docs/topology");

    let bogus = FramedDelta::encode("yrs", b"whatever");
    let err = b
        .apply_delta(&bogus)
        .expect_err("cross-provider delta must be rejected");
    match err {
        CrdtError::ProviderMismatch { expected, observed } => {
            assert_eq!(expected, "loro");
            assert_eq!(observed, "yrs");
        }
        other => panic!("expected ProviderMismatch, got {other:?}"),
    }
}

/// Concurrent edits on both peers merge. This is what CRDTs are for
/// — no coordination, no last-write-wins hazard, both edits survive
/// the round-trip in both directions.
#[test]
fn concurrent_edits_converge() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/topology");
    let mut b = open(&pb, "docs/topology");

    // Seed B from A so both know about `nodes`.
    b.apply_delta(&a.export_state()).unwrap();

    // Concurrent edits — no communication between them yet.
    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("from-a", Value::S64(1)).unwrap();
    }
    {
        let mut mb = b.open_map(vec!["nodes".into()]).unwrap();
        mb.set("from-b", Value::S64(2)).unwrap();
    }

    // Bidirectional sync via mutual state-vector exchange.
    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    let a_to_b = a.export_delta_since(&b_vv);
    let b_to_a = b.export_delta_since(&a_vv);
    a.apply_delta(&b_to_a).unwrap();
    b.apply_delta(&a_to_b).unwrap();

    let ma = a.open_map(vec!["nodes".into()]).unwrap();
    let mb = b.open_map(vec!["nodes".into()]).unwrap();
    assert_eq!(ma.get("from-a"), Some(Value::S64(1)));
    assert_eq!(ma.get("from-b"), Some(Value::S64(2)));
    assert_eq!(mb.get("from-a"), Some(Value::S64(1)));
    assert_eq!(mb.get("from-b"), Some(Value::S64(2)));
}

/// Text CRDT convergence — the classic collaborative-editing case.
#[test]
fn text_concurrent_insert_converges() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/note");
    let mut b = open(&pb, "docs/note");

    // Both start with the same seed.
    {
        let mut ta = a.open_text(vec!["body".into()]).unwrap();
        ta.insert(0, "hello").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();

    // A appends, B prepends — concurrent.
    {
        let mut ta = a.open_text(vec!["body".into()]).unwrap();
        ta.insert(5, " world").unwrap();
    }
    {
        let mut tb = b.open_text(vec!["body".into()]).unwrap();
        tb.insert(0, "well, ").unwrap();
    }

    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let ta = a.open_text(vec!["body".into()]).unwrap();
    let tb = b.open_text(vec!["body".into()]).unwrap();
    // Loro's text CRDT converges deterministically; both peers
    // produce the same string. The specific interleaving is a
    // property of Loro (Rope-based CRDT), not of this crate.
    assert_eq!(ta.to_string(), tb.to_string());
    assert!(ta.to_string().contains("hello"));
    assert!(ta.to_string().contains("well"));
    assert!(ta.to_string().contains("world"));
}

/// Nested-container writes survive an export_state / apply_delta
/// hop — the receiving peer sees the same values at the same nested
/// paths without any provider-side coaxing.
#[test]
fn nested_container_writes_roundtrip() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/nested");
    {
        let mut inner = a.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        inner.set("count", Value::S64(3)).unwrap();
        inner.set("label", Value::String("hello".into())).unwrap();
    }
    {
        let mut deep = a
            .open_array(vec!["outer".into(), "deep".into(), "items".into()])
            .unwrap();
        deep.push(Value::S64(10)).unwrap();
        deep.push(Value::S64(20)).unwrap();
    }

    let mut b = open(&pb, "docs/nested");
    b.apply_delta(&a.export_state()).expect("apply snapshot");

    {
        let inner_b = b.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        assert_eq!(inner_b.get("count"), Some(Value::S64(3)));
        assert_eq!(inner_b.get("label"), Some(Value::String("hello".into())));
    }
    {
        let deep_b = b
            .open_array(vec!["outer".into(), "deep".into(), "items".into()])
            .unwrap();
        assert_eq!(deep_b.len(), 2);
        assert_eq!(deep_b.get(0), Some(Value::S64(10)));
        assert_eq!(deep_b.get(1), Some(Value::S64(20)));
    }
}

/// Movable-list item id survives a remote insert that shifts the
/// item's position. The id `insert` returns is Loro's native per-item
/// identity — a hex-encoded `Cursor` bound to the op-id of the
/// freshly inserted element — so a concurrent remote insert before
/// the item does not invalidate the id. A later `delete(id)` targets
/// the same item the caller minted the id for, not whatever happens
/// to be at the stale index.
///
/// The previous position-derived synthetic scheme was broken along
/// two axes and this test exercises both: (1) it stored `id →
/// last-known-index` in the adapter, and the adapter's lifetime is
/// scoped to the doc borrow, so the map didn't survive across the
/// natural open-mutate-drop usage pattern that appears above; (2)
/// even if the map had persisted, the stored `last-known-index` for
/// alpha would still say `0` after B's remote insert shifted alpha
/// to position 1, and the delete would remove B's freshly-inserted
/// zulu instead. The native cursor identity fixes both — the id is
/// self-contained and follows the item.
#[test]
fn movable_list_id_survives_remote_shift() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/roster");
    let mut b = open(&pb, "docs/roster");

    // A seeds 3 items and captures the id for the first one.
    let id_alpha = {
        let mut la = a.open_movable_list(vec!["items".into()]).unwrap();
        let id = la.insert(0, Value::String("alpha".into())).unwrap();
        la.insert(1, Value::String("beta".into())).unwrap();
        la.insert(2, Value::String("gamma".into())).unwrap();
        id
    };

    // Sync A → B so both peers know about the seed list.
    b.apply_delta(&a.export_state()).unwrap();

    // B inserts a new item at index 0 — this shifts A's "alpha"
    // from position 0 to position 1 once the delta arrives on A.
    {
        let mut lb = b.open_movable_list(vec!["items".into()]).unwrap();
        lb.insert(0, Value::String("zulu".into())).unwrap();
    }

    // Round-trip the shifting insert to A.
    let a_vv = a.state_vector();
    let delta_b_to_a = b.export_delta_since(&a_vv);
    a.apply_delta(&delta_b_to_a).unwrap();

    // A sees the shifted order: [zulu, alpha, beta, gamma].
    {
        let la = a.open_movable_list(vec!["items".into()]).unwrap();
        assert_eq!(la.len(), 4);
        assert_eq!(la.get(0), Some(Value::String("zulu".into())));
        assert_eq!(la.get(1), Some(Value::String("alpha".into())));
        assert_eq!(la.get(2), Some(Value::String("beta".into())));
        assert_eq!(la.get(3), Some(Value::String("gamma".into())));
    }

    // The load-bearing assertion: `id_alpha` still resolves to
    // "alpha", not to "zulu" — the native cursor followed the item
    // across the remote insert.
    {
        let mut la = a.open_movable_list(vec!["items".into()]).unwrap();
        la.delete(&id_alpha).unwrap();
    }

    // Sync A → B and check convergence: both peers see
    // [zulu, beta, gamma].
    let b_vv = b.state_vector();
    let delta_a_to_b = a.export_delta_since(&b_vv);
    b.apply_delta(&delta_a_to_b).unwrap();

    for (name, doc) in [("a", a.as_mut()), ("b", b.as_mut())] {
        let l = doc.open_movable_list(vec!["items".into()]).unwrap();
        assert_eq!(l.len(), 3, "{name} should have 3 items after delete");
        assert_eq!(l.get(0), Some(Value::String("zulu".into())), "{name}[0]");
        assert_eq!(l.get(1), Some(Value::String("beta".into())), "{name}[1]");
        assert_eq!(l.get(2), Some(Value::String("gamma".into())), "{name}[2]");
    }
}

/// Tree with concurrent moves — one of the harder CRDT convergence
/// scenarios, and Loro's headline strength. Both peers move the same
/// child under different parents; the tree CRDT resolves.
#[test]
fn tree_concurrent_moves_converge() {
    let pa = LoroProvider::new();
    let pb = LoroProvider::new();

    let mut a = open(&pa, "docs/hierarchy");
    // Seed structure on A: root → { left, right }, child under left.
    let (left, right, child) = {
        let mut ta = a.open_tree(vec!["h".into()]).unwrap();
        let root = ta.create_node(None).unwrap();
        let left = ta.create_node(Some(&root)).unwrap();
        let right = ta.create_node(Some(&root)).unwrap();
        let child = ta.create_node(Some(&left)).unwrap();
        (left, right, child)
    };

    let mut b = open(&pb, "docs/hierarchy");
    b.apply_delta(&a.export_state()).unwrap();

    // A moves the child under `right`, B moves it back under `left`.
    // Either resolution is valid convergence; the assertion is only
    // that both peers agree.
    {
        let mut ta = a.open_tree(vec!["h".into()]).unwrap();
        ta.move_node(&child, Some(&right)).unwrap();
    }
    {
        let mut tb = b.open_tree(vec!["h".into()]).unwrap();
        tb.move_node(&child, Some(&left)).unwrap();
    }

    // Mutual sync.
    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let ta = a.open_tree(vec!["h".into()]).unwrap();
    let tb = b.open_tree(vec!["h".into()]).unwrap();
    assert_eq!(ta.parent(&child), tb.parent(&child));
}
