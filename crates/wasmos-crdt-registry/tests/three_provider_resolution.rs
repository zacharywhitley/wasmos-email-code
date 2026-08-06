//! End-to-end resolver tests with all three real providers.
//!
//! Wires `wasmos-crdt-loro-provider`, `wasmos-crdt-yrs-provider`, and
//! `wasmos-crdt-crdts-provider` into a [`CrdtRegistry`] and asserts
//! every documented pick shape from design §11:
//!
//! - baseline (doc + map + text) — only Loro and yrs qualify; rank
//!   wins.
//! - counter / set — all three providers qualify; rank still picks
//!   Loro but `others` now names both yrs and crdts.
//! - only Loro covers tree / movable-list.
//! - only yrs covers awareness.
//! - a request mixing "tree" and "awareness" resolves against
//!   nobody and produces a per-provider rejection reason.
//! - pinning crdts bypasses rank on the sub-cap subset it covers.

use std::sync::Arc;

use wasmos_crdt_provider::{CrdtProvider, SubCap};
use wasmos_crdt_registry::{CrdtRegistry, OpenError, PickReason, RankHint};
use wasmos_crdt_types::{DocConfig, Value};

use wasmos_crdt_crdts_provider::{CrdtsProvider, PROVIDER_ID as CRDTS};
use wasmos_crdt_loro_provider::{LoroProvider, PROVIDER_ID as LORO};
use wasmos_crdt_yrs_provider::{YrsProvider, PROVIDER_ID as YRS};

fn registry() -> CrdtRegistry {
    let mut reg = CrdtRegistry::new();
    let loro: Arc<dyn CrdtProvider> = Arc::new(LoroProvider::new());
    let yrs: Arc<dyn CrdtProvider> = Arc::new(YrsProvider::new());
    let crdts: Arc<dyn CrdtProvider> = Arc::new(CrdtsProvider::new());
    reg.register(loro, RankHint::Prefer);
    reg.register(yrs, RankHint::Neutral);
    // crdts joins as `Fallback` — matches the design §11 P4 language
    // that this provider "may never ship if no consumer materialises".
    // Loro and yrs both cover the counter / set overlap crdts serves,
    // so `Fallback` keeps the rank-tie outcomes stable: crdts only
    // wins when it is either the sole covering provider (which never
    // happens on the current matrix) or the caller pins it explicitly.
    reg.register(crdts, RankHint::Fallback);
    reg
}

#[test]
fn baseline_request_prefers_loro() {
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Map, SubCap::Text]).unwrap();
    assert_eq!(pick.provider_id, LORO);
    match pick.reason {
        PickReason::ChosenByRank { rank, others } => {
            assert_eq!(rank, RankHint::Prefer);
            // crdts does not cover Map or Text, so it never enters
            // the qualifying set and `others` stays yrs-only.
            assert_eq!(others, vec![YRS.to_string()]);
        }
        PickReason::UniqueMatch => panic!("expected ChosenByRank, got UniqueMatch"),
    }
}

#[test]
fn counter_request_prefers_loro_over_yrs_and_crdts() {
    // All three providers now cover counter (loro native f64; yrs via
    // a PN-counter on YMap; crdts native PNCounter). Rank still puts
    // Loro first, and `others` lists yrs before crdts because
    // Neutral outranks Fallback.
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Counter]).unwrap();
    assert_eq!(pick.provider_id, LORO);
    match pick.reason {
        PickReason::ChosenByRank { rank, others } => {
            assert_eq!(rank, RankHint::Prefer);
            assert_eq!(others, vec![YRS.to_string(), CRDTS.to_string()]);
        }
        PickReason::UniqueMatch => panic!("expected ChosenByRank, got UniqueMatch"),
    }
}

#[test]
fn set_request_prefers_loro_with_two_other_qualifying_providers() {
    // All three providers cover set: loro native SetHandler, yrs
    // via a YMap-key-per-element sentinel, crdts via Orswot.
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Set]).unwrap();
    assert_eq!(pick.provider_id, LORO);
    match pick.reason {
        PickReason::ChosenByRank { rank, others } => {
            assert_eq!(rank, RankHint::Prefer);
            assert_eq!(others, vec![YRS.to_string(), CRDTS.to_string()]);
        }
        PickReason::UniqueMatch => panic!("expected ChosenByRank, got UniqueMatch"),
    }
}

#[test]
fn awareness_request_picks_yrs_uniquely() {
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Awareness]).unwrap();
    assert_eq!(pick.provider_id, YRS);
    assert!(matches!(pick.reason, PickReason::UniqueMatch));
}

#[test]
fn tree_request_picks_loro_uniquely() {
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Tree]).unwrap();
    assert_eq!(pick.provider_id, LORO);
    assert!(matches!(pick.reason, PickReason::UniqueMatch));
}

