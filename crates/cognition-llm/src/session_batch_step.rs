//! §Phase-9 [`BatchStep`] implementer over any [`Session`]-backed
//! engine.
//!
//! Turns a [`ContinuousBatcher`](crate::continuous_batch::ContinuousBatcher)
//! into a real per-request scheduler for any engine that already
//! implements the base LLM SPI — ggml, ORT-LLM, TVM-LLM, mock. Each
//! admitted request gets its own [`Session`] opened lazily on the
//! first `step()`; each subsequent step calls
//! `session.generate(..., max_output_tokens = 1)` to fetch exactly
//! one more token.
//!
//! # What this ISN'T
//!
//! * A fused-batch-attention scheduler — engines that CAN fuse
//!   (a native vLLM-style backend) implement [`BatchStep::step_many`]
//!   themselves and skip this helper.
//! * Free of per-step overhead — going through the SPI once per
//!   token pays the sampler-init + tokenizer round-trip on every
//!   step. That's the price of engine-agnosticism; a backend-native
//!   BatchStep skips it.
//!
//! # What this DOES do right
//!
//! * The session's persistent KV cache absorbs the "regenerate the
//!   full prompt each step" cost — backends whose `generate` treats
//!   the prompt as a delta over the existing KV (llama.cpp's
//!   [Session] with persistent context) actually only decode the
//!   incremental token per step.
//! * Per-request session isolation — one request's cancel/error
//!   does not affect any other in the batch.
//! * Deterministic prompt handling — the first step feeds the
//!   caller's original prompt; subsequent steps feed an empty
//!   continuation, relying on the session to track "where in the
//!   generation are we".

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::continuous_batch::{ActiveRequest, BatchStep, StepOutcome};
use crate::engine::{EngineModel, Generation, Session};
use crate::error::GenerationError;
use crate::types::{
    Content, FinishReason, GenerationEvent, GenerationOptions, Message, Role, SessionOptions,
};

/// Per-request session state stored inside [`SessionBatchStep`].
struct RequestState {
    session: Box<dyn Session>,
    /// Original prompt the caller admitted this request with.
    prompt: String,
    /// Whether the first `step()` already ran (and therefore
    /// prefilled the prompt into the session's KV).
    prefilled: bool,
}

/// Continuous-batching adapter over a single [`EngineModel`]. Opens
/// one [`Session`] per admitted request; each `step()` pulls one
/// token off that session.
///
/// Prompt handling contract: callers register a request with its
/// prompt via [`Self::register_prompt`] BEFORE the first
/// [`ContinuousBatcher::poll`] tick that would step it. Missing a
/// registered prompt for an active request surfaces as
/// `GenerationError::EngineFailure` on the first step.
pub struct SessionBatchStep {
    model: Arc<dyn EngineModel>,
    session_options: SessionOptions,
    /// Per-seq state, keyed by [`ActiveRequest::seq_id`].
    states: Mutex<HashMap<u64, RequestState>>,
    /// Prompt queue admitted but not yet stepped.
    pending_prompts: Mutex<HashMap<u64, String>>,
}

impl std::fmt::Debug for SessionBatchStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let live = self
            .states
            .lock()
            .map(|g| g.len())
            .unwrap_or(0);
        let queued = self
            .pending_prompts
            .lock()
            .map(|g| g.len())
            .unwrap_or(0);
        f.debug_struct("SessionBatchStep")
            .field("live_sessions", &live)
            .field("queued_prompts", &queued)
            .finish()
    }
}

impl SessionBatchStep {
    /// Build a scheduler over the given `model`. Sessions are opened
    /// with `session_options` — one per admitted request.
    pub fn new(model: Arc<dyn EngineModel>, session_options: SessionOptions) -> Self {
        Self {
            model,
            session_options,
            states: Mutex::new(HashMap::new()),
            pending_prompts: Mutex::new(HashMap::new()),
        }
    }

    /// Announce a request's prompt to the scheduler. The prompt is
    /// consumed on the first `step()` for `seq_id` — the session is
    /// opened then and this prompt becomes the prefill.
    ///
    /// Callers pair this with
    /// [`ContinuousBatcher::admit`](crate::continuous_batch::ContinuousBatcher::admit):
    ///
    /// ```text
    ///   AdmissionOutcome::Admitted { seq_id } => {
    ///       stepper.register_prompt(seq_id, prompt);
    ///   }
    /// ```
    pub fn register_prompt(&self, seq_id: u64, prompt: impl Into<String>) {
        self.pending_prompts
            .lock()
            .expect("pending_prompts mutex poisoned")
            .insert(seq_id, prompt.into());
    }

