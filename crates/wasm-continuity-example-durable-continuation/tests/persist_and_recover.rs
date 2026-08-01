//! §17 durable-continuation proof.
//!
//! A counter workload freezes to disk; a separate "process" — simulated
//! by dropping every substrate-side artefact and reconstructing the
//! whole stack from scratch — reads the envelope back from disk and
//! restores. The workload's value survives.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tempfile::TempDir;

use wasm_continuity::{ContinuityEvent, Generation, ProfileRegistry, WorkloadId};
use wasm_continuity_driver::{
    AuditSink, FreezeRequest, JsonlAuditSink, Substrate, VecAuditSink,
};
use wasm_continuity_example_counter::{
    component_identity, Counter, CounterState, IncrementOutcome, SharedKvProfile, NAMESPACE,
};
use wasm_continuity_example_durable_continuation::{EnvelopeSink, EnvelopeSinkError};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};

fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let sink: Arc<dyn AuditSink> = audit.clone();
    let substrate = Substrate::new(registry).with_audit(sink);
    (substrate, audit)
}

/// Freeze a fresh counter incremented 100 times, persist the envelope to
/// disk, drop every source-side artefact, then reconstruct a completely
/// new substrate + KV + fence in a fresh scope and restore from the
/// on-disk envelope alone. The counter's value survives.
#[test]
fn envelope_survives_disk_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let envelope_path = tmp.path().join("workload.envelope");

    // "Source process" — everything dropped at the end of the block.
    {
        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::zero());
        let source_kv = Arc::new(KvResourceProfile::new());
        let mut counter =
            Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
        for _ in 0..100 {
            assert!(matches!(
                counter.increment().unwrap(),
                IncrementOutcome::Committed
            ));
        }
        assert_eq!(counter.value(), 100);

        let (logical, effects) = counter.snapshot_for_freeze();
        assert!(effects.is_empty());

        let (source_substrate, _source_audit) = substrate_around(&source_kv);
        let (envelope, handle) = source_substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::zero(),
                    component: component_identity(),
                    logical_state: logical,
                    resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                    effects,
                    reason: Some("durable-disk-handoff".into()),
                },
                &source_fence,
            )
            .unwrap();

        // Persist the envelope. THIS is the durability step.
        let sink = EnvelopeSink::new(&envelope_path);
        sink.write(&envelope).unwrap();

        // Release source authority.
        source_substrate.commit_fence(handle, &source_fence).unwrap();

        // Drop the workload, substrate, fence, and KV — the only thing
        // that survives this block is the on-disk envelope file.
        drop(counter);
        drop(source_substrate);
        drop(source_fence);
        drop(source_kv);
    }

    // "Destination process" — a fresh scope with nothing carried over
    // except the path we know the envelope lives at.
    {
        let sink = EnvelopeSink::new(&envelope_path);
        let envelope = sink.read().expect("envelope reads back cleanly");
        envelope
            .verify_integrity()
            .expect("integrity holds after disk roundtrip");

        let dest_kv = Arc::new(KvResourceProfile::new());
        let (dest_substrate, _dest_audit) = substrate_around(&dest_kv);
        let outcome = dest_substrate
            .restore(&envelope, Generation::zero(), None)
            .expect("restore from on-disk envelope");
        assert_eq!(outcome.activated_generation, Generation::new(1));

        let state: CounterState =
            serde_json::from_slice(&envelope.body.logical_state.bytes).unwrap();
        let dest_fence = FenceGuard::new(envelope.body.workload_id, outcome.activated_generation);
        let counter = Counter::hydrate(state, dest_kv, dest_fence);
        assert_eq!(
            counter.value(),
            100,
            "counter value survives full teardown + disk roundtrip"
        );
        assert!(counter.pending().is_none());
    }
}

