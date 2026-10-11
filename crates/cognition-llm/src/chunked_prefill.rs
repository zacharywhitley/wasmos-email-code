//! §27 Chunked prefill — split long prompts into fixed-size
//! prefill chunks that share compute with active decode
//! requests.
//!
//! # Why chunked prefill
//!
//! A naive prefill runs the entire prompt through the model as
//! one giant forward pass, blocking every other request until it
//! finishes. vLLM's insight: at each schedule step, mix a
//! bounded number of prefill *chunks* with active decode steps,
//! amortizing the prefill compute across the schedule window
//! without starving decode.
//!
//! # What ships here
//!
//! * [`ChunkedPrefillPolicy`] — sizing knobs (chunk tokens,
//!   max concurrent prefill, decode reservation).
//! * [`PrefillWork`] — one live prefill request's remaining
//!   token count + running position.
//! * [`ChunkedPrefillScheduler`] — decides at each step which
//!   prefill work should advance and by how many tokens,
//!   respecting the policy's ceilings + reserving budget for
//!   active decode.
//!
//! Engine-agnostic — the scheduler never touches tensor data.
//! A backend integrates by (a) enqueueing prompts, (b) at each
//! step calling `next_chunk_batch` for prefill work + running
//! the returned slices, (c) reporting completion. This slots
//! next to [`crate::continuous_batch::ContinuousBatcher`].

use serde::{Deserialize, Serialize};

/// Policy governing how prefill work is chunked + scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChunkedPrefillPolicy {
    /// Max prefill tokens processed in a single schedule step,
    /// summed across ALL prefill work in that step.
    pub tokens_per_step: u32,
    /// Max concurrent prefill work items — a ceiling on how
    /// many requests can be simultaneously mid-prefill.
    pub max_concurrent_prefill: u32,
    /// Guaranteed reservation for decode. If this many tokens
    /// worth of the step budget are already committed to decode,
    /// no prefill chunk is scheduled that step.
    pub decode_reservation_tokens: u32,
}

impl Default for ChunkedPrefillPolicy {
    fn default() -> Self {
        // Sensible defaults matching vLLM's chunk_size=512 shape.
        Self {
            tokens_per_step: 512,
            max_concurrent_prefill: 8,
            decode_reservation_tokens: 128,
        }
    }
}

/// One live prefill request's state.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefillWork {
    /// Caller-supplied request id — the scheduler surfaces this
    /// back on each scheduled chunk.
    pub request_id: u64,
    /// Total prompt tokens.
    pub total_tokens: u32,
    /// Tokens already prefilled. `total_tokens - processed` is
    /// the remaining work.
    pub processed: u32,
}

impl PrefillWork {
    pub fn new(request_id: u64, total_tokens: u32) -> Self {
        Self {
            request_id,
            total_tokens,
            processed: 0,
        }
    }

    /// Remaining prefill token count.
    pub fn remaining(&self) -> u32 {
        self.total_tokens.saturating_sub(self.processed)
    }

    /// True once every token has been prefilled.
    pub fn is_complete(&self) -> bool {
        self.processed >= self.total_tokens
    }
}

/// One scheduled prefill chunk — the caller executes exactly
/// `tokens` of prefill for `request_id`, starting at
/// `start_offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledChunk {
    pub request_id: u64,
    /// Absolute token offset (0-indexed) into the prompt where
    /// this chunk starts.
    pub start_offset: u32,
    /// Number of tokens to prefill in this step.
    pub tokens: u32,
}

/// The scheduler proper.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkedPrefillScheduler {
    policy: ChunkedPrefillPolicy,
    active: Vec<PrefillWork>,
}

impl ChunkedPrefillScheduler {
    pub fn new(policy: ChunkedPrefillPolicy) -> Self {
        Self {
            policy,
            active: Vec::new(),
        }
    }

    pub fn policy(&self) -> &ChunkedPrefillPolicy {
        &self.policy
    }

    /// True when a new request cannot be admitted — active
    /// count already at ceiling.
    pub fn at_capacity(&self) -> bool {
        self.active.len() >= self.policy.max_concurrent_prefill as usize
    }

    /// Enqueue a new prefill request. Returns `Err(request_id)`
    /// when the scheduler is at concurrent-prefill capacity.
    pub fn enqueue(&mut self, request_id: u64, total_tokens: u32) -> Result<(), u64> {
        if self.at_capacity() {
            return Err(request_id);
        }
        self.active.push(PrefillWork::new(request_id, total_tokens));
        Ok(())
    }

