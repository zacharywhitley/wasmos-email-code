//! End-to-end demonstration of the wasmos-crdt stack.
//!
//! Run with:
//!
//! ```text
//! cargo run --example shared_config -p wasmos-crdt-registry
//! ```
//!
//! The example walks through:
//!
//! 1. Registering all three real providers (Loro + yrs + crdts) with
//!    a `RankHint`.
//! 2. Asking the resolver for four different sub-cap closures —
//!    each demonstrates a different `PickReason` or `PickFailure`.
//! 3. A concrete two-host convergence scenario: each host stands
//!    up its own registry, opens the same shared document by id,
//!    makes local edits, and exchanges framed deltas until both
//!    peers agree.
//!
//! This is illustrative, not exhaustive. See
//! `crates/wasmos-crdt-registry/tests/three_provider_resolution.rs`
//! for the assertion-shaped variants.

use std::sync::Arc;

use wasmos_crdt_provider::{CrdtDocument, CrdtProvider, SubCap};
use wasmos_crdt_registry::{CrdtRegistry, OpenError, Pick, PickReason, RankHint};
use wasmos_crdt_types::{DocConfig, Value};

use wasmos_crdt_crdts_provider::CrdtsProvider;
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_yrs_provider::YrsProvider;

fn banner(title: &str) {
    println!();
    println!("=== {title} ===");
}

fn build_registry() -> CrdtRegistry {
    let mut reg = CrdtRegistry::new();
    let loro: Arc<dyn CrdtProvider> = Arc::new(LoroProvider::new());
    let yrs: Arc<dyn CrdtProvider> = Arc::new(YrsProvider::new());
    let crdts: Arc<dyn CrdtProvider> = Arc::new(CrdtsProvider::new());
    // Loro covers the richer sub-cap set (tree, movable-list,
    // counter). yrs is the only provider serving awareness. crdts
    // ships a narrow counter + set surface (design §11 P4). Rank
    // Loro as `Prefer` so it wins the baseline, let yrs fall
    // through as `Neutral` for its unique capabilities, and register
    // crdts as `Fallback` so it only wins when it is the sole
    // covering provider or when the caller pins it explicitly.
    reg.register(loro, RankHint::Prefer);
    reg.register(yrs, RankHint::Neutral);
    reg.register(crdts, RankHint::Fallback);
    reg
}

fn describe_pick(label: &str, pick: &Pick) {
    match &pick.reason {
        PickReason::UniqueMatch => {
            println!(
                "[{label}] picked {} — only provider covering the request",
                pick.provider_id
            );
        }
        PickReason::ChosenByRank { rank, others } => {
            let others = if others.is_empty() {
                "none".to_string()
            } else {
                others.join(", ")
            };
            println!(
                "[{label}] picked {} — rank {rank:?}, other qualifying providers: {others}",
                pick.provider_id
            );
        }
    }
}

fn demo_picks(reg: &CrdtRegistry) {
    banner("Resolver decisions");

    let scenarios: &[(&str, &[SubCap])] = &[
        ("baseline", &[SubCap::Doc, SubCap::Map, SubCap::Text]),
        ("with counter", &[SubCap::Doc, SubCap::Counter]),
        ("with tree", &[SubCap::Doc, SubCap::Tree]),
        ("with awareness", &[SubCap::Doc, SubCap::Awareness]),
    ];
    for (label, caps) in scenarios {
        match reg.pick(caps) {
            Ok(p) => describe_pick(label, &p),
            Err(e) => println!("[{label}] no provider — {e}"),
        }
    }

    // Failure case: tree is Loro-only, awareness is yrs-only, crdts
    // covers neither — so no single provider covers both. (Counter
    // used to be part of this test, but the yrs and crdts providers
    // now cover counter too — tree is the remaining Loro-only
    // sub-cap.)
    println!();
    println!("[tree + awareness] no single provider covers the closure:");
    let err = reg
        .pick(&[SubCap::Doc, SubCap::Tree, SubCap::Awareness])
        .expect_err("no provider covers both");
    for line in err.explain().lines() {
        println!("  {line}");
    }
}

