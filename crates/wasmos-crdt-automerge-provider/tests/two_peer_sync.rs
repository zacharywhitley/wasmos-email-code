//! Two-peer sync integration test for the Automerge provider.
//!
//! Mirrors the same-named test file in the Loro and yrs providers but
//! exercises Automerge's wire protocol. The provider-branded framing
//! contract has to give the same consumer-visible guarantees
//! regardless of backend — these tests hold every provider
//! accountable to identical convergence behaviour.
//!
//! The extra `counter_concurrent_increments_sum` test is
//! Automerge-specific: this is the provider whose counter is the
//! headline feature.

use wasmos_crdt_automerge_provider::{AutomergeProvider, PROVIDER_ID};
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Value};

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

/// A → B one-shot state transfer. Peer A writes a few map entries,
/// exports a snapshot, peer B imports it and observes the same
/// values.
#[test]
fn snapshot_export_then_import_converges() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();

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
/// the delta since its state-vector (Automerge heads).
#[test]
fn delta_since_state_vector_converges() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();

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
        "delta since older heads should not be empty"
    );

    b.apply_delta(&delta).expect("apply delta");

    let mb = b.open_map(vec!["nodes".into()]).unwrap();
    assert!(mb.get("alpha").is_none(), "alpha should be deleted on B");
    assert_eq!(mb.get("gamma"), Some(Value::Bool(true)));
}

/// Cross-provider deltas fail fast with `ProviderMismatch`, not with
/// garbage decoding. The synthetic `loro`-framed input simulates a
/// peer running a different backend.
#[test]
fn wrong_provider_delta_rejected() {
    let pb = AutomergeProvider::new();
    let mut b = open(&pb, "docs/topology");

    let bogus = FramedDelta::encode("loro", b"whatever");
    let err = b
        .apply_delta(&bogus)
        .expect_err("cross-provider delta must be rejected");
    match err {
        CrdtError::ProviderMismatch { expected, observed } => {
            assert_eq!(expected, "automerge");
            assert_eq!(observed, "loro");
        }
        other => panic!("expected ProviderMismatch, got {other:?}"),
    }
}

/// Concurrent edits on both peers merge. This is what CRDTs are for
/// — no coordination, no last-write-wins hazard, both edits survive
/// the round-trip in both directions.
#[test]
fn concurrent_edits_converge() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();

    let mut a = open(&pa, "docs/topology");
    let mut b = open(&pb, "docs/topology");

    // Seed A with the map object, then sync to B — Automerge
    // materialises root-slot objects as their own ops, so both peers
    // must observe the *same* map ExId before diverging or their
    // "nodes" writes will land in two concurrently-created maps
    // (one of which loses on the eventual merge). Loro/yrs address
    // root containers by name globally, so their equivalent tests do
    // not need this seeding step.
    {
        let mut ma = a.open_map(vec!["nodes".into()]).unwrap();
        ma.set("_seed", Value::Null).unwrap();
    }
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
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();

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
    // Automerge's text CRDT converges deterministically; both peers
    // produce the same string. The specific interleaving is a
    // property of Automerge, not of this crate.
    assert_eq!(ta.to_string(), tb.to_string());
    assert!(ta.to_string().contains("hello"));
    assert!(ta.to_string().contains("well"));
    assert!(ta.to_string().contains("world"));
}

/// Counter concurrent-increment convergence — this is the
/// Automerge-specific test. Loro's counter is `f64`-based and this
/// provider's is integer-native; add-commutativity of concurrent
/// increments is the CRDT-shaped invariant we assert here.
#[test]
fn counter_concurrent_increments_sum() {
    let pa = AutomergeProvider::new();
    let pb = AutomergeProvider::new();

    let mut a = open(&pa, "docs/hits");
    let mut b = open(&pb, "docs/hits");

    // Seed the counter on A, sync to B so both agree it exists.
    {
        let mut ca = a.open_counter(vec!["visits".into()]).unwrap();
        ca.increment(100).unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();

    // Concurrent increments: A adds 7, B adds 3 (and decrements 2).
    {
        let mut ca = a.open_counter(vec!["visits".into()]).unwrap();
        ca.increment(7).unwrap();
    }
    {
        let mut cb = b.open_counter(vec!["visits".into()]).unwrap();
        cb.increment(3).unwrap();
        cb.decrement(2).unwrap();
    }

    // Bidirectional sync.
    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv)).unwrap();
    b.apply_delta(&a.export_delta_since(&b_vv)).unwrap();

    let ca = a.open_counter(vec!["visits".into()]).unwrap();
    let cb = b.open_counter(vec!["visits".into()]).unwrap();
    // 100 (initial) + 7 (A) + 3 (B) − 2 (B) = 108, from either side.
    assert_eq!(ca.value(), 108);
    assert_eq!(cb.value(), 108);
}
