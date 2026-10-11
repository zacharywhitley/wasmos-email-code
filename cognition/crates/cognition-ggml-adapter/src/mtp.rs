//! §34 speculative-decoding wiring — llama.cpp's same-model MTP
//! (multi-token-prediction) drafter.
//!
//! # Scope
//!
//! Same-model MTP only. Works with models trained with an
//! MTP head (DeepSeek-V2, some Qwen2.5 variants); non-MTP
//! models cause `MtpSpeculative::new` to return `InitFailed`,
//! which surfaces here as `Ok(None)` so the caller transparently
//! falls back to the non-speculative decode path.
//!
//! Separate-draft-model speculative decoding (the "small draft
//! + large target" flavor most speculative-decoding literature
//! discusses) is a follow-on, blocked on llama-cpp-2 exposing
//! `common_speculative_*`.
//!
//! # Simplifications
//!
//! - **Greedy sampling only**: the MTP loop uses
//!   [`LlamaSampler::greedy`] regardless of the caller's
//!   temperature / top_p / top_k / seed. Reasons:
//!     1. `LlamaSampler::sample` accepts internally, so
//!        sampling multiple positions during a verify pass
//!        would pollute rep-penalty / grammar state that we
//!        can't cleanly walk back on rejection.
//!     2. Greedy is deterministic and stateless — the verify
//!        step just checks whether draft[i] == argmax(target
//!        logits at i).
//!   Callers who need temperature-controlled sampling must
//!   drop `GenerationOptions.speculative` for that generation.
//!
//! # KV persistence across `generate()` calls
//!
//! **Persistent MTP context landed** (previously per-call).
//! The [`PersistentMtp`] bundle lives on
//! [`crate::llama_cpp::LlamaCppSessionHandle::mtp`],
//! ouroboros-guarded so `MtpSpeculative<'model>` can share
//! the session's `Arc<LlamaModel>`. Life-cycle:
//!
//! - Lazy-init on first speculative generate() call —
//!   allocates target + draft `LlamaContext` once. That call
//!   uses `AddBos::Always` (session.is_fresh == true).
//! - Reused across subsequent generate() calls — same
//!   contexts, same KV cache. Continuation calls use
//!   `AddBos::Never` to avoid injecting a spurious BOS
//!   mid-conversation. `mtp.begin(&prompt_tokens)` drives
//!   the drafter's continuation semantics.
//! - `Session::reset` drops both the persistent context AND
//!   the persistent MTP bundle, matching the non-speculative
//!   path.
//! - `Session::snapshot` does NOT capture MTP state — a
//!   snapshot taken during a speculative session omits it;
//!   restore into a session that also uses speculative
//!   re-lazy-inits on the next generate().
//!
//! Alloc cost avoided per call: ~2× LlamaContext (KV cache
//! buffers scale with n_ctx × n_layer × n_head_kv × head_dim
//! × 2 for K+V × sizeof(fp16)).
//!
//! # Algorithm
//!
//! 1. Ensure the persistent MTP bundle exists (lazy-init on
//!    first call).
//! 2. Prefill the prompt tokens through the target context.
//! 3. `mtp.begin(&prompt_tokens)` to prime the drafter state.
//! 4. Sample the first output token from the target's last
//!    prefill position via the greedy sampler.
//! 5. Loop until `max_output_tokens` reached, EOG token seen,
//!    OR the caller-supplied [`cognition_llm::CancelSignal`]
//!    flips. Each iteration: cancel check → draft →
//!    batch-verify → count matches → sample correction →
//!    accept → emit → rewind KV. Cancel is polled between
//!    rounds, so a cancelled request abandons at most one MTP
//!    round of wasted work (bounded by `spec_config.n_max`
//!    tokens rather than a single token as on the non-
//!    speculative path — the trade for throughput).

use std::num::NonZeroU32;
use std::sync::Arc;