/// Write is atomic in the way that matters: a failed write leaves the
/// target file untouched (either the prior envelope or nothing), never
/// a corrupt intermediate.
#[test]
fn envelope_sink_write_is_atomic() {
    let tmp = TempDir::new().unwrap();

    // (a) Writing when the parent directory does not exist is a clean
    //     Io error and does NOT create the target file.
    let missing_parent = tmp.path().join("does-not-exist").join("workload.envelope");
    let sink_missing = EnvelopeSink::new(&missing_parent);
    let envelope = make_envelope(100);
    let err = sink_missing.write(&envelope).unwrap_err();
    assert!(
        matches!(err, EnvelopeSinkError::Io(_)),
        "expected Io error, got {err:?}"
    );
    assert!(
        !missing_parent.exists(),
        "target file must not exist after failed write"
    );

    // (b) Writing over an existing envelope replaces it in one visible
    //     step — the prior valid envelope is the only thing a reader
    //     can observe up until the rename, and the new one is the only
    //     thing observable after. There is no window in which the
    //     path holds a partially written blob.
    let path = tmp.path().join("workload.envelope");
    let sink = EnvelopeSink::new(&path);
    let first = make_envelope(1);
    sink.write(&first).unwrap();
    let read_back = sink.read().unwrap();
    assert_eq!(read_back, first);

    let second = make_envelope(2);
    sink.write(&second).unwrap();
    let read_back = sink.read().unwrap();
    assert_eq!(
        read_back, second,
        "second write replaces first cleanly with no half-state"
    );

    // No temp files should linger in the directory after a successful
    // sequence of writes.
    let stray_temps: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("workload.envelope.tmp-")
        })
        .collect();
    assert!(
        stray_temps.is_empty(),
        "successful writes must not leave temp files behind: {stray_temps:?}"
    );
}

/// Manually mutate the on-disk bytes after a valid write; the sink
/// must reject the read with IntegrityFailure.
#[test]
fn envelope_sink_detects_tampering() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("workload.envelope");
    let sink = EnvelopeSink::new(&path);

    sink.write(&make_envelope(42)).unwrap();

    // Flip one byte deep inside the JSON payload. We look for a digit
    // that appears in the body and replace it with a different digit —
    // this changes the logical state without breaking JSON structure,
    // so deserialisation succeeds and only the integrity digest
    // detects the mismatch.
    let mut bytes = std::fs::read(&path).unwrap();
    let target = bytes.iter().rposition(|b| *b == b'1').unwrap_or_else(|| {
        bytes.iter().rposition(|b| *b == b'0').expect("some digit")
    });
    let replacement = if bytes[target] == b'1' { b'9' } else { b'1' };
    bytes[target] = replacement;
    std::fs::write(&path, &bytes).unwrap();

    let err = sink.read().unwrap_err();
    assert!(
        matches!(err, EnvelopeSinkError::IntegrityFailure),
        "tampered envelope must fail integrity check, got {err:?}"
    );
}

