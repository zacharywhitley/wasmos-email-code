//! End-to-end resolver tests with real providers.
//!
//! Wires `wasmos-crdt-loro-provider` and `wasmos-crdt-yrs-provider`
//! into a [`CrdtRegistry`] and asserts every documented pick shape
//! from design §11:
//!
//! - both providers cover the baseline → rank wins,
//! - both cover counter (loro native, yrs via a PN-counter on YMap) →
//!   rank still picks Loro but with a `ChosenByRank` reason,
//! - only Loro covers tree / movable-list,
//! - only yrs covers awareness,
//! - a request mixing "tree" and "awareness" resolves against
//!   neither and produces a per-provider rejection reason.

use std::sync::Arc;

use wasmos_crdt_provider::{CrdtProvider, SubCap};
use wasmos_crdt_registry::{CrdtRegistry, OpenError, PickReason, RankHint};
use wasmos_crdt_types::{DocConfig, Value};

use wasmos_crdt_loro_provider::{LoroProvider, PROVIDER_ID as LORO};
use wasmos_crdt_yrs_provider::{YrsProvider, PROVIDER_ID as YRS};

fn registry() -> CrdtRegistry {
    let mut reg = CrdtRegistry::new();
    let loro: Arc<dyn CrdtProvider> = Arc::new(LoroProvider::new());
    let yrs: Arc<dyn CrdtProvider> = Arc::new(YrsProvider::new());
    reg.register(loro, RankHint::Prefer);
    reg.register(yrs, RankHint::Neutral);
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
            assert_eq!(others, vec![YRS.to_string()]);
        }
        PickReason::UniqueMatch => panic!("expected ChosenByRank, got UniqueMatch"),
    }
}

#[test]
fn counter_request_prefers_loro_over_yrs() {
    // Both providers cover counter now (loro native f64; yrs via a
    // PN-counter on YMap). Rank still puts Loro first, but the
    // reason changes from `UniqueMatch` to `ChosenByRank` because
    // yrs also qualifies.
    let reg = registry();
    let pick = reg.pick(&[SubCap::Doc, SubCap::Counter]).unwrap();
    assert_eq!(pick.provider_id, LORO);
    match pick.reason {
        PickReason::ChosenByRank { rank, others } => {
            assert_eq!(rank, RankHint::Prefer);
            assert_eq!(others, vec![YRS.to_string()]);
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
    // With yrs now covering counter, the previous
    // counter + awareness combination resolves to yrs. Tree is
    // still loro-only and awareness is still yrs-only, so
    // tree + awareness stays impossible for the current provider
    // matrix — the shape the wasmos-graph explanation surface
    // needs to keep exercising.
    let reg = registry();
    let err = reg
        .pick(&[SubCap::Doc, SubCap::Tree, SubCap::Awareness])
        .expect_err("no provider covers both");
    assert_eq!(err.considered.len(), 2);
    let by_id: std::collections::HashMap<_, _> = err
        .considered
        .iter()
        .map(|r| (r.provider_id.as_str(), r.missing))
        .collect();
    assert_eq!(by_id[LORO], SubCap::Awareness);
    assert_eq!(by_id[YRS], SubCap::Tree);
    // The full explanation string is what wasmos-graph will surface;
    // sanity-check it names both providers and both missing caps.
    let msg = err.explain();
    assert!(msg.contains(LORO));
    assert!(msg.contains(YRS));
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
    // Baseline caps are covered by both providers, but pinning yrs
    // must beat Loro's Prefer rank.
    let cfg = DocConfig {
        document_id: "d".into(),
        provider_id: Some(YRS.to_string()),
        peer_id: None,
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