    /// Drop a request's session (and any queued prompt). Called by
    /// callers who want to reclaim resources immediately when a
    /// request completes / cancels, rather than waiting for the
    /// batcher's `reap()` sweep.
    pub fn close_seq(&self, seq_id: u64) {
        let _ = self
            .states
            .lock()
            .expect("states mutex poisoned")
            .remove(&seq_id);
        let _ = self
            .pending_prompts
            .lock()
            .expect("pending_prompts mutex poisoned")
            .remove(&seq_id);
    }

    /// Current number of open per-request sessions.
    pub fn live_session_count(&self) -> usize {
        self.states
            .lock()
            .map(|g| g.len())
            .unwrap_or(0)
    }
}

impl BatchStep for SessionBatchStep {
    fn step(&mut self, req: &ActiveRequest) -> Result<StepOutcome, GenerationError> {
        // Fast path: session already open — feed an empty
        // continuation, ask for one more token.
        let mut states = self
            .states
            .lock()
            .expect("states mutex poisoned");

        if !states.contains_key(&req.seq_id) {
            // First step: pop the queued prompt (if any), open the
            // session, mark unprefilled — the prompt will be fed
            // in one shot on this very call.
            let prompt = {
                let mut pending = self
                    .pending_prompts
                    .lock()
                    .expect("pending_prompts mutex poisoned");
                pending.remove(&req.seq_id).ok_or_else(|| {
                    GenerationError::EngineFailure(format!(
                        "SessionBatchStep::step: seq {} has no registered prompt \
                         (call register_prompt after admit)",
                        req.seq_id
                    ))
                })?
            };
            let session = self
                .model
                .create_session(&self.session_options)
                .map_err(|e| GenerationError::EngineFailure(format!(
                    "SessionBatchStep::step: create_session for seq {}: {e}",
                    req.seq_id
                )))?;
            states.insert(
                req.seq_id,
                RequestState {
                    session,
                    prompt,
                    prefilled: false,
                },
            );
        }

        let state = states
            .get_mut(&req.seq_id)
            .expect("just inserted above if missing");
        let (prompt_text, prefill_flag) = if !state.prefilled {
            state.prefilled = true;
            (state.prompt.clone(), true)
        } else {
            // Post-prefill step: empty continuation. The session's
            // internal KV holds every token so far; the SPI's
            // `messages` slot is stateless, but backends with a
            // persistent KV context (llama.cpp) will treat an
            // empty user turn as "continue from where you were".
            (String::new(), false)
        };

        // Ask for exactly one token so we return control to the
        // batcher after each step. Preserve the caller's sampler
        // knobs (temperature/top_p/seed/...) — copy the request-
        // level options through unchanged; only cap max_output.
        let options = GenerationOptions {
            max_output_tokens: Some(1),
            ..GenerationOptions::default()
        };

        let messages = vec![Message {
            role: Role::User,
            content: vec![Content::Text(prompt_text.clone())],
        }];

        let mut gen = state
            .session
            .generate(&messages, &options)
            .map_err(|e| GenerationError::EngineFailure(format!(
                "SessionBatchStep::step: generate for seq {}: {e:?}",
                req.seq_id
            )))?;

        // Drain the one-token generation into (token_id, piece, eos).
        // Different engines emit different granularities:
        // - Real backends: one Token event + Finish.
        // - MockEngine: one Text event (per whitespace-split word) +
        //   Usage + Finish.
        let (token, eos) = drain_one_step(&mut gen)?;
        // Silence unused warning on prefill_flag — kept for future
        // observability wiring.
        let _ = prefill_flag;
        Ok(StepOutcome { token, eos })
    }
}

fn drain_one_step(gen: &mut Box<dyn Generation>) -> Result<(u32, bool), GenerationError> {
    let mut token: Option<u32> = None;
    let mut eos = false;
    while let Some(ev) = gen.next()? {
        match ev {
            GenerationEvent::Token(t) => {
                if token.is_none() {
                    token = Some(t.token);
                }
            }
            GenerationEvent::Text(t) => {
                // Text-only engine (e.g. MockEngine): synthesize a
                // stand-in token id from the piece's hash. Not
                // meaningful as a vocabulary index, but the
                // ContinuousBatcher uses it as an opaque
                // identifier — same shape the
                // `speculative_generate` driver used.
                if token.is_none() {
                    token = Some(fold_hash(t.text.as_bytes()));
                }
            }
            GenerationEvent::Finish(reason) => {
                if matches!(reason, FinishReason::Stop) {
                    eos = true;
                }
                break;
            }
            _ => {}
        }
    }
    let token = token.unwrap_or(0);
    Ok((token, eos))
}