/// clear() is idempotent. Reads after clear return an Io not-found
/// error.
#[test]
fn envelope_sink_clear_is_idempotent() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("workload.envelope");
    let sink = EnvelopeSink::new(&path);

    sink.write(&make_envelope(1)).unwrap();
    assert!(path.exists());

    sink.clear().unwrap();
    assert!(!path.exists());

    // Read after clear surfaces the underlying not-found error.
    let err = sink.read().unwrap_err();
    match err {
        EnvelopeSinkError::Io(io_err) => {
            assert_eq!(io_err.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("expected Io NotFound, got {other:?}"),
    }

    // Clearing again succeeds — clear is idempotent.
    sink.clear().unwrap();

    // Read still errors after the second clear.
    let err = sink.read().unwrap_err();
    assert!(matches!(err, EnvelopeSinkError::Io(_)));
}

/// The showcase: full durable-migration cycle. Freeze, persist
/// envelope AND audit trail to disk, throw everything away, wait a
/// beat, come back, rebuild from disk alone, verify state and the
/// audit trail is well-formed JSONL in the expected order.
#[test]
fn full_durable_migration_cycle() {
    let tmp = TempDir::new().unwrap();
    let envelope_path = tmp.path().join("handoff.envelope");
    let audit_path = tmp.path().join("handoff.jsonl");

    // "Source process."
    {
        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::zero());
        let source_kv = Arc::new(KvResourceProfile::new());

        // Wire the JSONL audit sink into the source substrate so the
        // freeze events land on disk in the expected order.
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(SharedKvProfile::new(source_kv.clone())));
        let audit: Arc<dyn AuditSink> =
            Arc::new(JsonlAuditSink::open(&audit_path).unwrap());
        let source_substrate = Substrate::new(registry).with_audit(audit);

        let mut counter =
            Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
        for _ in 0..42 {
            assert!(matches!(
                counter.increment().unwrap(),
                IncrementOutcome::Committed
            ));
        }
        assert_eq!(counter.value(), 42);

        let (logical, effects) = counter.snapshot_for_freeze();

        let envelope = source_substrate
            .freeze_and_commit(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::zero(),
                    component: component_identity(),
                    logical_state: logical,
                    resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                    effects,
                    reason: Some("§17 durable cycle".into()),
                },
                &source_fence,
            )
            .unwrap();

        let envelope_sink = EnvelopeSink::new(&envelope_path);
        envelope_sink.write(&envelope).unwrap();

        drop(counter);
        drop(source_substrate);
        drop(source_fence);
        drop(source_kv);
    }

    // Simulate the offline period between source suspend and
    // destination pickup. Nothing in the substrate is time-sensitive;
    // this exists purely to prove that.
    thread::sleep(Duration::from_millis(100));

    // "Destination process."
    {
        let envelope_sink = EnvelopeSink::new(&envelope_path);
        let envelope = envelope_sink.read().unwrap();

        let dest_kv = Arc::new(KvResourceProfile::new());
        let (dest_substrate, _dest_audit) = substrate_around(&dest_kv);
        let outcome = dest_substrate
            .restore(&envelope, Generation::zero(), None)
            .unwrap();
        assert_eq!(outcome.activated_generation, Generation::new(1));

        let state: CounterState =
            serde_json::from_slice(&envelope.body.logical_state.bytes).unwrap();
        let dest_fence =
            FenceGuard::new(envelope.body.workload_id, outcome.activated_generation);
        let counter = Counter::hydrate(state, dest_kv, dest_fence);
        assert_eq!(counter.value(), 42, "42 survives freeze + disk + restore");
    }

    // Inspect the on-disk audit trail — each line must parse back as
    // a ContinuityEvent and appear in the expected freeze sequence.
    let raw = std::fs::read_to_string(&audit_path).unwrap();
    let events: Vec<ContinuityEvent> = raw
        .lines()
        .map(|l| serde_json::from_str(l).expect("each line is a ContinuityEvent"))
        .collect();

    let kinds: Vec<&'static str> = events
        .iter()
        .map(|e| match e {
            ContinuityEvent::FreezeRequested { .. } => "freeze-requested",
            ContinuityEvent::SafePointReached { .. } => "safe-point-reached",
            ContinuityEvent::SnapshotGenerated { .. } => "snapshot-generated",
            ContinuityEvent::SourceFenced { .. } => "source-fenced",
            ContinuityEvent::HandoffInitiated { .. } => "handoff-initiated",
            ContinuityEvent::DestinationAccepted { .. } => "destination-accepted",
            ContinuityEvent::DestinationActivated { .. } => "destination-activated",
            ContinuityEvent::ResourceRebound { .. } => "resource-rebound",
            ContinuityEvent::EffectReconciled { .. } => "effect-reconciled",
            ContinuityEvent::MigrationRejected { .. } => "migration-rejected",
            _ => panic!("unhandled ContinuityEvent variant"),
        })
        .collect();

    assert_eq!(
        kinds,
        vec![
            "freeze-requested",
            "safe-point-reached",
            "snapshot-generated",
            "source-fenced",
        ],
        "on-disk audit trail records the source freeze sequence in order"
    );
}

// ---- helpers ---------------------------------------------------------

/// Build a sealed envelope carrying a counter workload at `value`. The
/// substrate must be dropped alongside the returned envelope; callers
/// don't need any post-freeze cleanup because `freeze_and_commit`
/// releases the fence internally.
fn make_envelope(value: u64) -> wasm_continuity::ContinuityEnvelope {
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let kv = Arc::new(KvResourceProfile::new());
    let mut counter = Counter::bootstrap(kv.clone(), source_fence.clone()).unwrap();
    for _ in 0..value {
        assert!(matches!(
            counter.increment().unwrap(),
            IncrementOutcome::Committed
        ));
    }
    let (logical, effects) = counter.snapshot_for_freeze();
    let (substrate, _audit) = substrate_around(&kv);
    substrate
        .freeze_and_commit(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .unwrap()
}
