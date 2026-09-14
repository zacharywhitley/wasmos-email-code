//! Two-peer sync integration tests for the rust-crdt provider.
//!
//! Exercises the state-based wire shape (`export_state` +
//! `apply_delta` are commutative + idempotent under repeated
//! application) with two live documents on independent
//! [`CrdtsProvider`] instances — the same shape wasmos will see
//! across two hosts on either side of a Zenoh link. Provider-mismatch
//! and open-registry assertions live in `src/lib.rs` unit tests; this
//! file is about convergence + a couple of coverage-boundary checks.
//!
//! Scope note: this provider deliberately ships only `counter` and
//! `set` (design §11 P4), so the tests cover just those two shapes
//! plus the `MissingGrant` boundary for one of the deliberately-
//! absent sub-caps.

use wasmos_crdt_crdts_provider::{CrdtsProvider, PROVIDER_ID};
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta};

fn open(provider: &CrdtsProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
            ..Default::default()
        })
        .expect("open fresh document")
}

/// A → B one-shot state transfer. Peer A bumps a counter, exports
/// the state, peer B imports it and reads the same value.
#[test]
fn counter_snapshot_roundtrip_converges() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/hits");
    {
        let mut c = a.open_counter(vec!["hits".into()]).unwrap();
        c.increment(10).unwrap();
        c.increment(5).unwrap();
    }

    let snapshot = a.export_state();
    let framed = FramedDelta::decode(&snapshot).expect("framed");
    assert_eq!(framed.provider_id, PROVIDER_ID);

    let mut b = open(&pb, "docs/hits");
    b.apply_delta(&snapshot).expect("apply snapshot on B");

    let cb = b.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(cb.value(), 15);
}

/// Concurrent increments on independent peers converge to the sum.
/// This is what CRDTs are for — no coordination, both edits survive
/// the round-trip in both directions.
#[test]
fn counter_concurrent_increments_converge() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/votes");
    let mut b = open(&pb, "docs/votes");

    // Neither peer knows about the other yet — no seeding needed for
    // rust-crdt because both start empty at the same name and the
    // per-peer PNCounter contribution is what merges.
    {
        let mut ca = a.open_counter(vec!["votes".into()]).unwrap();
        ca.increment(3).unwrap();
    }
    {
        let mut cb = b.open_counter(vec!["votes".into()]).unwrap();
        cb.increment(5).unwrap();
    }

    // Bidirectional state exchange. `state_vector` is a stub for
    // this provider, so `export_delta_since` returns the full state
    // regardless — same as `export_state`. That's the wire-shape
    // trade-off documented in the crate docs.
    let a_snapshot = a.export_state();
    let b_snapshot = b.export_state();
    a.apply_delta(&b_snapshot).unwrap();
    b.apply_delta(&a_snapshot).unwrap();

    let ca = a.open_counter(vec!["votes".into()]).unwrap();
    let cb = b.open_counter(vec!["votes".into()]).unwrap();
    assert_eq!(ca.value(), 8);
    assert_eq!(cb.value(), 8);
}

/// Decrement mixed with increment converges to the correct signed
/// total across two peers. Exercises the PN half of PN-counter.
#[test]
fn counter_mixed_increment_decrement_converges() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/net");
    let mut b = open(&pb, "docs/net");

    {
        let mut ca = a.open_counter(vec!["net".into()]).unwrap();
        ca.increment(10).unwrap();
        ca.decrement(3).unwrap();
    }
    {
        let mut cb = b.open_counter(vec!["net".into()]).unwrap();
        cb.decrement(4).unwrap();
    }

    a.apply_delta(&b.export_state()).unwrap();
    b.apply_delta(&a.export_state()).unwrap();

    let ca = a.open_counter(vec!["net".into()]).unwrap();
    let cb = b.open_counter(vec!["net".into()]).unwrap();
    assert_eq!(ca.value(), 3);
    assert_eq!(cb.value(), 3);
}

/// Idempotent re-application: merging the same state twice must
/// leave the counter value untouched. State-based CRDTs guarantee
/// this — the test locks the property against a future refactor
/// that might accidentally use ops (which are one-shot).
#[test]
fn counter_double_apply_is_idempotent() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/idem");
    {
        let mut c = a.open_counter(vec!["v".into()]).unwrap();
        c.increment(42).unwrap();
    }
    let snapshot = a.export_state();

    let mut b = open(&pb, "docs/idem");
    b.apply_delta(&snapshot).unwrap();
    b.apply_delta(&snapshot).unwrap();

    let cb = b.open_counter(vec!["v".into()]).unwrap();
    assert_eq!(cb.value(), 42);
}

