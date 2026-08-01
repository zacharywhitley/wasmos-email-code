//! End-to-end durability test — the Track #2 story in one file.
//!
//! Bootstrap a tiny counter workload behind an `Arc<Mutex<_>>`, wire it
//! up to a running [`CheckpointScheduler`] at a 100ms interval, drive
//! several increments over 500ms, stop the scheduler, drop everything
//! (simulating a process crash), then in a fresh scope construct a new
//! [`CheckpointRestorer`] against the same on-disk sink and hydrate a
//! new counter from the latest envelope. The counter's value survives.
//!
//! The exact value depends on scheduler timing (increments race the
//! ticks), so the assertion is a bounds check: the restored value is
//! between 1 and the total number of increments performed.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, EffectState, Generation, LogicalEncoding, LogicalState,
    ProfileRegistry, WorkloadId,
};
use wasm_continuity_driver::Substrate;
use wasm_continuity_example_durable_continuation::EnvelopeSink;
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_preemption::{
    CheckpointRestorer, CheckpointScheduler, CheckpointableWorkload,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CounterState {
    value: u64,
}

struct CrashSurvivingCounter {
    state: CounterState,
    workload_id: WorkloadId,
    generation: Generation,
}

impl CrashSurvivingCounter {
    fn bootstrap(workload_id: WorkloadId) -> Self {
        Self {
            state: CounterState::default(),
            workload_id,
            generation: Generation::new(1),
        }
    }

    fn hydrate(state: CounterState, workload_id: WorkloadId, generation: Generation) -> Self {
        Self {
            state,
            workload_id,
            generation,
        }
    }

    fn increment(&mut self) {
        self.state.value += 1;
    }

    fn value(&self) -> u64 {
        self.state.value
    }
}

impl CheckpointableWorkload for CrashSurvivingCounter {
    fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>) {
        let bytes = serde_json::to_vec(&self.state).unwrap();
        (LogicalState::new(LogicalEncoding::Json, bytes), Vec::new())
    }
    fn resource_handles(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn workload_id(&self) -> WorkloadId {
        self.workload_id
    }
    fn component(&self) -> ComponentIdentity {
        ComponentIdentity {
            name: "crash-surviving-counter".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"crash-surviving-counter"),
        }
    }
    fn current_generation(&self) -> Generation {
        self.generation
    }
    // thaw kept as the default no-op — this workload's cache invalidation
    // story is nothing to invalidate; the counter is pure state.
}

#[test]
fn counter_survives_process_kill_via_checkpoint() {
    let tmp = TempDir::new().unwrap();
    let envelope_path = tmp.path().join("counter.envelope");

    let workload_id = WorkloadId::new();
    let expected_max_increments = 25;

    // ------ "process" 1: run the scheduler, do work, then "crash" ------
    {
        let substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
        let sink = Arc::new(EnvelopeSink::new(&envelope_path));
        let fence = FenceGuard::new(workload_id, Generation::new(1));

        let workload = Arc::new(Mutex::new(CrashSurvivingCounter::bootstrap(workload_id)));

        let scheduler =
            CheckpointScheduler::new(Duration::from_millis(100), sink.clone(), substrate.clone());
        let handle = scheduler
            .start(workload.clone(), fence.clone())
            .expect("scheduler starts");

        // Drive some increments interleaved with sleeps so the
        // scheduler has a chance to pick up state at several points.
        for i in 0..expected_max_increments {
            {
                let mut g = workload.lock().unwrap();
                g.increment();
            }
            if i % 5 == 0 {
                thread::sleep(Duration::from_millis(25));
            }
        }

        // Let at least one more tick catch the final increments.
        thread::sleep(Duration::from_millis(150));

        // Stop the scheduler cleanly.
        handle.stop().expect("scheduler stops");

        // "Crash" — drop everything. Only the file on disk survives.
        let value_at_crash = workload.lock().unwrap().value();
        eprintln!(
            "[durability-e2e] pre-crash counter value: {value_at_crash} (of {expected_max_increments} attempted)"
        );
    }

    // ------ "process" 2: fresh substrate, restore from disk ------
    let substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    let sink = Arc::new(EnvelopeSink::new(&envelope_path));
    let restorer = CheckpointRestorer::new(sink, substrate);

    let (envelope, outcome) = restorer
        .restore_latest(Generation::new(1))
        .expect("restore ok")
        .expect("envelope present after crash");

    assert_eq!(
        envelope.body.workload_id, workload_id,
        "restored envelope names the pre-crash workload"
    );
    assert_eq!(
        outcome.activated_generation,
        Generation::new(2),
        "activated_generation = source_generation + 1"
    );

    // Hydrate a fresh counter from the restored logical state.
    let restored_state: CounterState =
        serde_json::from_slice(&envelope.body.logical_state.bytes).expect("state deserialises");
    let counter = CrashSurvivingCounter::hydrate(
        restored_state,
        envelope.body.workload_id,
        outcome.activated_generation,
    );

    // Bounds check: the counter surely got at least one increment in
    // (we did ≥1 increment before the first tick), and no more than
    // expected_max_increments (we didn't do more than that).
    let restored_value = counter.value();
    eprintln!("[durability-e2e] post-restore counter value: {restored_value}");
    assert!(
        restored_value >= 1,
        "at least one increment must be captured in the checkpoint; got {restored_value}"
    );
    assert!(
        restored_value <= u64::try_from(expected_max_increments).unwrap(),
        "restored value must not exceed increments we performed; \
         got {restored_value}, max {expected_max_increments}"
    );
}