use cognition_llm::{
    FinishReason, GenerationError, GenerationEvent, GenerationOptions, SpeculativeConfig,
    TokenEvent, UsageEvent,
};
use cognition_llm::Tokenizer;

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::{AddBos, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::speculative::{MtpSpeculative, MtpSpeculativeError, MtpSpeculativeParams};
use llama_cpp_2::token::LlamaToken;
use ouroboros::self_referencing;

use crate::backend::GeneratedBatch;
use crate::llama_cpp::LlamaCppSessionHandle;

/// Self-referential bundle of `Arc<LlamaModel>` +
/// `MtpSpeculative<'model>`. Mirrors the shape of
/// `PersistentContext` (§1.6 KV persistence) but for the MTP
/// path. Storing this on the session handle avoids the
/// ~2×LlamaContext allocation cost per generate() call.
#[self_referencing]
pub(crate) struct PersistentMtp {
    model: Arc<LlamaModel>,
    #[borrows(model)]
    #[not_covariant]
    mtp: MtpSpeculative<'this>,
}

impl std::fmt::Debug for PersistentMtp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PersistentMtp(<opaque>)")
    }
}

// SAFETY: identical rationale to PersistentContext in
// llama_cpp.rs. LlamaContext holds raw C pointers that are
// !Send + !Sync by default, but llama.cpp's contract permits
// exclusive-access moves between threads, and the Backend
// trait's `&mut Session` discipline enforces that at the
// borrow-checker level.
unsafe impl Send for PersistentMtp {}
unsafe impl Sync for PersistentMtp {}

