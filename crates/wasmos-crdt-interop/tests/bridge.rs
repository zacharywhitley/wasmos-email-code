//! Integration tests for [`ValueBridge`] against every real backend.
//!
//! The bridge only touches the [`CrdtDocument`] trait surface, so we
//! exercise every meaningful (source, target) pair here rather than
//! stubbing the traits — that shape confirms the trait-only bridge
//! actually works across the four backends' different internal
//! shapes (loro's typed containers, yrs's PN-counter-on-Map, and
//! rust-crdt's separate primitive maps).

use wasmos_crdt_automerge_provider::{AutomergeProvider, PROVIDER_ID as AUTOMERGE_ID};
use wasmos_crdt_crdts_provider::{CrdtsProvider, PROVIDER_ID as CRDTS_ID};
use wasmos_crdt_interop::{BridgeRoot, CrdtInterop, ValueBridge};
use wasmos_crdt_loro_provider::{LoroProvider, PROVIDER_ID as LORO_ID};
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::{ContainerKind, DocConfig, Value};
use wasmos_crdt_yrs_provider::{YrsProvider, PROVIDER_ID as YRS_ID};

fn open_loro(document_id: &str) -> Box<dyn CrdtDocument> {
    LoroProvider::new()
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(LORO_ID.into()),
            ..Default::default()
        })
        .expect("loro open")
}

fn open_yrs(document_id: &str) -> Box<dyn CrdtDocument> {
    YrsProvider::new()
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(YRS_ID.into()),
            ..Default::default()
        })
        .expect("yrs open")
}

fn open_automerge(document_id: &str) -> Box<dyn CrdtDocument> {
    AutomergeProvider::new()
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(AUTOMERGE_ID.into()),
            ..Default::default()
        })
        .expect("automerge open")
}

fn open_crdts(document_id: &str) -> Box<dyn CrdtDocument> {
    CrdtsProvider::new()
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(CRDTS_ID.into()),
            ..Default::default()
        })
        .expect("crdts open")
}

/// Populate a Loro doc with a small map + text, bridge to yrs, and
/// prove the target reads back the same content through its own
/// container adapters.
#[test]
fn loro_to_yrs_bridges_map_and_text() {
    let mut src = open_loro("d");
    {
        let mut m = src.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(42)).unwrap();
        m.set("bob", Value::String("hi".into())).unwrap();
    }
    {
        let mut t = src.open_text(vec!["title".into()]).unwrap();
        t.insert(0, "hello, world").unwrap();
    }

    let mut tgt = open_yrs("d");
    let report = ValueBridge::new()
        .bridge(
            &mut *src,
            &mut *tgt,
            &[
                BridgeRoot::new(vec!["users".into()], ContainerKind::Map),
                BridgeRoot::new(vec!["title".into()], ContainerKind::Text),
            ],
        )
        .expect("bridge succeeds");

    assert_eq!(report.maps, 1);
    assert_eq!(report.texts, 1);
    assert!(report.is_clean(), "report should have no skips: {report:?}");

    {
        let m = tgt.open_map(vec!["users".into()]).unwrap();
        assert_eq!(m.get("alice"), Some(Value::S64(42)));
        assert_eq!(m.get("bob"), Some(Value::String("hi".into())));
        assert_eq!(m.len(), 2);
    }
    let t = tgt.open_text(vec!["title".into()]).unwrap();
    assert_eq!(t.to_string(), "hello, world");
}

/// Populate a yrs doc with a counter + set, bridge to loro, and
/// prove the target's counter shows the same net total and the set
/// carries the same elements. yrs's counter is a PN-counter on a
/// YMap and loro's counter is a first-class LoroCounter; the bridge
/// only sees the [`CrdtCounter::value`] scalar on either side, so
/// the two backing shapes don't leak into the report.
#[test]
fn yrs_to_loro_bridges_counter_and_set() {
    let mut src = open_yrs("d");
    {
        let mut c = src.open_counter(vec!["votes".into()]).unwrap();
        c.increment(5).unwrap();
        c.increment(3).unwrap();
        c.decrement(1).unwrap();
    }
    {
        let mut s = src.open_set(vec!["tags".into()]).unwrap();
        s.add("alpha").unwrap();
        s.add("beta").unwrap();
    }

    let mut tgt = open_loro("d");
    let report = ValueBridge::new()
        .bridge(
            &mut *src,
            &mut *tgt,
            &[
                BridgeRoot::new(vec!["votes".into()], ContainerKind::Counter),
                BridgeRoot::new(vec!["tags".into()], ContainerKind::Set),
            ],
        )
        .expect("bridge succeeds");

    assert_eq!(report.counters, 1);
    assert_eq!(report.sets, 1);
    assert!(report.is_clean(), "report should have no skips: {report:?}");

    {
        let c = tgt.open_counter(vec!["votes".into()]).unwrap();
        assert_eq!(c.value(), 7);
    }
    let s = tgt.open_set(vec!["tags".into()]).unwrap();
    assert!(s.contains("alpha"));
    assert!(s.contains("beta"));
    assert_eq!(s.len(), 2);
}