#[test]
fn tree_plus_awareness_finds_nobody_with_specific_missing_caps() {
    // Tree is Loro-only, awareness is yrs-only, crdts covers neither
    // — so the tree + awareness closure stays impossible for the
    // current provider matrix. This is the shape the wasmos-graph
    // explanation surface needs to keep exercising.
    let reg = registry();
    let err = reg
        .pick(&[SubCap::Doc, SubCap::Tree, SubCap::Awareness])
        .expect_err("no provider covers both");
    assert_eq!(err.considered.len(), 3);
    let by_id: std::collections::HashMap<_, _> = err
        .considered
        .iter()
        .map(|r| (r.provider_id.as_str(), r.missing))
        .collect();
    // Loro covers Tree but not Awareness; yrs covers Awareness but
    // not Tree; crdts covers neither and the resolver reports the
    // first uncovered sub-cap in request order (Tree).
    assert_eq!(by_id[LORO], SubCap::Awareness);
    assert_eq!(by_id[YRS], SubCap::Tree);
    assert_eq!(by_id[CRDTS], SubCap::Tree);
    // The full explanation string is what wasmos-graph will surface;
    // sanity-check it names every provider and both missing caps.
    let msg = err.explain();
    assert!(msg.contains(LORO));
    assert!(msg.contains(YRS));
    assert!(msg.contains(CRDTS));
    assert!(msg.contains(SubCap::Tree.qualified().as_str()));
    assert!(msg.contains(SubCap::Awareness.qualified().as_str()));
}

/// End-to-end: `open` picks a provider for the requested closure and
/// hands back a real, mutable document.
#[test]
fn open_writes_to_the_picked_provider() {
    let reg = registry();
    let cfg = DocConfig {
        document_id: "docs/topology".into(),
        ..Default::default()
    };
    let mut doc = reg
        .open(cfg, &[SubCap::Doc, SubCap::Awareness])
        .expect("yrs covers this");
    assert_eq!(doc.provider_id(), YRS);

    let mut m = doc.open_map(vec!["nodes".into()]).unwrap();
    m.set("alpha", Value::S64(1)).unwrap();
    assert_eq!(m.get("alpha"), Some(Value::S64(1)));
}

#[test]
fn open_with_pinned_provider_bypasses_rank() {
    let reg = registry();
    // Baseline caps are covered by both loro and yrs, but pinning yrs
    // must beat Loro's Prefer rank.
    let cfg = DocConfig {
        document_id: "d".into(),
        provider_id: Some(YRS.to_string()),
        peer_id: None,
        ..Default::default()
    };
    let doc = reg
        .open(cfg, &[SubCap::Doc, SubCap::Map])
        .expect("yrs covers doc+map");
    assert_eq!(doc.provider_id(), YRS);
}

#[test]
fn open_with_pinned_provider_missing_sub_cap_errors() {
    let reg = registry();
    let cfg = DocConfig {
        document_id: "d".into(),
        provider_id: Some(YRS.to_string()),
        peer_id: None,
        ..Default::default()
    };
    // Pinned yrs cannot serve tree — must fail before provider.open.
    // (Counter used to be the canonical example here; now that yrs
    // covers it via a PN-counter on YMap, tree is the remaining
    // uncovered example on this provider.)
    let err = reg
        .open(cfg, &[SubCap::Doc, SubCap::Tree])
        .err()
        .expect("pinned but missing");
    match err {
        OpenError::PinnedProviderMissesSubCap { pinned, missing } => {
            assert_eq!(pinned, YRS);
            assert_eq!(missing, SubCap::Tree);
        }
        other => panic!("expected PinnedProviderMissesSubCap, got {other:?}"),
    }
}

#[test]
fn pinning_crdts_bypasses_rank_for_counter_and_set() {
    // Loro would win the rank tie for a counter + set request, but
    // pinning crdts must take precedence and hand back a crdts
    // document — proof that `Fallback` rank has no bearing on the
    // pinned path.
    let reg = registry();
    let cfg = DocConfig {
        document_id: "d".into(),
        provider_id: Some(CRDTS.to_string()),
        peer_id: None,
        ..Default::default()
    };
    let doc = reg
        .open(cfg, &[SubCap::Doc, SubCap::Counter, SubCap::Set])
        .expect("crdts covers doc+counter+set");
    assert_eq!(doc.provider_id(), CRDTS);
}

#[test]
fn counter_only_pick_with_crdts_pinned_uses_crdts() {
    // The rank ordering (Prefer > Neutral > Fallback) would otherwise
    // pick Loro; pinning crdts must override that even when every
    // registered provider covers the requested closure.
    let reg = registry();
    let cfg = DocConfig {
        document_id: "d".into(),
        provider_id: Some(CRDTS.to_string()),
        peer_id: None,
        ..Default::default()
    };
    let doc = reg
        .open(cfg, &[SubCap::Doc, SubCap::Counter])
        .expect("crdts covers doc+counter");
    assert_eq!(doc.provider_id(), CRDTS);
}
