//! Two-peer sync integration test for the yrs provider.
//!
//! Mirrors the same-named test file in `wasmos-crdt-loro-provider`
//! but exercises yrs's wire protocol. The provider-branded framing
//! contract has to give the same guarantees regardless of backend —
//! these tests hold both providers accountable to identical
//! consumer-visible behaviour.

use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Value};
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
fn snapshot_export_then_import_converges() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/topology");
    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("alpha", Value::S64(1)).unwrap();
        m.set("beta", Value::String("edge-1".into())).unwrap();
    }

    let snapshot = a.export_state();
    let framed = FramedDelta::decode(&snapshot).expect("framed");
    assert_eq!(framed.provider_id, PROVIDER_ID);

    let mut b = open(&pb, "docs/topology");
    b.apply_delta(&snapshot).expect("apply snapshot on B");

    let mb = b.open_map(vec!["nodes".into()]).unwrap();
    assert_eq!(mb.get("alpha"), Some(Value::S64(1)));
    assert_eq!(mb.get("beta"), Some(Value::String("edge-1".into())));
    assert_eq!(mb.len(), 2);
}

#[test]
fn delta_since_state_vector_converges() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/topology");
    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("alpha", Value::S64(1)).unwrap();
    }
    let snapshot = a.export_state();

    let mut b = open(&pb, "docs/topology");
    b.apply_delta(&snapshot).expect("apply initial snapshot");
    let b_vv = b.state_vector();

    {
        let mut m = a.open_map(vec!["nodes".into()]).unwrap();
        m.set("gamma", Value::Bool(true)).unwrap();
        m.delete("alpha").unwrap();
    }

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

#[test]
fn wrong_provider_delta_rejected() {
    let pb = YrsProvider::new();
    let mut b = open(&pb, "docs/topology");

    let bogus = FramedDelta::encode("loro", b"whatever");
    let err = b
        .apply_delta(&bogus)
        .expect_err("cross-provider delta must be rejected");
    match err {
        CrdtError::ProviderMismatch { expected, observed } => {
            assert_eq!(expected, "yrs");
            assert_eq!(observed, "loro");
        }
        other => panic!("expected ProviderMismatch, got {other:?}"),
    }
}

#[test]
fn concurrent_edits_converge() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/topology");
    let mut b = open(&pb, "docs/topology");

    b.apply_delta(&a.export_state()).unwrap();

    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("from-a", Value::S64(1)).unwrap();
    }
    {
        let mut mb = b.open_map(vec!["nodes".into()]).unwrap();
        mb.set("from-b", Value::S64(2)).unwrap();
    }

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

#[test]
fn text_concurrent_insert_converges() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/note");
    let mut b = open(&pb, "docs/note");

    {
        let mut ta = a.open_text(vec!["body".into()]).unwrap();
        ta.insert(0, "hello").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();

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
    assert_eq!(ta.to_string(), tb.to_string());
    assert!(ta.to_string().contains("hello"));
    assert!(ta.to_string().contains("well"));
    assert!(ta.to_string().contains("world"));
}

#[test]
fn set_add_and_remove_converge() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/members");
    let mut b = open(&pb, "docs/members");

    {
        let mut sa = a.open_set(vec!["team".into()]).unwrap();
        sa.add("alice").unwrap();
        sa.add("bob").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();

    // A adds carol; B removes alice.
    {
        let mut sa = a.open_set(vec!["team".into()]).unwrap();
        sa.add("carol").unwrap();
    }
    {
        let mut sb = b.open_set(vec!["team".into()]).unwrap();
        sb.remove("alice").unwrap();
    }

    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let sa = a.open_set(vec!["team".into()]).unwrap();
    let sb = b.open_set(vec!["team".into()]).unwrap();
    assert!(!sa.contains("alice"), "alice removed on A");
    assert!(!sb.contains("alice"), "alice removed on B");
    assert!(sa.contains("bob"));
    assert!(sb.contains("bob"));
    assert!(sa.contains("carol"));
    assert!(sb.contains("carol"));
}