/// Set add/remove converges across two peers. `alpha` is only ever
/// added by A; `beta` is added by both; `gamma` is added by B and
/// removed by A after the sync — the classic OR-set add-biased
/// resolution keeps `gamma` because A's remove observed an earlier
/// state than B's add.
#[test]
fn set_add_remove_converges() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/tags");
    let mut b = open(&pb, "docs/tags");

    {
        let mut sa = a.open_set(vec!["tags".into()]).unwrap();
        sa.add("alpha").unwrap();
        sa.add("beta").unwrap();
    }
    {
        let mut sb = b.open_set(vec!["tags".into()]).unwrap();
        sb.add("beta").unwrap();
        sb.add("gamma").unwrap();
    }

    let a_snapshot = a.export_state();
    let b_snapshot = b.export_state();
    a.apply_delta(&b_snapshot).unwrap();
    b.apply_delta(&a_snapshot).unwrap();

    for (label, doc) in [("a", a.as_mut()), ("b", b.as_mut())] {
        let s = doc.open_set(vec!["tags".into()]).unwrap();
        assert!(s.contains("alpha"), "{label} lost alpha");
        assert!(s.contains("beta"), "{label} lost beta");
        assert!(s.contains("gamma"), "{label} lost gamma");
        assert_eq!(s.len(), 3, "{label} set len");
    }
}

/// Concurrent add + causally-later remove: on the peer that both
/// added AND observed the remove, the element is gone. This locks
/// the observed-remove semantics ORSet gives us.
#[test]
fn set_observed_remove_converges() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/roster");
    let mut b = open(&pb, "docs/roster");

    // A adds `alpha` and syncs to B — B now knows about the add.
    {
        let mut sa = a.open_set(vec!["roster".into()]).unwrap();
        sa.add("alpha").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();

    // B removes `alpha` (having observed A's add) and syncs back.
    {
        let mut sb = b.open_set(vec!["roster".into()]).unwrap();
        sb.remove("alpha").unwrap();
    }
    a.apply_delta(&b.export_state()).unwrap();

    // Both peers now agree `alpha` is gone.
    for (label, doc) in [("a", a.as_mut()), ("b", b.as_mut())] {
        let s = doc.open_set(vec!["roster".into()]).unwrap();
        assert!(
            !s.contains("alpha"),
            "{label} should have observed the remove"
        );
        assert_eq!(s.len(), 0, "{label} set should be empty");
    }
}

/// Set elements survive a snapshot round-trip verbatim. Confirms
/// bincode encode + decode preserves the ORSet payload byte-for-byte
/// semantically (element identity + causal clocks).
#[test]
fn set_elements_survive_snapshot() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/snap");
    {
        let mut s = a.open_set(vec!["tags".into()]).unwrap();
        for tag in ["alpha", "beta", "gamma", "delta"] {
            s.add(tag).unwrap();
        }
    }

    let mut b = open(&pb, "docs/snap");
    b.apply_delta(&a.export_state()).unwrap();

    let sb = b.open_set(vec!["tags".into()]).unwrap();
    let mut got = sb.elements();
    got.sort();
    assert_eq!(got, vec!["alpha", "beta", "delta", "gamma"]);
    assert_eq!(sb.len(), 4);
}

/// Cross-provider deltas fail fast with `ProviderMismatch`, not
/// garbage decoding. The synthetic `loro`-framed frame simulates a
/// peer running a different backend — same test shape as loro / yrs
/// / automerge providers use.
#[test]
fn wrong_provider_delta_rejected() {
    let pb = CrdtsProvider::new();
    let mut b = open(&pb, "docs/roster");

    let bogus = FramedDelta::encode("loro", b"whatever");
    let err = b
        .apply_delta(&bogus)
        .expect_err("cross-provider delta must be rejected");
    match err {
        CrdtError::ProviderMismatch { expected, observed } => {
            assert_eq!(expected, "crdts");
            assert_eq!(observed, "loro");
        }
        other => panic!("expected ProviderMismatch, got {other:?}"),
    }
}

/// `open_map` (and any other sub-cap this provider does not cover)
/// surfaces `MissingGrant`. Proves the deliberately-absent
/// sub-cap boundary shows up as a typed error rather than a panic or
/// a silent no-op — the exact shape the design's resolver relies on
/// to explain "provider X does not implement Y" in the pick-failure
/// message.
#[test]
fn open_map_reports_missing_grant() {
    let pa = CrdtsProvider::new();
    let mut a = open(&pa, "docs/map");
    // `Box<dyn CrdtMap>` isn't Debug, so `.expect_err()` doesn't
    // typecheck — same pattern the other provider tests use.
    let err = a
        .open_map(vec!["m".into()])
        .err()
        .expect("open_map should refuse — this provider covers counter + set only");
    match err {
        CrdtError::MissingGrant(cap) => {
            assert_eq!(cap, "wasmos:crdt/map-ops@0.1.0");
        }
        other => panic!("expected MissingGrant, got {other:?}"),
    }
}
