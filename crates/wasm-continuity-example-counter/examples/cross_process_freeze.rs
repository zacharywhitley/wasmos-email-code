//! Continuity demo — ladder step 2a: freeze in one process, write to disk.
//!
//! Companion to `cross_process_restore`. Together they prove the
//! envelope is a genuinely portable artifact: nothing but the file on
//! disk needs to survive between the two program runs.
//!
//! Usage:
//!
//! ```text
//! cargo run -p wasm-continuity-example-counter \
//!   --example cross_process_freeze -- [OUTPUT_PATH] [N_INCREMENTS]
//! ```
//!
//! `OUTPUT_PATH` defaults to `./continuity-envelope.json` in the CWD.
//! `N_INCREMENTS` defaults to `5`.

use std::path::PathBuf;
use std::sync::Arc;

use wasm_continuity::{Generation, ProfileRegistry, WorkloadId};
use wasm_continuity_driver::{FreezeRequest, Substrate, VecAuditSink};
use wasm_continuity_example_counter::{
    component_identity, Counter, IncrementOutcome, SharedKvProfile, NAMESPACE,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};

fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());
    (substrate, audit)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./continuity-envelope.json"));
    let n_increments: u64 = args
        .next()
        .as_deref()
        .map(str::parse)
        .transpose()
        .expect("N_INCREMENTS must be an integer")
        .unwrap_or(5);

    println!("== continuity demo — freeze process ==");

    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source_kv = Arc::new(KvResourceProfile::new());
    let mut counter =
        Counter::bootstrap(source_kv.clone(), source_fence.clone()).expect("bootstrap counter");

    for i in 1..=n_increments {
        match counter.increment().expect("increment") {
            IncrementOutcome::Committed => {}
            other => panic!("increment #{i} unexpected outcome: {other:?}"),
        }
    }
    println!(
        "  counter after {n_increments} increments = {}",
        counter.value()
    );

    let (logical, effects) = counter.snapshot_for_freeze();
    let (source_substrate, _audit) = substrate_around(&source_kv);
    let envelope = source_substrate
        .freeze_and_commit(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: Some("demo-cross-process".into()),
            },
            &source_fence,
        )
        .expect("freeze_and_commit");

    let bytes = serde_json::to_vec_pretty(&envelope).expect("serialize envelope");
    std::fs::write(&out_path, &bytes)
        .unwrap_or_else(|e| panic!("write {}: {e}", out_path.display()));

    println!("  wrote {} bytes to {}", bytes.len(), out_path.display());
    println!("  workload_id = {}", workload_id);
    println!("  source_generation = {}", envelope.body.source_generation);
    println!("\nOK: envelope on disk. Now run cross_process_restore to rehydrate.");
}