    /// Number of active prefill requests.
    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// Compute the next batch of prefill chunks given the tokens
    /// already committed to decode this step.
    ///
    /// Returns an empty vec when decode has already claimed at
    /// least `decode_reservation_tokens` of the step budget (or
    /// there's no active prefill work). Otherwise splits the
    /// remaining step budget across active prefill work in
    /// round-robin order.
    pub fn next_chunk_batch(&self, decode_tokens_this_step: u32) -> Vec<ScheduledChunk> {
        if self.active.is_empty() {
            return Vec::new();
        }
        if self.policy.decode_reservation_tokens > 0
            && decode_tokens_this_step >= self.policy.decode_reservation_tokens
        {
            return Vec::new();
        }
        let remaining_step_budget = self
            .policy
            .tokens_per_step
            .saturating_sub(decode_tokens_this_step);
        if remaining_step_budget == 0 {
            return Vec::new();
        }
        // Distribute the budget round-robin across active work.
        let per_request_ceiling = remaining_step_budget
            .max(1)
            .div_ceil(self.active.len() as u32);
        let mut chunks = Vec::new();
        let mut spent = 0u32;
        for work in &self.active {
            let rem = work.remaining();
            if rem == 0 {
                continue;
            }
            let available = remaining_step_budget.saturating_sub(spent);
            if available == 0 {
                break;
            }
            let take = rem.min(per_request_ceiling).min(available);
            if take == 0 {
                continue;
            }
            chunks.push(ScheduledChunk {
                request_id: work.request_id,
                start_offset: work.processed,
                tokens: take,
            });
            spent += take;
        }
        chunks
    }

    /// Record that a scheduled chunk finished. Advances the
    /// prefill's `processed` count and drops the request from
    /// the active set when it's complete.
    pub fn commit_chunk(&mut self, chunk: &ScheduledChunk) {
        if let Some(w) = self.active.iter_mut().find(|w| w.request_id == chunk.request_id) {
            w.processed = (w.processed + chunk.tokens).min(w.total_tokens);
        }
        self.active.retain(|w| !w.is_complete());
    }

    /// Number of tokens still to prefill across every active
    /// request. Useful for a caller sizing its next batch.
    pub fn total_remaining(&self) -> u64 {
        self.active.iter().map(|w| w.remaining() as u64).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_matches_vllm_shape() {
        let p = ChunkedPrefillPolicy::default();
        assert_eq!(p.tokens_per_step, 512);
        assert_eq!(p.max_concurrent_prefill, 8);
        assert_eq!(p.decode_reservation_tokens, 128);
    }

    #[test]
    fn work_tracks_remaining() {
        let mut w = PrefillWork::new(1, 1000);
        assert_eq!(w.remaining(), 1000);
        w.processed = 250;
        assert_eq!(w.remaining(), 750);
        w.processed = 1000;
        assert!(w.is_complete());
    }

    #[test]
    fn enqueue_respects_capacity() {
        let mut s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy {
            max_concurrent_prefill: 2,
            ..Default::default()
        });
        assert!(s.enqueue(1, 100).is_ok());
        assert!(s.enqueue(2, 100).is_ok());
        assert!(s.at_capacity());
        assert_eq!(s.enqueue(3, 100), Err(3));
    }

    #[test]
    fn next_chunk_empty_when_no_work() {
        let s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy::default());
        assert!(s.next_chunk_batch(0).is_empty());
    }

    #[test]
    fn next_chunk_empty_when_decode_over_reservation() {
        let mut s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy::default());
        s.enqueue(1, 5000).unwrap();
        assert!(s.next_chunk_batch(300).is_empty()); // > 128
    }

    #[test]
    fn next_chunk_splits_budget_round_robin() {
        let mut s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy {
            tokens_per_step: 512,
            max_concurrent_prefill: 8,
            decode_reservation_tokens: 128,
        });
        s.enqueue(1, 2000).unwrap();
        s.enqueue(2, 2000).unwrap();
        // Decode has taken 100 tokens, leaving 412 for prefill.
        let batch = s.next_chunk_batch(100);
        assert_eq!(batch.len(), 2);
        let sum: u32 = batch.iter().map(|c| c.tokens).sum();
        assert!(sum <= 412);
        assert_eq!(batch[0].request_id, 1);
        assert_eq!(batch[1].request_id, 2);
    }

    #[test]
    fn commit_advances_and_completes() {
        let mut s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy {
            tokens_per_step: 300,
            max_concurrent_prefill: 1,
            decode_reservation_tokens: 0,
        });
        s.enqueue(1, 500).unwrap();
        let batch = s.next_chunk_batch(0);
        assert_eq!(batch[0].tokens, 300);
        s.commit_chunk(&batch[0]);
        assert_eq!(s.total_remaining(), 200);
        let next = s.next_chunk_batch(0);
        assert_eq!(next[0].tokens, 200);
        s.commit_chunk(&next[0]);
        assert_eq!(s.active_count(), 0);
    }

    #[test]
    fn chunk_respects_remaining_tokens() {
        let mut s = ChunkedPrefillScheduler::new(ChunkedPrefillPolicy {
            tokens_per_step: 1024,
            max_concurrent_prefill: 1,
            decode_reservation_tokens: 0,
        });
        s.enqueue(1, 200).unwrap();
        let batch = s.next_chunk_batch(0);
        assert_eq!(batch[0].tokens, 200); // never overruns remaining
    }

    #[test]
    fn policy_serde_roundtrip() {
        let p = ChunkedPrefillPolicy::default();
        let s = serde_json::to_string(&p).unwrap();
        let back: ChunkedPrefillPolicy = serde_json::from_str(&s).unwrap();
        assert_eq!(back, p);
    }
}
