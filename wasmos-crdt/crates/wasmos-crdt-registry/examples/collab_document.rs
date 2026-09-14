//! Second worked example — a "collaborative notepad" exercising the
//! sub-caps `shared_config` left out: Text, Counter, Tree, and the
//! `take_pending_changes` polling surface (§12.1). Two hosts share
//! one document with three parts: a title (Text — concurrent inserts
//! converge), a vote count (Counter — concurrent increments sum),
//! and a section tree (Tree — concurrent moves converge). Tree is
//! Loro-only, so the resolver picks Loro without an explicit pin.
//!
//! Run: `cargo run --example collab_document -p wasmos-crdt-registry`.

use std::sync::Arc;

use wasmos_crdt_provider::{CrdtDocument, CrdtProvider, CrdtTree, SubCap};
use wasmos_crdt_registry::{CrdtRegistry, OpenError, RankHint};
use wasmos_crdt_types::DocConfig;

use wasmos_crdt_crdts_provider::CrdtsProvider;
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_yrs_provider::YrsProvider;

const REQUEST: &[SubCap] = &[SubCap::Doc, SubCap::Text, SubCap::Counter, SubCap::Tree];
const DOC_ID: &str = "docs/collab-notepad";

fn banner(title: &str) {
    println!();
    println!("=== {title} ===");
}

fn build_registry() -> CrdtRegistry {
    // Same rank layout as shared_config: Loro preferred, yrs neutral,
    // crdts fallback.
    let mut reg = CrdtRegistry::new();
    let loro: Arc<dyn CrdtProvider> = Arc::new(LoroProvider::new());
    let yrs: Arc<dyn CrdtProvider> = Arc::new(YrsProvider::new());
    let crdts: Arc<dyn CrdtProvider> = Arc::new(CrdtsProvider::new());
    reg.register(loro, RankHint::Prefer);
    reg.register(yrs, RankHint::Neutral);
    reg.register(crdts, RankHint::Fallback);
    reg
}

/// Open a fresh registry and hand back the document it picks for
/// `REQUEST`. Each "host" gets its own registry so both peers can
/// hold the same document id concurrently (single-open per instance).
fn open_host() -> Result<Box<dyn CrdtDocument>, OpenError> {
    let cfg = DocConfig {
        document_id: DOC_ID.into(),
        ..Default::default()
    };
    build_registry().open(cfg, REQUEST)
}

fn dump_events(host: &str, doc: &mut dyn CrdtDocument) {
    let events = doc.take_pending_changes();
    if events.is_empty() {
        println!("[{host}] no pending changes");
        return;
    }
    println!("[{host}] {} pending change(s):", events.len());
    for e in &events {
        let path = if e.path.is_empty() {
            "<root>".into()
        } else {
            e.path.join(".")
        };
        println!("    {path} :: {:?}", e.kind);
    }
}

fn drain(a: &mut dyn CrdtDocument, b: &mut dyn CrdtDocument) {
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();
}

/// Mutual state-vector exchange — the shape wasmos uses across a
/// Zenoh link. Each side pulls the delta since its own vector.
fn sync(a: &mut dyn CrdtDocument, b: &mut dyn CrdtDocument) {
    let a_vv = a.state_vector();
    let b_vv = b.state_vector();
    a.apply_delta(&b.export_delta_since(&a_vv))
        .expect("apply B→A");
    b.apply_delta(&a.export_delta_since(&b_vv))
        .expect("apply A→B");
}

