//! Phase 3a acceptance test — freeze a `ContinuousBatcher`
//! mid-schedule, restore, resume, and prove the token sequences
//! produced by the resumed batcher are indistinguishable from
//! a single-shot reference run.
//!
//! Same load-bearing claim as `determinism.rs` for `Session`
//! continuity, extended to the batching layer.

use cognition_continuity::batch::BatchState;
use cognition_llm::{
    continuous_batch::{
        ActiveRequest, AdmissionOutcome, BatchStep, ContinuousBatcher, StepOutcome,
    },
    error::GenerationError,
    paged_kv::PagedKvAllocator,
};

/// Deterministic stepper — token = seq_id * 100 + output_tokens.
/// This yields a per-request monotonic sequence that a resumed
/// batcher must reproduce bit-identically.
struct DeterministicStepper;

impl BatchStep for DeterministicStepper {
    fn step(&mut self, req: &ActiveRequest) -> Result<StepOutcome, GenerationError> {
        let token = (req.seq_id * 100 + req.output_tokens + 1) as u32;
        Ok(StepOutcome {
            token,
            eos: token >= 999,
        })
    }
}

fn make_batcher(pool: u32) -> ContinuousBatcher {
    ContinuousBatcher::new(PagedKvAllocator::new(pool, 16))
}

fn admit(b: &mut ContinuousBatcher, max: u64) -> u64 {
    match b.admit(max) {
        AdmissionOutcome::Admitted { seq_id } => seq_id,
        other => panic!("admit failed: {other:?}"),
    }
}

fn poll_n(b: &mut ContinuousBatcher, n: usize) {
    let mut stepper = DeterministicStepper;
    for _ in 0..n {
        b.poll(&mut stepper).unwrap();
    }
}

fn all_tokens(b: &ContinuousBatcher) -> Vec<(u64, Vec<u32>)> {
    let mut out: Vec<(u64, Vec<u32>)> = b
        .active_iter()
        .map(|r| (r.seq_id, r.tokens.clone()))
        .collect();
    out.sort_by_key(|(s, _)| *s);
    out
}

#[test]
fn freeze_restore_produces_identical_token_stream() {
    // ── Reference: single-shot 8 steps.
    let mut ref_batcher = make_batcher(4);
    let a = admit(&mut ref_batcher, 20);
    let b = admit(&mut ref_batcher, 20);
    poll_n(&mut ref_batcher, 8);
    let ref_tokens = all_tokens(&ref_batcher);
    assert_eq!(ref_tokens.len(), 2);
    for (_, tokens) in &ref_tokens {
        assert_eq!(tokens.len(), 8, "reference should have 8 tokens per request");
    }

    // ── Handoff path: 4 steps on source, freeze, restore, 4
    //    more steps. Combined output MUST match the reference.
    let mut src_batcher = make_batcher(4);
    let a2 = admit(&mut src_batcher, 20);
    let b2 = admit(&mut src_batcher, 20);
    assert_eq!(a2, a, "admit ordering must match reference");
    assert_eq!(b2, b);
    poll_n(&mut src_batcher, 4);
    let mid_tokens = all_tokens(&src_batcher);

    // Freeze.
    let state = BatchState::capture_with_allocator_from_batcher(&src_batcher);
    let wire = serde_json::to_vec(&state).unwrap();

    // Ship (in-process — same bytes).
    let restored_state: BatchState = serde_json::from_slice(&wire).unwrap();
    let mut dst_batcher = restored_state.hydrate().unwrap();

    // Prove mid-state carried over exactly.
    let dst_mid_tokens = all_tokens(&dst_batcher);
    assert_eq!(mid_tokens, dst_mid_tokens);

    // Continue for 4 more steps on the destination.
    poll_n(&mut dst_batcher, 4);
    let dst_tokens = all_tokens(&dst_batcher);

    assert_eq!(
        dst_tokens, ref_tokens,
        "batch handoff must produce byte-identical token sequences vs single-shot reference"
    );
}

#[test]
fn stats_survive_multi_step_freeze_restore() {
    let mut b = make_batcher(4);
    let _ = admit(&mut b, 5);
    let _ = admit(&mut b, 5);
    poll_n(&mut b, 3);
    let orig = b.stats;

    let state = BatchState::capture_with_allocator_from_batcher(&b);
    let hydrated = state.hydrate().unwrap();
    assert_eq!(hydrated.stats, orig);
    // Continue and confirm counters keep advancing from the
    // restored value, not resetting.
    let mut hydrated = hydrated;
    poll_n(&mut hydrated, 2);
    assert!(hydrated.stats.total_tokens_sampled > orig.total_tokens_sampled);
}

#[test]
fn empty_batcher_serde_round_trip() {
    let b = make_batcher(2);
    let state = BatchState::capture_with_allocator_from_batcher(&b);
    let bytes = serde_json::to_vec(&state).unwrap();
    let back: BatchState = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(state, back);
    let h = back.hydrate().unwrap();
    assert_eq!(h.active_count(), 0);
    assert_eq!(h.next_seq(), 1);
}

#[test]
fn multiple_admits_after_hydrate_get_disjoint_seq_ids() {
    let mut b = make_batcher(8);
    let ids: Vec<u64> = (0..3).map(|_| admit(&mut b, 4)).collect();
    let state = BatchState::capture_with_allocator_from_batcher(&b);
    let mut h = state.hydrate().unwrap();
    let mut new_ids = Vec::new();
    for _ in 0..3 {
        new_ids.push(admit(&mut h, 4));
    }
    // Every new id > every restored id → no collisions.
    for restored in &ids {
        for new in &new_ids {
            assert_ne!(restored, new);
            assert!(new > restored);
        }
    }
}
