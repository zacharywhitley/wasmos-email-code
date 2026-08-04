//! Continuity demo — ladder step 2b: read envelope from disk, restore.
//!
//! Companion to `cross_process_freeze`. Run the freeze binary first;
//! this binary reads only the file on disk — no shared memory, no
//! shared substrate, no shared workload id (it learns those from the
//! envelope itself).
//!
//! Usage:
//!
//! ```text
//! cargo run -p wasm-continuity-example-counter \
//!   --example cross_process_restore -- [INPUT_PATH]
//! ```
//!
//! `INPUT_PATH` defaults to `./continuity-envelope.json` in the CWD.

use std::path::PathBuf;
use std::sync::Arc;

use wasm_continuity::{ContinuityEnvelope, Generation, ProfileRegistry};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_example_counter::{Counter, CounterState, SharedKvProfile};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::KvResourceProfile;

fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());
    (substrate, audit)
}

fn main() {
    let in_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./continuity-envelope.json"));

    println!("== continuity demo — restore process ==");
    println!("  reading envelope from {}", in_path.display());

    let bytes = std::fs::read(&in_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", in_path.display()));
    let received: ContinuityEnvelope =
        serde_json::from_slice(&bytes).expect("deserialise envelope");

    received.verify_integrity().expect("integrity ok");
    println!("  integrity digest verified");
    println!("  envelope_version = {}", received.body.envelope_version);
    println!("  workload_id      = {}", received.body.workload_id);
    println!("  source_generation= {}", received.body.source_generation);
    println!(
        "  component        = {}@{}",
        received.body.component.name, received.body.component.version
    );

    // Peek at the logical state schema version the workload stamped.
    let logical_version = received.body.logical_state.version;
    println!("  logical_version  = {}", logical_version);

    // Fresh substrate — nothing shared with the freeze process.
    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_substrate, dest_audit) = substrate_around(&dest_kv);
    let outcome = dest_substrate
        .restore(&received, Generation::zero(), None)
        .expect("restore");
    println!("  activated_generation = {}", outcome.activated_generation);
    println!("  reconciliations      = {}", outcome.reconciliations.len());

    // Rebuild the workload from the transported logical bytes.
    let state: CounterState =
        serde_json::from_slice(&received.body.logical_state.bytes).expect("counter state");
    let dest_fence = FenceGuard::new(received.body.workload_id, outcome.activated_generation);
    let counter = Counter::hydrate(state, dest_kv, dest_fence);

    println!("\n  restored counter value = {}", counter.value());
    println!("  restored pending?      = {}", counter.pending().is_some());

    let events = dest_audit.events();
    println!("  destination audit events = {}", events.len());
    for ev in events {
        println!("    - {ev:?}");
    }

    println!("\nOK: session moved between two processes with only the file on disk.");
}