/// A "host" is a fresh registry with its own provider instances —
/// that's how two nodes in a wasmos deployment stand things up in
/// practice, and it lets both hosts open the *same* document-id
/// without tripping the single-open registry per instance.
struct Host {
    name: &'static str,
    registry: CrdtRegistry,
}

impl Host {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            registry: build_registry(),
        }
    }

    fn open(&self, document_id: &str) -> Result<Box<dyn CrdtDocument>, OpenError> {
        let cfg = DocConfig {
            document_id: document_id.into(),
            ..Default::default()
        };
        // The two hosts are running the same registry, so they will
        // pick the same provider for the same request.
        self.registry
            .open(cfg, &[SubCap::Doc, SubCap::Map, SubCap::Set])
    }
}

fn dump_config(host_name: &str, doc: &mut dyn CrdtDocument) {
    println!("[{host_name}] snapshot:");
    let m = doc.open_map(vec!["config".into()]).unwrap();
    let mut keys = m.keys();
    keys.sort();
    for k in &keys {
        if let Some(v) = m.get(k) {
            println!("    config.{k} = {v:?}");
        }
    }
    drop(m);
    let s = doc.open_set(vec!["members".into()]).unwrap();
    let mut elems = s.elements();
    elems.sort();
    println!("    members = {elems:?}");
}

fn run_two_host_sync(reg_probe: &CrdtRegistry) {
    banner("Two-host convergence");

    // Reuse the shared registry's pick result to name the winner
    // in the narration below.
    let pick = reg_probe
        .pick(&[SubCap::Doc, SubCap::Map, SubCap::Set])
        .expect("baseline covered");
    println!(
        "Both hosts run identical registries; the resolver picks {} for this document.",
        pick.provider_id
    );

    let host_a = Host::new("A");
    let host_b = Host::new("B");
    let mut doc_a = host_a.open("shared-config").expect("open on A");
    let mut doc_b = host_b.open("shared-config").expect("open on B");

    // A seeds config; both hosts learn about it via a full snapshot.
    // The trait's `open_*` methods borrow the document mutably, so
    // we release one handle before opening the next.
    {
        let mut m = doc_a.open_map(vec!["config".into()]).unwrap();
        m.set("log_level", Value::String("info".into())).unwrap();
        m.set("region", Value::String("us-west".into())).unwrap();
    }
    {
        let mut s = doc_a.open_set(vec!["members".into()]).unwrap();
        s.add("alice").unwrap();
        s.add("bob").unwrap();
    }
    doc_b
        .apply_delta(&doc_a.export_state())
        .expect("apply A's snapshot to B");
    println!();
    println!("After initial snapshot:");
    dump_config(host_a.name, doc_a.as_mut());
    dump_config(host_b.name, doc_b.as_mut());

    // Concurrent edits — no coordination.
    {
        let mut m = doc_a.open_map(vec!["config".into()]).unwrap();
        m.set("log_level", Value::String("debug".into())).unwrap();
    }
    {
        let mut s = doc_b.open_set(vec!["members".into()]).unwrap();
        s.add("carol").unwrap();
    }

    // Mutual delta exchange, driven by each side's own state-vector.
    let a_vv = doc_a.state_vector();
    let b_vv = doc_b.state_vector();
    doc_a
        .apply_delta(&doc_b.export_delta_since(&a_vv))
        .expect("apply B→A delta");
    doc_b
        .apply_delta(&doc_a.export_delta_since(&b_vv))
        .expect("apply A→B delta");

    println!();
    println!("After bidirectional delta sync:");
    dump_config(host_a.name, doc_a.as_mut());
    dump_config(host_b.name, doc_b.as_mut());
}

fn main() {
    println!("wasmos-crdt shared-config example");
    println!("---------------------------------");

    let reg = build_registry();
    println!("Registered providers: {:?}", reg.provider_ids());

    demo_picks(&reg);
    run_two_host_sync(&reg);

    println!();
    println!("Done.");
}