fn render_tree(t: &dyn CrdtTree) -> Vec<String> {
    fn walk(t: &dyn CrdtTree, node: &str, depth: usize, out: &mut Vec<String>) {
        out.push(format!("{}{node}", "  ".repeat(depth)));
        let mut children = t.children(node);
        children.sort();
        for c in children {
            walk(t, &c, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    let mut roots = t.roots();
    roots.sort();
    for r in roots {
        walk(t, &r, 0, &mut out);
    }
    out
}

fn dump_state(host: &str, doc: &mut dyn CrdtDocument) {
    println!("[{host}] state:");
    let title = doc.open_text(vec!["title".into()]).unwrap().to_string();
    let votes = doc.open_counter(vec!["votes".into()]).unwrap().value();
    let tree_lines = render_tree(doc.open_tree(vec!["sections".into()]).unwrap().as_ref());
    println!("    title  = {title:?}");
    println!("    votes  = {votes}");
    println!("    sections:");
    for line in tree_lines {
        println!("        {line}");
    }
}

fn phase_1_title(a: &mut dyn CrdtDocument, b: &mut dyn CrdtDocument) {
    banner("Phase 1 — collaborative title (Text)");
    {
        let mut ta = a.open_text(vec!["title".into()]).unwrap();
        ta.insert(0, "Draft").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();
    drain(a, b);

    // Concurrent inserts on either side of the seed. The convergence
    // promise is only that both peers see the same string.
    {
        let mut ta = a.open_text(vec!["title".into()]).unwrap();
        let end = ta.len();
        ta.insert(end, " Notes").unwrap();
    }
    {
        let mut tb = b.open_text(vec!["title".into()]).unwrap();
        tb.insert(0, "Meeting ").unwrap();
    }
    sync(a, b);

    let title_a = a.open_text(vec!["title".into()]).unwrap().to_string();
    let title_b = b.open_text(vec!["title".into()]).unwrap().to_string();
    assert_eq!(title_a, title_b, "title must converge across peers");
    println!("Both hosts agree on title = {title_a:?}");
    dump_events("B", b);
    let _ = a.take_pending_changes();
}

fn phase_2_votes(a: &mut dyn CrdtDocument, b: &mut dyn CrdtDocument) {
    banner("Phase 2 — vote count (Counter)");
    // Three voters on A, two on B — all concurrent.
    {
        let mut ca = a.open_counter(vec!["votes".into()]).unwrap();
        for _ in 0..3 {
            ca.increment(1).unwrap();
        }
    }
    {
        let mut cb = b.open_counter(vec!["votes".into()]).unwrap();
        for _ in 0..2 {
            cb.increment(1).unwrap();
        }
    }
    sync(a, b);

    let votes_a = a.open_counter(vec!["votes".into()]).unwrap().value();
    let votes_b = b.open_counter(vec!["votes".into()]).unwrap().value();
    assert_eq!(votes_a, votes_b, "vote counts must converge");
    assert_eq!(votes_a, 5, "3 + 2 = 5");
    println!("Both hosts agree on votes = {votes_a}");
    // Local commits fire per-op; imported updates coalesce per apply
    // — each host's stream shows its own +1 events plus one lump-sum
    // event for the other side's batch.
    dump_events("A", a);
    dump_events("B", b);
}

fn phase_3_tree(a: &mut dyn CrdtDocument, b: &mut dyn CrdtDocument) {
    banner("Phase 3 — section tree (Tree)");
    let (intro, body, conclusion) = {
        let mut ta = a.open_tree(vec!["sections".into()]).unwrap();
        let intro = ta.create_node(None).unwrap();
        let body = ta.create_node(None).unwrap();
        let conclusion = ta.create_node(None).unwrap();
        (intro, body, conclusion)
    };
    sync(a, b);
    drain(a, b);

    // Concurrent moves: A tucks body under intro, B tucks conclusion
    // under body. Either final layout would be valid convergence —
    // the assertion is only that both peers agree.
    {
        let mut ta = a.open_tree(vec!["sections".into()]).unwrap();
        ta.move_node(&body, Some(&intro)).unwrap();
    }
    {
        let mut tb = b.open_tree(vec!["sections".into()]).unwrap();
        tb.move_node(&conclusion, Some(&body)).unwrap();
    }
    sync(a, b);

    let parents = |doc: &mut dyn CrdtDocument| -> Vec<Option<String>> {
        let t = doc.open_tree(vec!["sections".into()]).unwrap();
        [&intro, &body, &conclusion]
            .into_iter()
            .map(|n| t.parent(n))
            .collect()
    };
    assert_eq!(parents(a), parents(b), "tree parent map must converge");
    println!("Both hosts agree on tree parent map.");
    // B's stream is louder than earlier phases: Loro's tree diff
    // reconciles divergent forks by replaying deletes and re-creates
    // alongside the moves themselves — honest shape, not a
    // translation gap.
    dump_events("B", b);
    let _ = a.take_pending_changes();
}

fn main() {
    println!("wasmos-crdt collab_document example");
    println!("-----------------------------------");

    let pick = build_registry().pick(REQUEST).expect("closure covered");
    println!(
        "Two hosts opening {DOC_ID:?}; resolver picks {} ({:?}).",
        pick.provider_id, pick.reason
    );

    let mut doc_a = open_host().expect("open on A");
    let mut doc_b = open_host().expect("open on B");

    phase_1_title(doc_a.as_mut(), doc_b.as_mut());
    phase_2_votes(doc_a.as_mut(), doc_b.as_mut());
    phase_3_tree(doc_a.as_mut(), doc_b.as_mut());

    banner("Final state");
    dump_state("A", doc_a.as_mut());
    dump_state("B", doc_b.as_mut());

    println!();
    println!("Done.");
}