#[test]
fn nested_container_writes_roundtrip() {
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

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

#[test]
fn counter_snapshot_import_reads_same_value() {
    // Simple single-writer case: A increments, snapshots, B applies
    // the snapshot and sees the same total.
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/tally");
    {
        let mut c = a.open_counter(vec!["hits".into()]).unwrap();
        c.increment(7).unwrap();
        c.increment(3).unwrap();
        assert_eq!(c.value(), 10);
    }

    let snapshot = a.export_state();
    let mut b = open(&pb, "docs/tally");
    b.apply_delta(&snapshot).expect("apply snapshot on B");

    let cb = b.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(cb.value(), 10);
}

#[test]
fn counter_concurrent_increments_converge_to_sum() {
    // Core PN-counter property: concurrent additions from two peers
    // MUST converge to the exact arithmetic sum after bidirectional
    // sync. This is mathematical, not "eventual" — each peer only
    // writes its own `pos:<self>` key so there are no LWW conflicts.
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/tally");
    let mut b = open(&pb, "docs/tally");
    // Sync the shared root container first so both peers agree on
    // the counter's identity before diverging.
    b.apply_delta(&a.export_state()).unwrap();

    {
        let mut ca = a.open_counter(vec!["hits".into()]).unwrap();
        ca.increment(3).unwrap();
    }
    {
        let mut cb = b.open_counter(vec!["hits".into()]).unwrap();
        cb.increment(5).unwrap();
    }

    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let ca = a.open_counter(vec!["hits".into()]).unwrap();
    let cb = b.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(ca.value(), 8);
    assert_eq!(cb.value(), 8);
}

#[test]
fn counter_concurrent_increment_and_decrement_converge() {
    // A increments by 5, B decrements by 2 concurrently — the PN
    // shape makes pos and neg independent per-peer accumulators, so
    // the result is deterministically +3 on both sides after sync.
    let pa = YrsProvider::new();
    let pb = YrsProvider::new();

    let mut a = open(&pa, "docs/tally");
    let mut b = open(&pb, "docs/tally");
    b.apply_delta(&a.export_state()).unwrap();

    {
        let mut ca = a.open_counter(vec!["hits".into()]).unwrap();
        ca.increment(5).unwrap();
    }
    {
        let mut cb = b.open_counter(vec!["hits".into()]).unwrap();
        cb.decrement(2).unwrap();
    }

    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let ca = a.open_counter(vec!["hits".into()]).unwrap();
    let cb = b.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(ca.value(), 3);
    assert_eq!(cb.value(), 3);
}

#[test]
fn counter_starts_at_zero_and_single_decrement_goes_negative() {
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/tally");
    let mut c = d.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(c.value(), 0);
    c.decrement(4).unwrap();
    assert_eq!(c.value(), -4);
}

#[test]
fn awareness_local_state_roundtrips() {
    // Awareness is not part of `apply-delta`; this test asserts the
    // local state round-trips through set/get with base64-encoded
    // binary payloads.
    let p = YrsProvider::new();
    let mut d = open(&p, "docs/topology");

    // Capture peer-id before opening the awareness handle so the
    // subsequent mutable borrow doesn't conflict.
    let our_peer = d.peer_id().to_vec();
    {
        let mut a = d.open_awareness().unwrap();
        a.set_local("cursor", b"\x00\xffPOSITION").unwrap();
        a.set_local("name", b"alice").unwrap();
    }

    let a2 = d.open_awareness().unwrap();
    assert_eq!(
        a2.get(&our_peer, "cursor"),
        Some(b"\x00\xffPOSITION".to_vec())
    );
    assert_eq!(a2.get(&our_peer, "name"), Some(b"alice".to_vec()));
    let mut keys = a2.keys(&our_peer);
    keys.sort();
    assert_eq!(keys, vec!["cursor".to_string(), "name".to_string()]);
}