/// Attempt to run the MTP speculative decoding path for one
/// generate() call.
///
/// Reuses `session.mtp` when populated; lazy-initializes when
/// not. On `MtpSpeculative::InitFailed` (model isn't
/// MTP-capable) leaves `session.mtp` unset and returns
/// `Ok(None)` so the caller transparently falls through to
/// the non-speculative decode path.
///
/// Returns:
/// - `Ok(Some(batch))` — MTP path ran to completion;
///   `batch.draft_proposed` / `batch.draft_accepted` are
///   populated.
/// - `Ok(None)` — MTP init failed; caller should fall
///   through.
/// - `Err(...)` — downstream failure (tokenize, decode,
///   accept) that the caller should surface verbatim.
pub(crate) fn try_generate_mtp(
    backend: &LlamaBackend,
    model: &Arc<LlamaModel>,
    session: &mut LlamaCppSessionHandle,
    prompt: &str,
    options: &GenerationOptions,
    spec_config: SpeculativeConfig,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
    cancel: &cognition_llm::CancelSignal,
) -> Result<Option<GeneratedBatch>, GenerationError> {
    // Lazy-init the persistent MTP bundle if this session
    // hasn't opened one yet. On init failure (model isn't
    // MTP-capable) leave session.mtp None and short-circuit
    // with Ok(None) — caller falls through to the normal
    // decode path.
    if session.mtp.is_none() {
        match build_persistent_mtp(backend, model, session.max_context, spec_config)? {
            Some(pmtp) => session.mtp = Some(pmtp),
            None => return Ok(None),
        }
    }

    // Tokenize (through external tokenizer if wired, else
    // model.str_to_token). AddBos discipline mirrors §1.6's
    // non-speculative path: `AddBos::Always` on the FIRST
    // speculative generate() in this session (session.is_fresh
    // == true), `AddBos::Never` on continuations to avoid
    // injecting a spurious BOS mid-conversation. The MTP
    // context's internal seq-0 KV state persists across calls
    // via the PersistentMtp bundle, so continuation turns
    // land at the right slot without re-prefilling BOS.
    let add_bos = if session.is_fresh {
        AddBos::Always
    } else {
        AddBos::Never
    };
    let prompt_tokens: Vec<LlamaToken> = if let Some(tok) = tokenizer {
        use cognition_llm::EncodeOptions;
        tok.encode(prompt, &EncodeOptions::default())
            .map_err(|e| GenerationError::InvalidInput(format!("external tokenize: {e}")))?
            .into_iter()
            .map(|id| LlamaToken(id as i32))
            .collect()
    } else {
        model
            .str_to_token(prompt, add_bos)
            .map_err(|e| GenerationError::InvalidInput(format!("tokenize prompt: {e}")))?
    };
    if prompt_tokens.is_empty() {
        return Err(GenerationError::InvalidInput(
            "tokenizer produced 0 tokens for the prompt".into(),
        ));
    }
    let max_output_tokens = options
        .max_output_tokens
        .filter(|n| *n > 0)
        .unwrap_or(crate::llama_cpp::DEFAULT_MAX_OUTPUT_TOKENS);

    // Run the whole decode loop inside `with_mtp_mut`. The
    // ouroboros closure gives us `&mut MtpSpeculative` for
    // the loop's lifetime; the MtpSpeculative itself owns
    // both target + draft contexts.
    let bundle = session.mtp.as_mut().expect("just populated");
    let result = bundle.with_mtp_mut(|mtp| {
        run_mtp_decode(
            model,
            mtp,
            prompt_tokens,
            max_output_tokens,
            spec_config,
            cancel,
        )
    });
    let batch = match result {
        Ok(b) => b,
        // Graceful-fallback strengthening (2026-09-23): the
        // guarantee "non-MTP models fall through to non-
        // speculative" originally rested on
        // `MtpSpeculative::new` returning `InitFailed`.
        // Empirically some non-MTP models pass the init
        // probe (llama.cpp's MTP-head detection has false
        // positives on Qwen-family + SmolLM2 quantized
        // GGUFs) and only fail deeper in the draft/verify
        // loop with `Decode Error -1: n_tokens == 0`
        // (drafter returned zero-length or garbage tokens
        // batch.add rejected).  Rather than propagate that
        // as EngineFailure, drop the persistent MTP bundle
        // and return Ok(None) so the outer caller falls
        // through to `run_decode`.  Same graceful shape as
        // the InitFailed short-circuit above.
        Err(GenerationError::EngineFailure(msg))
            if is_mtp_probe_failure(&msg) =>
        {
            eprintln!(
                "mtp: probe passed init but failed at decode ({msg}); \
                 dropping bundle + falling through to non-speculative",
            );
            session.mtp = None;
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    // Successful decode ⇒ mark the session as no-longer-fresh
    // so the next generate() encodes with AddBos::Never. The
    // non-speculative path does the same on its own success
    // (see run_decode); mirror that behavior here so a
    // caller who alternates paths (speculative ↔
    // non-speculative) sees consistent BOS semantics.
    session.is_fresh = false;
    Ok(Some(batch))
}

/// Match the specific error-message shapes emitted by
/// `run_mtp_decode` when the drafter produced zero-usable
/// tokens or a batch llama.cpp rejects.  Kept as a
/// substring match rather than a typed variant because the
/// upstream error surface is `String`-formatted through
/// `llama_cpp_2::DecodeError::to_string()`.
fn is_mtp_probe_failure(msg: &str) -> bool {
    msg.contains("mtp verify decode")
        || msg.contains("mtp step decode")
        || msg.contains("mtp verify batch")
        || msg.contains("mtp step batch")
        || msg.contains("mtp draft")
}

fn build_persistent_mtp(
    backend: &LlamaBackend,
    model: &Arc<LlamaModel>,
    max_context: Option<u32>,
    spec_config: SpeculativeConfig,
) -> Result<Option<PersistentMtp>, GenerationError> {
    let params = MtpSpeculativeParams {
        n_max: spec_config.n_max.max(1) as i32,
        n_min: spec_config.n_min as i32,
        p_min: spec_config.p_min,
    };
    let mut ctx_params = LlamaContextParams::default();
    if let Some(cap) = max_context {
        if let Some(nz) = NonZeroU32::new(cap) {
            ctx_params = ctx_params.with_n_ctx(Some(nz));
        }
    }

    // Ouroboros bundle: Arc<LlamaModel> + MtpSpeculative<'model>.
    // The `mtp` field's constructor gets a &Arc<LlamaModel>
    // borrow it can use to allocate both contexts + init the
    // MTP helper.
    let backend_ref = backend;
    let arc_model = Arc::clone(model);
    // Capture the InitFailed short-circuit path separately
    // from other errors — try_new returns Result<PersistentMtp, E>
    // where E is our GenerationError, but InitFailed is a
    // "not fatal, fall through" signal we need to distinguish.
    // We route it through a dedicated marker error variant
    // then re-inspect on the outside.
    #[derive(Debug)]
    enum BuildErr {
        InitFailed,
        Real(GenerationError),
    }
    impl From<GenerationError> for BuildErr {
        fn from(e: GenerationError) -> Self {
            BuildErr::Real(e)
        }
    }

    let build_result: Result<PersistentMtp, BuildErr> =
        PersistentMtp::try_new(arc_model, |model_ref: &Arc<LlamaModel>| {
            let target_ctx = model_ref
                .new_context(backend_ref, ctx_params.clone())
                .map_err(|e| {
                    BuildErr::Real(GenerationError::EngineFailure(format!(
                        "mtp target ctx: {e}"
                    )))
                })?;
            let draft_ctx = model_ref
                .new_context(backend_ref, ctx_params.clone())
                .map_err(|e| {
                    BuildErr::Real(GenerationError::EngineFailure(format!(
                        "mtp draft ctx: {e}"
                    )))
                })?;
            MtpSpeculative::new(target_ctx, draft_ctx, params).map_err(|err| match err {
                MtpSpeculativeError::InitFailed => BuildErr::InitFailed,
                MtpSpeculativeError::InvalidParams => BuildErr::Real(
                    GenerationError::InvalidInput(format!(
                        "MTP speculative params rejected: {spec_config:?}"
                    )),
                ),
                other => BuildErr::Real(GenerationError::EngineFailure(format!(
                    "mtp init: {other}"
                ))),
            })
        });

    match build_result {
        Ok(pmtp) => Ok(Some(pmtp)),
        Err(BuildErr::InitFailed) => Ok(None),
        Err(BuildErr::Real(e)) => Err(e),
    }
}

fn run_mtp_decode(
    model: &LlamaModel,
    mtp: &mut MtpSpeculative<'_>,
    prompt_tokens: Vec<LlamaToken>,
    max_output_tokens: u32,
    spec_config: SpeculativeConfig,
    cancel: &cognition_llm::CancelSignal,
) -> Result<GeneratedBatch, GenerationError> {
    let input_tokens = prompt_tokens.len() as u64;
    mtp.begin(&prompt_tokens)
        .map_err(|e| GenerationError::EngineFailure(format!("mtp begin: {e}")))?;

    let mut sampler = LlamaSampler::greedy();
    let n_prompt = prompt_tokens.len();
    let mut batch = LlamaBatch::new(n_prompt.max(spec_config.n_max as usize + 1), 1);
    for (i, tok) in prompt_tokens.iter().enumerate() {
        let is_last = i + 1 == n_prompt;
        batch
            .add(*tok, i as i32, &[0], is_last)
            .map_err(|e| GenerationError::ContextOverflow(format!("mtp prefill batch: {e}")))?;
    }
    mtp.target_context_mut()
        .decode(&mut batch)
        .map_err(|e| GenerationError::EngineFailure(format!("mtp prefill decode: {e}")))?;

    let mut id_last =
        sampler.sample(mtp.target_context(), (batch.n_tokens() - 1) as i32);
    sampler.accept(id_last);
    let mut n_past = n_prompt as i32;

    let mut events: Vec<GenerationEvent> =
        Vec::with_capacity(max_output_tokens as usize + 2);
    let mut output_tokens: u64 = 0;
    let mut draft_proposed: u64 = 0;
    let mut draft_accepted: u64 = 0;
    let mut finish = FinishReason::Length;
    let mut all_tokens = prompt_tokens;

    if push_token(&mut events, model, id_last)? {
        finish = FinishReason::Stop;
    } else {
        output_tokens += 1;
        all_tokens.push(id_last);
        n_past += 1;
    }

    while finish == FinishReason::Length && output_tokens < max_output_tokens as u64 {
        // Mid-decode cancel check (§50) — poll before each
        // draft/verify cycle. The wasted-work window is one
        // MTP round (draft + verify pass), which is bounded by
        // `spec_config.n_max` tokens rather than a single
        // token like the non-speculative path. That's the
        // trade for the throughput gain speculative decode
        // provides; both paths leave the KV cache consistent
        // (this loop body ends with a kv_cache_seq_rm that
        // aligns state to n_past).
        if cancel.is_cancelled() {
            finish = FinishReason::Cancelled;
            break;
        }
        let drafts = mtp
            .draft(n_past - 1, id_last, &all_tokens)
            .map_err(|e| GenerationError::EngineFailure(format!("mtp draft: {e}")))?;

        if drafts.is_empty() {
            batch.clear();
            batch
                .add(id_last, n_past, &[0], true)
                .map_err(|e| {
                    GenerationError::ContextOverflow(format!("mtp step batch: {e}"))
                })?;
            mtp.target_context_mut()
                .decode(&mut batch)
                .map_err(|e| GenerationError::EngineFailure(format!("mtp step decode: {e}")))?;
            let sampled = sampler.sample(mtp.target_context(), 0);
            sampler.accept(sampled);
            if push_token(&mut events, model, sampled)? {
                finish = FinishReason::Stop;
                break;
            }
            output_tokens += 1;
            all_tokens.push(sampled);
            id_last = sampled;
            n_past += 1;
            continue;
        }

        draft_proposed = draft_proposed.saturating_add(drafts.len() as u64);

        batch.clear();
        for (i, d) in drafts.iter().enumerate() {
            batch
                .add(*d, n_past + i as i32, &[0], true)
                .map_err(|e| {
                    GenerationError::ContextOverflow(format!("mtp verify batch: {e}"))
                })?;
        }
        mtp.target_context_mut()
            .decode(&mut batch)
            .map_err(|e| GenerationError::EngineFailure(format!("mtp verify decode: {e}")))?;

        let mut accepted = 0u16;
        let mut correction: Option<LlamaToken> = None;
        for (i, d) in drafts.iter().enumerate() {
            let sampled = sampler.sample(mtp.target_context(), i as i32);
            sampler.accept(sampled);
            if sampled == *d {
                accepted += 1;
            } else {
                correction = Some(sampled);
                break;
            }
        }

        if correction.is_none() && (accepted as usize) == drafts.len() {
            let bonus_idx = drafts.len().saturating_sub(1) as i32;
            let bonus = sampler.sample(mtp.target_context(), bonus_idx);
            sampler.accept(bonus);
            correction = Some(bonus);
        }

        draft_accepted = draft_accepted.saturating_add(accepted as u64);

        mtp.accept(accepted)
            .map_err(|e| GenerationError::EngineFailure(format!("mtp accept: {e}")))?;

        for i in 0..(accepted as usize) {
            let t = drafts[i];
            if push_token(&mut events, model, t)? {
                finish = FinishReason::Stop;
                break;
            }
            output_tokens += 1;
            all_tokens.push(t);
            n_past += 1;
            id_last = t;
            if output_tokens >= max_output_tokens as u64 {
                break;
            }
        }
        if finish == FinishReason::Stop {
            break;
        }

        if let Some(corr) = correction {
            if output_tokens < max_output_tokens as u64 {
                if push_token(&mut events, model, corr)? {
                    finish = FinishReason::Stop;
                    break;
                }
                output_tokens += 1;
                all_tokens.push(corr);
                n_past += 1;
                id_last = corr;
            }
        }

        let n_past_u32 = u32::try_from(n_past).map_err(|_| {
            GenerationError::ContextOverflow("n_past negative or overflow".into())
        })?;
        mtp.target_context_mut()
            .kv_cache_seq_rm(0, Some(n_past_u32), None)
            .map_err(|e| GenerationError::EngineFailure(format!("mtp kv rewind: {e}")))?;
    }

    events.push(GenerationEvent::Usage(UsageEvent {
        input_tokens,
        output_tokens,
    }));
    events.push(GenerationEvent::Finish(finish));

    Ok(GeneratedBatch {
        input_tokens,
        output_tokens,
        events,
        draft_proposed,
        draft_accepted,
    })
}

/// Emit a token as a `Token` event. Returns `Ok(true)` when
/// the token is EOG (caller should stop emitting further
/// tokens).
fn push_token(
    events: &mut Vec<GenerationEvent>,
    model: &LlamaModel,
    token: LlamaToken,
) -> Result<bool, GenerationError> {
    if model.is_eog_token(token) {
        return Ok(true);
    }
    let piece = model
        .token_to_piece_bytes(
            token,
            crate::llama_cpp::TOKEN_PIECE_BUFFER,
            /* special */ false,
            None,
        )
        .map_err(|e| GenerationError::EngineFailure(format!("token_to_piece: {e}")))?;
    events.push(GenerationEvent::Token(TokenEvent {
        token: token.0 as u32,
        piece,
    }));
    Ok(false)
}