/// Automerge covers doc + map + array + text + counter; rust-crdt
/// covers doc + counter + set. A bridge that names both a counter
/// (both sides implement it) and a map (only source implements it)
/// yields one successful counter and one map skip.
#[test]
fn automerge_to_crdts_bridges_counter_only() {
    let mut src = open_automerge("d");
    {
        let mut c = src.open_counter(vec!["hits".into()]).unwrap();
        c.increment(11).unwrap();
    }
    {
        let mut m = src.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
    }

    let mut tgt = open_crdts("d");
    let report = ValueBridge::new()
        .bridge(
            &mut *src,
            &mut *tgt,
            &[
                BridgeRoot::new(vec!["hits".into()], ContainerKind::Counter),
                BridgeRoot::new(vec!["users".into()], ContainerKind::Map),
            ],
        )
        .expect("bridge succeeds");

    assert_eq!(report.counters, 1);
    assert_eq!(report.maps, 0);
    assert_eq!(
        report.errors.len(),
        1,
        "expected one skip for the unsupported map, got {:?}",
        report.errors
    );
    let skip = &report.errors[0];
    assert_eq!(skip.path, "users");
    // rust-crdt's default `open_map` returns MissingGrant — the skip
    // reason must carry that phrase so consumers can grep for it.
    assert!(
        skip.reason.contains("missing grant") || skip.reason.contains("open_map"),
        "expected missing-grant reason for map, got: {}",
        skip.reason
    );

    let c = tgt.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(c.value(), 11);
}

/// A tree root in the bridge list surfaces as a [`BridgeSkip`] with
/// a legible reason (loro is the only backend with a tree today, so
/// "translate between backends" doesn't apply) while other roots on
/// the same call succeed. Prove: bridge one tree root + one map root
/// from loro to yrs; the map lands, the tree lands in errors.
#[test]
fn bridge_skips_unsupported_kinds_and_reports() {
    let mut src = open_loro("d");
    {
        let mut m = src.open_map(vec!["config".into()]).unwrap();
        m.set("theme", Value::String("dark".into())).unwrap();
    }
    {
        // Plant something in a tree so it exists; the bridge won't
        // read from it — it skips before opening.
        let mut t = src.open_tree(vec!["outline".into()]).unwrap();
        let _root = t.create_node(None).unwrap();
    }

    let mut tgt = open_yrs("d");
    let report = ValueBridge::new()
        .bridge(
            &mut *src,
            &mut *tgt,
            &[
                BridgeRoot::new(vec!["config".into()], ContainerKind::Map),
                BridgeRoot::new(vec!["outline".into()], ContainerKind::Tree),
            ],
        )
        .expect("bridge succeeds");

    assert_eq!(report.maps, 1);
    assert_eq!(report.errors.len(), 1);
    let skip = &report.errors[0];
    assert_eq!(skip.path, "outline");
    assert!(
        skip.reason.contains("Tree"),
        "expected tree in reason, got: {}",
        skip.reason
    );
    assert!(
        skip.reason.contains("out of scope") || skip.reason.contains("interop-ops"),
        "expected scope note in reason, got: {}",
        skip.reason
    );

    let m = tgt.open_map(vec!["config".into()]).unwrap();
    assert_eq!(m.get("theme"), Some(Value::String("dark".into())));
}

/// A same-provider bridge is valid but redundant — for correctness
/// we only need the report to come out clean and the target to show
/// the source content. The design flags the more-efficient path
/// (state-vector / apply-delta) at §7; this test is just proving the
/// bridge doesn't reject identical provider ids.
#[test]
fn bridge_within_same_provider_still_works() {
    let mut src = open_loro("src-doc");
    {
        let mut m = src.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(1)).unwrap();
        m.set("bob", Value::S64(2)).unwrap();
    }

    let mut tgt = open_loro("tgt-doc");
    let report = ValueBridge::new()
        .bridge(
            &mut *src,
            &mut *tgt,
            &[BridgeRoot::new(vec!["users".into()], ContainerKind::Map)],
        )
        .expect("bridge succeeds");

    assert_eq!(report.maps, 1);
    assert!(report.is_clean());
    assert_eq!(src.provider_id(), tgt.provider_id());

    let m = tgt.open_map(vec!["users".into()]).unwrap();
    assert_eq!(m.get("alice"), Some(Value::S64(1)));
    assert_eq!(m.get("bob"), Some(Value::S64(2)));
    assert_eq!(m.len(), 2);
}