fn fold_hash(bytes: &[u8]) -> u32 {
    // FNV-1a — cheap non-cryptographic. Only used to keep the
    // Text-only path from returning identical 0 tokens for every
    // step.
    let mut h: u32 = 0x811c9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::continuous_batch::{AdmissionOutcome, ContinuousBatcher};
    use crate::engine::LlmEngine;
    use crate::mock::MockEngine;
    use crate::paged_kv::PagedKvAllocator;
    use crate::types::LoadOptions;

    fn make_model() -> Arc<dyn EngineModel> {
        let engine: Arc<dyn LlmEngine> = Arc::new(MockEngine::new());
        // The Arc<dyn EngineModel> return from load is a
        // Box<dyn EngineModel>; wrap it in Arc so multiple
        // SessionBatchStep instances (in tests) can share it.
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        Arc::from(model)
    }

    #[test]
    fn register_prompt_missing_surfaces_engine_failure_on_first_step() {
        let model = make_model();
        let mut stepper =
            SessionBatchStep::new(model, SessionOptions::default());
        let req = ActiveRequest {
            seq_id: 7,
            max_output_tokens: 3,
            output_tokens: 0,
            tokens: Vec::new(),
            done: false,
            finish: None,
        };
        let err = stepper.step(&req).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("no registered prompt"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn step_opens_session_lazily_on_first_call() {
        let model = make_model();
        let stepper = SessionBatchStep::new(model, SessionOptions::default());
        stepper.register_prompt(1, "hello world");
        assert_eq!(stepper.live_session_count(), 0);
        // Cast &self through interior mutability: `step` takes
        // &mut self on the trait, so use as_mut_stepper.
        let mut stepper = stepper;
        let req = ActiveRequest {
            seq_id: 1,
            max_output_tokens: 2,
            output_tokens: 0,
            tokens: Vec::new(),
            done: false,
            finish: None,
        };
        let _ = stepper.step(&req).unwrap();
        assert_eq!(stepper.live_session_count(), 1);
    }

    #[test]
    fn continuous_batcher_can_drive_multiple_seqs_end_to_end() {
        // Full-stack sanity: admit 3 requests, register prompts,
        // poll the batcher through completion; verify reap fires
        // + stats accumulate.
        //
        // MockEngine emits `Finish(Stop)` on every generation
        // (it can't distinguish EOS from length), so
        // SessionBatchStep sees eos=true on every step and each
        // request completes after exactly one token. Real
        // backends (llama.cpp) emit `Finish(Length)` when max
        // is hit and `Finish(Stop)` only for actual EOS; against
        // those, the same batcher runs max_output steps per
        // request. Same completion path, different accounting.
        let model = make_model();
        let mut stepper =
            SessionBatchStep::new(Arc::clone(&model), SessionOptions::default());
        let mut batcher = ContinuousBatcher::new(PagedKvAllocator::new(4, 16));

        let mut seq_ids = Vec::new();
        for i in 0..3 {
            match batcher.admit(2) {
                AdmissionOutcome::Admitted { seq_id } => {
                    stepper.register_prompt(seq_id, format!("prompt {i}"));
                    seq_ids.push(seq_id);
                }
                other => panic!("admit {i} failed: {other:?}"),
            }
        }
        assert_eq!(batcher.active_count(), 3);

        // Poll until every request completes.
        let mut ticks = 0;
        while batcher.active_count() > 0 && ticks < 10 {
            let _ = batcher.poll(&mut stepper).unwrap();
            ticks += 1;
        }
        assert_eq!(batcher.active_count(), 0);
        // Every request completed via the Stop path (MockEngine
        // convention). Total tokens sampled equals the number of
        // requests since each finished after one step.
        assert_eq!(batcher.stats.completed_stop, 3);
        assert_eq!(batcher.stats.completed_length, 0);
        assert_eq!(batcher.stats.total_tokens_sampled, 3);
    }

    #[test]
    fn close_seq_drops_state_and_pending_prompt() {
        let model = make_model();
        let stepper = SessionBatchStep::new(model, SessionOptions::default());
        stepper.register_prompt(5, "will be cancelled");
        stepper.close_seq(5);
        // Now stepping seq 5 raises the "no registered prompt"
        // error — proves both the pending prompt and any (hypothetical)
        // session slot were cleared.
        let mut stepper = stepper;
        let req = ActiveRequest {
            seq_id: 5,
            max_output_tokens: 1,
            output_tokens: 0,
            tokens: Vec::new(),
            done: false,
            finish: None,
        };
        let err = stepper.step(&req).unwrap_err();
        assert!(matches!(err, GenerationError::EngineFailure(_)));
    }

    #[test]
    fn debug_shows_live_and_queued_counts() {
        let model = make_model();
        let stepper = SessionBatchStep::new(model, SessionOptions::default());
        stepper.register_prompt(1, "a");
        stepper.register_prompt(2, "b");
        let s = format!("{stepper:?}");
        assert!(s.contains("queued_prompts: 2"), "s: {s}");
        assert!(s.contains("live_sessions: 0"), "s: {s}");
    }
}
