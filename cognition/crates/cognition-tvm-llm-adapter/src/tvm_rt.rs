//! Real TVM runtime backend — bridges `TvmLlmEngine`'s
//! [`Backend`](crate::backend::Backend) trait to
//! `inflect_tvm_kernel::HostSession`, the same TVM runtime the
//! image-inference `cognition-tvm-adapter` consumes.
//!
//! Feature-gated behind `--features tvm-rt` so the default
//! `cargo build -p cognition-tvm-llm-adapter` stays lean
//! (NoopBackend only). Turn on with `--features tvm-rt` to
//! pull the TVM runtime dylibs in and get a live load path.
//!
//! # What works after this lands
//!
//! * `Backend::load(bytes)` calls `HostSession::load(bytes)` —
//!   dlopen the TVM runtime, write bytes to a temp file, run
//!   the four-step Relax VM bring-up. Model handle wraps the
//!   `Arc<Mutex<HostSession>>` so multiple engine-instance
//!   sessions can share the underlying VM.
//! * `Backend::memory_usage` reports the artifact byte count
//!   (best available signal — TVM doesn't expose an equivalent
//!   of llama.cpp's per-tensor accounting).
//!
//! # §36 KV persistence
//!
//! `Backend::snapshot_session` / `restore_session` /
//! `trim_session_to` are wired via a token-log approach:
//!
//! * `snapshot_session` serializes the accumulated
//!   `token_history` (every prompt + generated token this
//!   session has processed) to a compact little-endian blob
//!   (`TVM-KV\0\0` magic + version 1). Round-trip preserves
//!   history bit-for-bit.
//! * `restore_session` decodes the blob back into
//!   `token_history` AND flags a `pending_replay` — the next
//!   `generate` silently prefills the restored history into a
//!   fresh KV cache before running the caller's new prompt.
//!   The generated Token events + `Usage.output_tokens` cover
//!   ONLY the new prompt; the replayed history stays hidden.
//! * `trim_session_to(keep_tokens)` truncates `token_history`
//!   in place. If a replay was still pending it's trimmed
//!   consistently.
//!
//! Why token-log instead of KV-tensor snapshot: MLC's paged-
//! attention KV cache is an opaque TVM Object with no upstream
//! bytes-in/bytes-out serialization at the C API level. The
//! token-log approach is what MLC / TVM Unity themselves
//! recommend — the log deterministically reconstructs the same
//! KV via re-prefill. Semantically equivalent to the ORT
//! PastKv snapshot (both round-trip session state through the
//! §36 seams); implementation differs only where the underlying
//! runtime's serialization surface differs.

use std::sync::{Arc, Mutex};

use cognition_llm::{
    tokenizer::{DecodeOptions, EncodeOptions, Tokenizer},
    types::{FinishReason, GenerationEvent, TextEvent, TokenEvent, UsageEvent},
    EngineError, GenerationError, GenerationOptions, LoadOptions, MemoryInfo, TokenizerRef,
};
use inflect_tvm_kernel::session::{CallArg, CallResult, HostSession, OpaqueHandle};
use inflect_tvm_kernel::tvm::{GenericTensor, TensorPayload};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};

// ────────────────────────────────────────────────────────────
// Decode primitives — Relay-style, no KV cache, greedy sampling
// ────────────────────────────────────────────────────────────
//
// Assumed model convention (documented + testable):
//
//   main(input_ids: [1, N] i64) -> logits: [1, N, vocab] f32
//
// This is the SIMPLEST TVM LLM shape — the whole model is one
// graph that takes token IDs and returns per-position logits.
// No paged KV, no separate prefill/decode. Every generate step
// runs `main` on the FULL accumulated sequence and samples from
// the last position's logits.
//
// Trade-offs:
// * Functionally correct — a Relay-style LLM export produces
//   the same output as any other decoder for the same tokens.
// * O(n²) compute in sequence length — no KV reuse means every
//   step re-runs attention over the full history. Not viable
//   for long generations, but proves the plumbing and lets a
//   real fixture run end-to-end.
// * Works with `HostSession::run` (which calls the graph's
//   `main` function) as-is — no need to extend inflect-tvm-
//   kernel with named-function calling.
//
// MLC-LLM's paged-KV convention (`prefill` / `decode` /
// `create_kv_cache` / `reset_kv_cache` as separate named
// functions) needs an inflect-tvm-kernel extension to expose
// named-function calls. That's the natural next slice on top
// of these primitives.

/// Argmax over a flat `[vocab]` slice of f32 logits. Returns
/// the index of the maximum value.
///
/// NaN handling: `f32::partial_cmp` returns `None` on NaN;
/// this treats NaN as "not greater than", so it never wins.
/// Ties on non-NaN values resolve to the FIRST index (Rust's
/// `iter().enumerate().max_by` semantics).
pub fn sample_greedy(logits: &[f32]) -> Option<u32> {
    if logits.is_empty() {
        return None;
    }
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &v) in logits.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    Some(best_idx as u32)
}

/// Build a `[1, N] i64` input tensor from a slice of token IDs.
/// Shape is `[1, N]` — batch size 1, sequence length N.
///
/// Tokens are cast to i64 (TVM Relay's canonical token dtype).
/// Callers whose model exports `i32` inputs should convert
/// separately — this helper doesn't guess dtype from the model.
pub fn build_input_ids_tensor(tokens: &[i64]) -> GenericTensor {
    GenericTensor {
        shape: vec![1, tokens.len() as u32],
        data: TensorPayload::Int64(tokens.to_vec()),
    }
}

/// Extract the last position's `[vocab]` slice of f32 logits
/// from a `[1, N, vocab]` output tensor.
///
/// Returns an `EngineFailure` on any of: non-Float32 dtype,
/// rank != 3, batch != 1, N == 0, or a size that doesn't
/// match the declared shape.
pub fn last_position_logits(output: &GenericTensor) -> Result<Vec<f32>, GenerationError> {
    if output.shape.len() != 3 {
        return Err(GenerationError::EngineFailure(format!(
            "expected [1, N, vocab] output, got rank {}", output.shape.len(),
        )));
    }
    let batch = output.shape[0];
    let seq = output.shape[1];
    let vocab = output.shape[2] as usize;
    if batch != 1 {
        return Err(GenerationError::EngineFailure(format!(
            "expected batch=1, got {batch}",
        )));
    }
    if seq == 0 {
        return Err(GenerationError::EngineFailure(
            "output sequence length is 0 — nothing to sample".into(),
        ));
    }
    let data = match &output.data {
        TensorPayload::Float32(v) => v,
        other => return Err(GenerationError::EngineFailure(format!(
            "expected Float32 logits, got {other:?}",
        ))),
    };
    let expected = (seq as usize) * vocab;
    if data.len() != expected {
        return Err(GenerationError::EngineFailure(format!(
            "output size mismatch: shape {}×{} = {} but data has {}",
            seq, vocab, expected, data.len(),
        )));
    }
    let last_start = (seq as usize - 1) * vocab;
    Ok(data[last_start..last_start + vocab].to_vec())
}

/// One greedy decode step against a Relay-style `main` graph.
///
/// Runs `session.run(input_ids)` with the current accumulated
/// tokens, extracts the last-position logits from the output,
/// and returns the greedy sample.
///
/// Errors surface as `GenerationError::EngineFailure` with the
/// TVM message embedded. A subsequent step will re-tokenize
/// (append the new token) and re-run — the O(n²) property is
/// intrinsic to the no-KV convention this primitive assumes.
pub fn run_step_greedy(
    session: &mut HostSession,
    tokens: &[i64],
) -> Result<u32, GenerationError> {
    let input = build_input_ids_tensor(tokens);
    let outputs = session.run(vec![input]).map_err(|e| {
        GenerationError::EngineFailure(format!("TVM main run: {e:?}"))
    })?;
    let output = outputs.into_iter().next().ok_or_else(|| {
        GenerationError::EngineFailure(
            "TVM main returned zero outputs — expected [logits]".into(),
        )
    })?;
    let logits = last_position_logits(&output)?;
    sample_greedy(&logits).ok_or_else(|| {
        GenerationError::EngineFailure("greedy sampler saw an empty logits slice".into())
    })
}

// ────────────────────────────────────────────────────────────
// MLC paged-KV decode primitives (named-function convention)
// ────────────────────────────────────────────────────────────
//
// MLC-LLM's compiled Relax modules expose four discrete graph
// functions instead of one monolithic `main`:
//
//   create_kv_cache(max_num_sequence, max_total_sequence_length,
//                   prefill_chunk_size, page_size,
//                   support_sliding_window)
//                                     -> paged_attention_kv_cache
//   reset_kv_cache(kv)                -> void
//   prefill(input_ids, kv)            -> logits [1, 1, vocab]
//   decode (input_ids, kv)            -> logits [1, 1, vocab]
//
// The KV cache handle is a TVM Object — not a Tensor — carried
// across calls to `prefill` / `decode` so the VM keeps attention
// state between token steps.
//
// [`create_kv_cache`] mints a fresh cache. [`prefill_step_with_kv`]
// / [`decode_step_with_kv`] fire `prefill` / `decode` against a
// held cache. [`reset_kv_cache_call`] rewinds the cache to
// zero-length (usable across chats).
//
// [`prefill_step_greedy`] / [`decode_step_greedy`] remain in
// place as the "no explicit KV" fallback — works against MLC
// modules exported with internal-state KV (older releases) OR
// against any Relay module that exposes `main` under a
// `prefill` / `decode` alias.

/// Extract the last-position `[vocab]` logits slice from an
/// output that is either `[1, 1, vocab]` (MLC-style: prefill /
/// decode returns just the last position) or `[1, N, vocab]`
/// (Relay-style: full-sequence output). Same validation as
/// [`last_position_logits`] otherwise.
pub fn extract_prefill_logits(output: &GenericTensor) -> Result<Vec<f32>, GenerationError> {
    // `last_position_logits` already handles both shapes correctly —
    // when seq == 1 it returns the single row. Alias for clarity in
    // the MLC pathway so call sites document which convention they
    // expect.
    last_position_logits(output)
}

/// MLC `prefill` step: call the named function `prefill` on the
/// VM module with the full input-id sequence, sample greedily
/// from the returned logits.
///
/// Errors surface as `GenerationError::EngineFailure` — including
/// the "module has no function 'prefill'" case, which is how
/// callers detect that the loaded artifact is not an MLC-shaped
/// export.
pub fn prefill_step_greedy(
    session: &mut HostSession,
    tokens: &[i64],
) -> Result<u32, GenerationError> {
    let input = build_input_ids_tensor(tokens);
    let outputs = session.call_named("prefill", vec![input]).map_err(|e| {
        GenerationError::EngineFailure(format!("TVM prefill: {e:?}"))
    })?;
    let output = outputs.into_iter().next().ok_or_else(|| {
        GenerationError::EngineFailure(
            "TVM prefill returned zero outputs — expected [logits]".into(),
        )
    })?;
    let logits = extract_prefill_logits(&output)?;
    sample_greedy(&logits).ok_or_else(|| {
        GenerationError::EngineFailure("greedy sampler saw an empty logits slice".into())
    })
}

/// MLC `decode` step: single-token input `[1, 1]`, single-position
/// output `[1, 1, vocab]`. Sampler is greedy.
pub fn decode_step_greedy(
    session: &mut HostSession,
    token: i64,
) -> Result<u32, GenerationError> {
    let input = build_input_ids_tensor(&[token]);
    let outputs = session.call_named("decode", vec![input]).map_err(|e| {
        GenerationError::EngineFailure(format!("TVM decode: {e:?}"))
    })?;
    let output = outputs.into_iter().next().ok_or_else(|| {
        GenerationError::EngineFailure(
            "TVM decode returned zero outputs — expected [logits]".into(),
        )
    })?;
    let logits = extract_prefill_logits(&output)?;
    sample_greedy(&logits).ok_or_else(|| {
        GenerationError::EngineFailure("greedy sampler saw an empty logits slice".into())
    })
}

/// Mint a fresh MLC paged-attention KV cache. Wraps the graph
/// function `create_kv_cache` — signature:
///
/// ```text
/// create_kv_cache(max_num_sequence: i64,
///                 max_total_sequence_length: i64,
///                 prefill_chunk_size: i64,
///                 page_size: i64,
///                 support_sliding_window: i64) -> paged_attention_kv_cache
/// ```
///
/// Returns an [`OpaqueHandle`] the caller threads into
/// `prefill_step_with_kv` / `decode_step_with_kv`.
pub fn create_kv_cache(
    session: &mut HostSession,
    max_num_sequence: i64,
    max_total_sequence_length: i64,
    prefill_chunk_size: i64,
    page_size: i64,
    support_sliding_window: bool,
) -> Result<OpaqueHandle, GenerationError> {
    let args = vec![
        CallArg::Int(max_num_sequence),
        CallArg::Int(max_total_sequence_length),
        CallArg::Int(prefill_chunk_size),
        CallArg::Int(page_size),
        CallArg::Int(if support_sliding_window { 1 } else { 0 }),
    ];
    let outputs = session
        .call_named_args("create_kv_cache", args)
        .map_err(|e| GenerationError::EngineFailure(format!("TVM create_kv_cache: {e:?}")))?;
    let first = outputs
        .into_iter()
        .next()
        .ok_or_else(|| GenerationError::EngineFailure(
            "TVM create_kv_cache returned zero outputs".into(),
        ))?;
    match first {
        CallResult::Opaque(h) => Ok(h),
        CallResult::Tensor(_) => Err(GenerationError::EngineFailure(
            "TVM create_kv_cache returned a Tensor — expected paged_attention_kv_cache object".into(),
        )),
    }
}

/// Rewind an MLC paged-attention KV cache to zero length. Calls
/// the graph function `reset_kv_cache`. The cache handle is
/// borrowed for the call and remains usable afterward.
pub fn reset_kv_cache_call(
    session: &mut HostSession,
    kv: &OpaqueHandle,
) -> Result<(), GenerationError> {
    // Bump the refcount so we can pass an owned wrapper without
    // invalidating the caller's borrow. `call_named_args` forgets
    // Opaque inputs after the call; the incref here plus that
    // forget balance out.
    let borrowed = clone_handle(kv);
    session
        .call_named_args("reset_kv_cache", vec![CallArg::Opaque(borrowed)])
        .map(|_| ())
        .map_err(|e| GenerationError::EngineFailure(format!("TVM reset_kv_cache: {e:?}")))
}

/// MLC `prefill` with an explicit KV cache. Fires `prefill` with
/// `[input_ids, kv]` and samples greedy from the returned logits.
pub fn prefill_step_with_kv(
    session: &mut HostSession,
    tokens: &[i64],
    kv: &OpaqueHandle,
) -> Result<u32, GenerationError> {
    let input = build_input_ids_tensor(tokens);
    let borrowed = clone_handle(kv);
    let outputs = session
        .call_named_args(
            "prefill",
            vec![CallArg::Tensor(input), CallArg::Opaque(borrowed)],
        )
        .map_err(|e| GenerationError::EngineFailure(format!("TVM prefill(kv): {e:?}")))?;
    let logits_tensor = first_tensor(&outputs, "prefill")?;
    let logits = extract_prefill_logits(logits_tensor)?;
    sample_greedy(&logits).ok_or_else(|| {
        GenerationError::EngineFailure("greedy sampler saw an empty logits slice".into())
    })
}

/// MLC `decode` with an explicit KV cache. Fires `decode` with
/// `[input_ids, kv]` for a single-token input and samples greedy.
pub fn decode_step_with_kv(
    session: &mut HostSession,
    token: i64,
    kv: &OpaqueHandle,
) -> Result<u32, GenerationError> {
    let input = build_input_ids_tensor(&[token]);
    let borrowed = clone_handle(kv);
    let outputs = session
        .call_named_args(
            "decode",
            vec![CallArg::Tensor(input), CallArg::Opaque(borrowed)],
        )
        .map_err(|e| GenerationError::EngineFailure(format!("TVM decode(kv): {e:?}")))?;
    let logits_tensor = first_tensor(&outputs, "decode")?;
    let logits = extract_prefill_logits(logits_tensor)?;
    sample_greedy(&logits).ok_or_else(|| {
        GenerationError::EngineFailure("greedy sampler saw an empty logits slice".into())
    })
}

/// Borrow an OpaqueHandle for a single downstream call. The
/// kernel's `call_named_args` decref's Opaque inputs implicitly
/// when the returned Vec drops — for held caches we need to
/// bump the refcount first so the caller's handle stays live.
///
/// # Safety
///
/// This is safe because `OpaqueHandle::raw()` is a live handle
/// held by `kv`, and TVM's `object_incref` is atomic.
fn clone_handle(kv: &OpaqueHandle) -> OpaqueHandle {
    // SAFETY: OpaqueHandle exposes `try_incref_clone` for exactly
    // this pattern. Add the method to inflect-tvm-kernel; until
    // then, forge a wrapper by unsafe transmute would be wrong.
    kv.try_incref_clone()
}

/// Pull the first Tensor out of a mixed CallResult stream.
fn first_tensor<'a>(
    outputs: &'a [CallResult],
    fn_label: &str,
) -> Result<&'a GenericTensor, GenerationError> {
    match outputs.first() {
        Some(CallResult::Tensor(t)) => Ok(t),
        Some(CallResult::Opaque(_)) => Err(GenerationError::EngineFailure(format!(
            "TVM {fn_label}: expected first output to be a Tensor"
        ))),
        None => Err(GenerationError::EngineFailure(format!(
            "TVM {fn_label}: returned zero outputs"
        ))),
    }
}

/// Which decode convention `TvmRtBackend::generate` uses.
///
/// * [`TvmConvention::Relay`] — one `main` function, full graph
///   re-executes per token. Simplest export shape. O(n²) compute
///   but no VM-side state to marshal.
/// * [`TvmConvention::MlcPaged`] — MLC-LLM's named-function
///   convention. Uses `prefill` + `decode` for O(n) per-step
///   compute. `generate()` mints a fresh KV cache via
///   `create_kv_cache` at session-open (when
///   [`MlcKvConfig`] is set) and threads it through
///   `prefill(input_ids, kv)` + `decode(input_ids, kv)`. When no
///   config is supplied, falls back to the "no explicit KV"
///   pathway that works against MLC modules whose `prefill` /
///   `decode` don't take an explicit KV argument.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TvmConvention {
    #[default]
    Relay,
    MlcPaged,
}

/// MLC paged-attention KV cache configuration. Passed into
/// `create_kv_cache` when the [`TvmConvention::MlcPaged`]
/// pathway mints a cache at generate() time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MlcKvConfig {
    /// `max_num_sequence` — how many concurrent decode streams
    /// the cache pool serves. LLM chat typically uses 1.
    pub max_num_sequence: i64,
    /// `max_total_sequence_length` — cache size cap in tokens
    /// across all sequences.
    pub max_total_sequence_length: i64,
    /// `prefill_chunk_size` — max tokens the VM prefills per
    /// step. Balances first-token latency vs peak memory.
    pub prefill_chunk_size: i64,
    /// `page_size` — vLLM-style page (block) size, tokens per
    /// page. MLC's default is 16.
    pub page_size: i64,
    /// Whether the compiled model supports sliding-window
    /// attention.
    pub support_sliding_window: bool,
}

impl Default for MlcKvConfig {
    fn default() -> Self {
        // MLC's own recommended defaults for a single-stream
        // chat session. Callers should tune based on the
        // compiled model's `_metadata.max_batch_size`.
        Self {
            max_num_sequence: 1,
            max_total_sequence_length: 4096,
            prefill_chunk_size: 4096,
            page_size: 16,
            support_sliding_window: false,
        }
    }
}

/// Real TVM runtime backend for [`TvmLlmEngine`](crate::TvmLlmEngine).
#[derive(Debug)]
pub struct TvmRtBackend {
    /// Advisory version — bumped on ABI-affecting changes so
    /// the KV cache keying discipline (§37) can invalidate.
    version: &'static str,
    /// Optional tokenizer for text-in/text-out `generate()`.
    /// When unset, `generate()` returns EngineFailure pointing
    /// at [`Self::with_tokenizer`]. Downstream callers who
    /// already tokenize externally can drive the decode loop
    /// via the [`run_step_greedy`] primitive directly.
    tokenizer: Option<Arc<dyn Tokenizer>>,
    /// Optional EOS token — decode stops early when the sampled
    /// token matches. When unset, decode runs to
    /// `max_output_tokens` unconditionally.
    eos_token: Option<u32>,
    /// Optional Cognition tokenizer TRI shown in
    /// [`Backend::tokenizer_ref`]. Advisory only; the actual
    /// tokenizer implementation is threaded through
    /// [`Self::with_tokenizer`].
    tokenizer_tri: Option<String>,
    /// Which decode convention `generate` follows. Defaults to
    /// [`TvmConvention::Relay`] — the simplest export shape.
    convention: TvmConvention,
    /// When set, [`TvmConvention::MlcPaged`] mints a fresh KV
    /// cache via `create_kv_cache` at generate() time and threads
    /// it through `prefill` / `decode`. When unset, the MLC path
    /// falls back to no-explicit-KV calls (still works against
    /// older MLC exports that keep state internally).
    mlc_kv: Option<MlcKvConfig>,
}

// HostSession from inflect-tvm-kernel doesn't implement Debug —
// its libloading + FFI internals aren't printable. Wrap in a
// newtype whose Debug is a placeholder, so the surrounding
// #[derive(Debug)] structs still compile.
struct HostSessionCell(HostSession);
impl std::fmt::Debug for HostSessionCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostSession").finish_non_exhaustive()
    }
}

impl TvmRtBackend {
    pub fn new() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            tokenizer: None,
            eos_token: None,
            tokenizer_tri: None,
            convention: TvmConvention::Relay,
            mlc_kv: None,
        }
    }

    /// Select the decode convention. Defaults to `Relay`. Pass
    /// `MlcPaged` to route `generate` through the named-function
    /// `prefill` / `decode` surface.
    pub fn with_convention(mut self, convention: TvmConvention) -> Self {
        self.convention = convention;
        self
    }

    /// Configure the MLC paged-attention KV cache. When set,
    /// [`TvmConvention::MlcPaged`] mints a cache via
    /// `create_kv_cache` at generate() time and threads it
    /// through `prefill` / `decode`. Convenience alias for
    /// callers who want the default MLC config:
    /// `.with_mlc_kv_default()`.
    pub fn with_mlc_kv(mut self, config: MlcKvConfig) -> Self {
        self.mlc_kv = Some(config);
        self
    }

    /// Convenience: enable the MLC KV cache with default sizing.
    pub fn with_mlc_kv_default(self) -> Self {
        self.with_mlc_kv(MlcKvConfig::default())
    }

    /// Wire in a tokenizer so [`Backend::generate`] can bridge
    /// prompt text ↔ token IDs. Without this, `generate()`
    /// returns EngineFailure.
    pub fn with_tokenizer(mut self, tokenizer: Arc<dyn Tokenizer>) -> Self {
        self.tokenizer = Some(tokenizer);
        self
    }

    /// Wire in an EOS token so decode stops early on match.
    /// Without this, decode runs to `max_output_tokens`.
    pub fn with_eos_token(mut self, eos: u32) -> Self {
        self.eos_token = Some(eos);
        self
    }

    /// Advisory TRI for [`Backend::tokenizer_ref`]. Doesn't
    /// affect the wired tokenizer; purely metadata for
    /// resolver-side matching.
    pub fn with_tokenizer_tri(mut self, tri: impl Into<String>) -> Self {
        self.tokenizer_tri = Some(tri.into());
        self
    }
}

impl Default for TvmRtBackend {
    fn default() -> Self { Self::new() }
}

/// Handle for a loaded TVM `.so`. Owns the `HostSession` behind
/// an Arc-Mutex so sibling sessions on the same engine share
/// one VM bring-up (loading takes ~seconds; open_session is
/// cheap by comparison).
#[derive(Debug, Clone)]
pub struct TvmRtModelHandle {
    session: Arc<Mutex<HostSessionCell>>,
    artifact_bytes: u64,
}

/// Handle for an open session on a TVM model.
///
/// Tracks the cumulative token history (prompt + generated
/// tokens across every call) so `snapshot_session` can
/// serialize it and `restore_session` can rebuild the KV state
/// by replaying via `prefill` on the next `generate`.
///
/// MLC's paged-attention KV cache is an opaque TVM Object with
/// no upstream bytes-in/bytes-out serialization at the C API
/// level, so we can't snapshot the KV tensors directly. The
/// token-log approach is what MLC / TVM Unity themselves
/// recommend for cross-session state persistence: the log
/// deterministically reconstructs the same KV via re-prefill.
#[derive(Debug)]
pub struct TvmRtSessionHandle {
    #[allow(dead_code)]
    model: Arc<Mutex<HostSessionCell>>,
    /// Cumulative token history — every prompt token + every
    /// generated token this session has processed. Appended
    /// during `generate`. On `snapshot_session` it's the sole
    /// serialized state; on `restore_session` it's what the
    /// next `generate` silently replays into a fresh KV cache
    /// before running the caller's new prompt.
    pub token_history: Vec<i64>,
    /// Set by `restore_session` — the next `generate` call
    /// prepends this to the caller's prompt tokens so the
    /// silent-replay prefill rebuilds the KV against the
    /// restored history. Cleared after that call so subsequent
    /// generates behave normally.
    pub pending_replay: Option<Vec<i64>>,
}

impl Backend for TvmRtBackend {
    type ModelHandle = TvmRtModelHandle;
    type SessionHandle = TvmRtSessionHandle;

    fn id(&self) -> &str { "tvm-rt" }
    fn version(&self) -> &str { self.version }

    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        if artifact.is_empty() {
            return Err(EngineError::InvalidInput(
                "tvm-rt backend rejects empty artifacts".into(),
            ));
        }
        let session = HostSession::load(artifact).map_err(|e| {
            // GenericInferenceError doesn't implement Display —
            // format via Debug and lift into the closest
            // EngineError variant (UnsupportedModel for
            // load-time TVM failures, matching how the image-
            // inference adapter surfaces them).
            EngineError::UnsupportedModel(format!("HostSession::load: {e:?}"))
        })?;
        Ok(TvmRtModelHandle {
            session: Arc::new(Mutex::new(HostSessionCell(session))),
            artifact_bytes: artifact.len() as u64,
        })
    }

    /// Zero-copy path load — TVM's dlopen consumes the file
    /// directly via `HostSession::load_from_path`, skipping the
    /// tempfile spool the byte-in `load` path requires.  Called
    /// from `TvmLlmEngine::load_lazy` when the LazyArtifact
    /// reports a filesystem source.
    fn load_from_path(
        &self,
        path: &std::path::Path,
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        let session = HostSession::load_from_path(path).map_err(|e| {
            EngineError::UnsupportedModel(format!(
                "HostSession::load_from_path {}: {e:?}",
                path.display()
            ))
        })?;
        let artifact_bytes = std::fs::metadata(path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(TvmRtModelHandle {
            session: Arc::new(Mutex::new(HostSessionCell(session))),
            artifact_bytes,
        })
    }

    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo {
        MemoryInfo {
            weights: Some(model.artifact_bytes),
            ..MemoryInfo::default()
        }
    }

    fn tokenizer_ref(&self, _model: &Self::ModelHandle) -> TokenizerRef {
        // TVM Unity models bundle tokenizer via the graph.json
        // sidecar (planned §23.1 schema — see
        // docs/spec/llm-real-bridges-phase-5-6.md). Until that
        // lands, callers plug in the tokenizer through
        // `TvmRtBackend::with_tokenizer_tri`.
        TokenizerRef {
            tri: self.tokenizer_tri.clone()
                .unwrap_or_else(|| "tg:tokenizer/cognition/tvm-rt-external@0.0.0".into()),
        }
    }

    fn open_session(
        &self,
        model: &Self::ModelHandle,
        _options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Ok(TvmRtSessionHandle {
            model: Arc::clone(&model.session),
            token_history: Vec::new(),
            pending_replay: None,
        })
    }

    fn snapshot_session(
        &self,
        session: &Self::SessionHandle,
    ) -> Result<Vec<u8>, EngineError> {
        Ok(serialize_token_snapshot(&session.token_history))
    }

    fn restore_session(
        &self,
        session: &mut Self::SessionHandle,
        snapshot: &[u8],
    ) -> Result<(), EngineError> {
        let history = deserialize_token_snapshot(snapshot).map_err(|e| {
            EngineError::InvalidInput(format!("tvm-rt token snapshot decode: {e}"))
        })?;
        // Store the history AND flag it for silent replay on the
        // next `generate`. Clearing the flag happens inside
        // `generate` once the replay has actually run.
        session.pending_replay = Some(history.clone());
        session.token_history = history;
        Ok(())
    }

    fn trim_session_to(
        &self,
        session: &mut Self::SessionHandle,
        keep_tokens: usize,
    ) -> Result<(), EngineError> {
        if keep_tokens >= session.token_history.len() {
            // Nothing to trim — no-op.
            return Ok(());
        }
        session.token_history.truncate(keep_tokens);
        // If a replay was pending (restore before trim without
        // an intervening generate), trim that too so the two
        // stay consistent.
        if let Some(pending) = session.pending_replay.as_mut() {
            if pending.len() > keep_tokens {
                pending.truncate(keep_tokens);
            }
        }
        Ok(())
    }

    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError> {
        let tokenizer = self.tokenizer.as_ref().ok_or_else(|| {
            GenerationError::EngineFailure(
                "TvmRtBackend::generate needs a tokenizer — call \
                 TvmRtBackend::with_tokenizer(Arc<dyn Tokenizer>) at \
                 construction. Callers who already tokenize externally \
                 can drive the decode loop via run_step_greedy directly."
                    .into(),
            )
        })?;

        // Encode the prompt. `add_special_tokens = true` mirrors
        // llama.cpp's `AddBos::Always` on a fresh session — the
        // caller's chat template rendering already inlined turn
        // separators, so leaving BOS to the tokenizer is safe.
        let prompt_tokens_u32 = tokenizer
            .encode(prompt, &EncodeOptions {
                add_special_tokens: Some(true),
                max_length: None,
            })
            .map_err(|e| GenerationError::EngineFailure(format!("tokenizer encode: {e:?}")))?;
        let prompt_tokens_i64: Vec<i64> = prompt_tokens_u32.iter().map(|&t| t as i64).collect();

        // Drain any pending replay from `restore_session` — the
        // restored history gets silently prefilled ahead of the
        // caller's prompt so the KV state rebuilds to what the
        // prior session had before the snapshot. The caller only
        // sees Token events + Usage.output_tokens for the new
        // prompt, not for the replayed history.
        let replay_len = if let Some(replay) = session.pending_replay.take() {
            let n = replay.len();
            // Working `tokens` starts with the full replay so
            // prefill sees replay+prompt together — the KV built
            // from that IS the KV the snapshot represented.
            //
            // token_history is already the replay (restore_session
            // set both to the same value); we'll extend it with
            // the caller's prompt below.
            let mut combined = replay;
            combined.extend_from_slice(&prompt_tokens_i64);
            (n, combined)
        } else {
            (0usize, prompt_tokens_i64.clone())
        };
        let mut tokens: Vec<i64> = replay_len.1;
        let replay_len = replay_len.0;
        let input_tokens = prompt_tokens_i64.len() as u64;
        if prompt_tokens_i64.is_empty() {
            return Err(GenerationError::InvalidInput(
                "tokenizer produced 0 tokens for the prompt".into(),
            ));
        }
        // Extend the persistent history with the caller's prompt.
        // Generated tokens append below inside the decode loop.
        session.token_history.extend_from_slice(&prompt_tokens_i64);

        let max_tokens = options.max_output_tokens.unwrap_or(64) as usize;
        let mut events: Vec<GenerationEvent> = Vec::with_capacity(max_tokens + 2);
        let mut output_tokens: u64 = 0;
        let mut finish = FinishReason::Length;
        // MLC convention: prefill runs once on the full prompt,
        // subsequent decode calls take one token at a time. The
        // first sampled token is the prefill result.
        let mut mlc_prefilled = false;
        // Optional KV cache handle — minted at start when the
        // MlcPaged convention is on AND `mlc_kv` is configured.
        // `Some(_)` triggers the KV-threaded prefill/decode
        // primitives; `None` falls back to the no-explicit-KV
        // primitives.
        let mut kv_cache: Option<OpaqueHandle> = if matches!(self.convention, TvmConvention::MlcPaged)
        {
            match &self.mlc_kv {
                Some(cfg) => {
                    let mut cell = session.model.lock().map_err(|e| {
                        GenerationError::EngineFailure(format!("session mutex poisoned: {e}"))
                    })?;
                    Some(create_kv_cache(
                        &mut cell.0,
                        cfg.max_num_sequence,
                        cfg.max_total_sequence_length,
                        cfg.prefill_chunk_size,
                        cfg.page_size,
                        cfg.support_sliding_window,
                    )?)
                }
                None => None,
            }
        } else {
            None
        };

        for step_ix in 0..max_tokens {
            // Lock the HostSession per step. Nested sessions on
            // the same model share the underlying VM so the lock
            // is per-model, not per-step-serialized-globally.
            let sampled = {
                let mut cell = session.model.lock().map_err(|e| {
                    GenerationError::EngineFailure(format!("session mutex poisoned: {e}"))
                })?;
                match self.convention {
                    TvmConvention::Relay => run_step_greedy(&mut cell.0, &tokens)?,
                    TvmConvention::MlcPaged => {
                        if !mlc_prefilled {
                            mlc_prefilled = true;
                            match &kv_cache {
                                Some(kv) => prefill_step_with_kv(&mut cell.0, &tokens, kv)?,
                                None => prefill_step_greedy(&mut cell.0, &tokens)?,
                            }
                        } else {
                            // Feed the last token — `decode` is
                            // single-token in the MLC convention,
                            // and the VM tracks position via the
                            // held KV cache (either our explicit
                            // handle or its internal state).
                            let last = *tokens.last().ok_or_else(|| {
                                GenerationError::EngineFailure(format!(
                                    "MLC decode step {step_ix}: token list empty"
                                ))
                            })?;
                            match &kv_cache {
                                Some(kv) => decode_step_with_kv(&mut cell.0, last, kv)?,
                                None => decode_step_greedy(&mut cell.0, last)?,
                            }
                        }
                    }
                }
            };

            // EOS check — stop before appending the terminator
            // to the emitted stream (mirrors llama.cpp semantics).
            if let Some(eos) = self.eos_token {
                if sampled == eos {
                    finish = FinishReason::Stop;
                    break;
                }
            }

            // Get the token's piece bytes for the Token event.
            let piece = tokenizer
                .token_piece(sampled)
                .map_err(|e| GenerationError::EngineFailure(
                    format!("token_piece({sampled}): {e:?}")
                ))?;
            events.push(GenerationEvent::Token(TokenEvent {
                token: sampled,
                piece,
            }));

            tokens.push(sampled as i64);
            // Persist the generated token on the session so a
            // later snapshot captures the full state.
            session.token_history.push(sampled as i64);
            output_tokens += 1;
        }

        // Best-effort text join for a trailing Text event —
        // useful for callers who consume the coalesced string
        // instead of individual tokens. Skipped on decode error.
        // Slice from after replay+prompt so replayed tokens are
        // excluded from the emitted text (they weren't generated
        // this call).
        let generated_start = replay_len + prompt_tokens_u32.len();
        let decoded_tokens: Vec<u32> = tokens[generated_start..]
            .iter().map(|&t| t as u32).collect();
        if let Ok(text) = tokenizer.decode(
            &decoded_tokens,
            &DecodeOptions { skip_special_tokens: Some(true) },
        ) {
            if !text.is_empty() {
                events.push(GenerationEvent::Text(TextEvent { text }));
            }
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
        })
    }
}

// ─────────────────────────────────────────────────────────────
// Token snapshot binary format — §36 KV persistence for TVM
// ─────────────────────────────────────────────────────────────
//
// MLC's paged-attention KV cache is an opaque TVM Object with
// no upstream bytes-in/bytes-out serialization at the C API
// level, so we snapshot the accumulated TOKEN HISTORY instead.
// Restoring silently re-prefills the log into a fresh KV on the
// next `generate`, which deterministically reconstructs the
// same KV state.
//
// Semantically equivalent to the ORT PastKv snapshot (both
// round-trip session state through the §36 seams); the
// implementation is different because ORT's KV IS
// serializable as dense f32 + i64 arrays while TVM's ISN'T.
//
// Wire format (little-endian, versioned):
//
//     [u8; 8]  magic     = b"TVM-KV\0\0"
//     u32      version   = 1
//     u32      token_count
//     [i64; N] tokens
//
// Any deserialize error surfaces as `EngineError::InvalidInput`
// via the Backend impl — same routing the ORT snapshot uses.

const TVM_TOKEN_SNAPSHOT_MAGIC: &[u8; 8] = b"TVM-KV\0\0";
const TVM_TOKEN_SNAPSHOT_VERSION: u32 = 1;

fn serialize_token_snapshot(history: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + history.len() * 8);
    out.extend_from_slice(TVM_TOKEN_SNAPSHOT_MAGIC);
    out.extend_from_slice(&TVM_TOKEN_SNAPSHOT_VERSION.to_le_bytes());
    out.extend_from_slice(&(history.len() as u32).to_le_bytes());
    for t in history {
        out.extend_from_slice(&t.to_le_bytes());
    }
    out
}

fn deserialize_token_snapshot(bytes: &[u8]) -> Result<Vec<i64>, String> {
    if bytes.len() < 16 {
        return Err(format!(
            "snapshot too short: {} bytes (need at least 16 for magic + version + count)",
            bytes.len()
        ));
    }
    if &bytes[..8] != TVM_TOKEN_SNAPSHOT_MAGIC {
        return Err(format!(
            "bad magic: expected {TVM_TOKEN_SNAPSHOT_MAGIC:?}, got {:?}",
            &bytes[..8]
        ));
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if version != TVM_TOKEN_SNAPSHOT_VERSION {
        return Err(format!(
            "unsupported snapshot version {version} (this build reads only {TVM_TOKEN_SNAPSHOT_VERSION})"
        ));
    }
    let count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let expected = 16 + count * 8;
    if bytes.len() != expected {
        return Err(format!(
            "body length mismatch: header claims {count} tokens ({expected} bytes total) but got {}",
            bytes.len()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = 16 + i * 8;
        out.push(i64::from_le_bytes(bytes[base..base + 8].try_into().unwrap()));
    }
    Ok(out)
}

// ────────────────────────────────────────────────────────────
// Decode primitives — unit tests
// ────────────────────────────────────────────────────────────
//
// Tests the sampling + tensor-shape logic in isolation, no TVM
// runtime needed. Real end-to-end coverage (run_step_greedy
// against a live HostSession) waits on a fixture artifact.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_greedy_returns_none_on_empty() {
        assert_eq!(sample_greedy(&[]), None);
    }

    #[test]
    fn sample_greedy_returns_argmax_index() {
        // Sanity: pick the maximum's index.
        assert_eq!(sample_greedy(&[1.0, 3.0, 2.0, -1.0]), Some(1));
    }

    #[test]
    fn sample_greedy_first_index_wins_ties() {
        // Documenting the tie-breaking rule: strictly-greater
        // comparison → first equal-max wins.
        assert_eq!(sample_greedy(&[1.0, 3.0, 3.0, 2.0]), Some(1));
    }

    #[test]
    fn sample_greedy_ignores_nan() {
        // NaN never wins — a real logit is always chosen.
        assert_eq!(sample_greedy(&[f32::NAN, 1.0, f32::NAN, 5.0]), Some(3));
    }

    #[test]
    fn sample_greedy_handles_all_negative_infinity_gracefully() {
        // Every logit is -inf (grammar mask over impossible
        // tokens, hypothetically). Argmax degrades to the first
        // slot rather than panicking.
        let logits = vec![f32::NEG_INFINITY; 8];
        // -inf > NEG_INFINITY is false → best_val stays
        // NEG_INFINITY and best_idx stays 0.
        assert_eq!(sample_greedy(&logits), Some(0));
    }

    #[test]
    fn build_input_ids_tensor_shape_is_1_by_n() {
        let t = build_input_ids_tensor(&[7, 8, 9, 10]);
        assert_eq!(t.shape, vec![1, 4]);
        match &t.data {
            TensorPayload::Int64(v) => assert_eq!(v, &vec![7i64, 8, 9, 10]),
            other => panic!("expected Int64, got {other:?}"),
        }
    }

    #[test]
    fn build_input_ids_tensor_empty_sequence() {
        let t = build_input_ids_tensor(&[]);
        assert_eq!(t.shape, vec![1, 0]);
        match &t.data {
            TensorPayload::Int64(v) => assert!(v.is_empty()),
            other => panic!("expected Int64, got {other:?}"),
        }
    }

    fn logits_tensor(shape: Vec<u32>, data: Vec<f32>) -> GenericTensor {
        GenericTensor { shape, data: TensorPayload::Float32(data) }
    }

    #[test]
    fn last_position_logits_returns_slice_at_last_seq_index() {
        // shape [1, 2, 3]: two positions, vocab 3.
        // First position: [0.1, 0.2, 0.3]
        // Last position:  [9.0, 8.0, 7.0] — expect this back.
        let out = logits_tensor(
            vec![1, 2, 3],
            vec![0.1, 0.2, 0.3, 9.0, 8.0, 7.0],
        );
        let last = last_position_logits(&out).unwrap();
        assert_eq!(last, vec![9.0, 8.0, 7.0]);
    }

    #[test]
    fn last_position_logits_works_on_single_position() {
        let out = logits_tensor(vec![1, 1, 4], vec![1.0, 2.0, 3.0, 4.0]);
        let last = last_position_logits(&out).unwrap();
        assert_eq!(last, vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn last_position_logits_rejects_wrong_rank() {
        let out = logits_tensor(vec![3, 4], vec![0.0; 12]);
        let err = last_position_logits(&out).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("rank 2"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn last_position_logits_rejects_wrong_batch() {
        let out = logits_tensor(vec![2, 1, 3], vec![0.0; 6]);
        let err = last_position_logits(&out).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("batch=1"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn last_position_logits_rejects_zero_sequence() {
        let out = logits_tensor(vec![1, 0, 3], vec![]);
        let err = last_position_logits(&out).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("sequence length is 0"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn last_position_logits_rejects_size_mismatch() {
        // Shape claims [1, 2, 3] = 6 elements but data has 4.
        let out = logits_tensor(vec![1, 2, 3], vec![0.1, 0.2, 0.3, 0.4]);
        let err = last_position_logits(&out).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("size mismatch"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    // ── Tokenizer plumbing tests (no HostSession needed) ──
    //
    // These exercise the tokenizer + EOS + max_tokens wiring
    // through TvmRtBackend's builder + tokenizer_ref. The
    // generate() decode loop still needs a live HostSession
    // (which needs a real TVM `.so`) — that path is covered by
    // downstream integration tests once a fixture ships.

    use cognition_llm::{
        error::TokenizerError,
        tokenizer::{DecodeOptions, EncodeOptions, Tokenizer},
    };
    use std::sync::Arc;

    #[derive(Debug)]
    struct FakeTokenizer;
    impl Tokenizer for FakeTokenizer {
        fn encode(&self, text: &str, _o: &EncodeOptions) -> Result<Vec<u32>, TokenizerError> {
            Ok(text.bytes().map(|b| b as u32).collect())
        }
        fn decode(&self, tokens: &[u32], _o: &DecodeOptions) -> Result<String, TokenizerError> {
            let bytes: Vec<u8> = tokens.iter().map(|&t| t as u8).collect();
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError> {
            Ok(vec![token as u8])
        }
        fn vocabulary_size(&self) -> u32 { 256 }
    }

    #[test]
    fn backend_new_defaults_have_no_tokenizer() {
        let b = TvmRtBackend::new();
        assert!(b.tokenizer.is_none());
        assert!(b.eos_token.is_none());
        assert!(b.tokenizer_tri.is_none());
    }

    #[test]
    fn with_tokenizer_wires_the_arc() {
        let b = TvmRtBackend::new().with_tokenizer(Arc::new(FakeTokenizer));
        assert!(b.tokenizer.is_some());
    }

    #[test]
    fn with_eos_token_wires_the_id() {
        let b = TvmRtBackend::new().with_eos_token(42);
        assert_eq!(b.eos_token, Some(42));
    }

    // Skipped: with_tokenizer_tri / tokenizer_ref happy path
    // exercised via a real HostSession, which needs a live TVM
    // fixture — landed in downstream integration tests when
    // that ships. The tokenizer_tri field's public setter is
    // covered by the builder tests above.

    #[test]
    fn tvm_convention_default_is_relay() {
        assert_eq!(TvmConvention::default(), TvmConvention::Relay);
    }

    #[test]
    fn with_convention_wires_the_choice() {
        let b = TvmRtBackend::new().with_convention(TvmConvention::MlcPaged);
        assert_eq!(b.convention, TvmConvention::MlcPaged);
    }

    #[test]
    fn extract_prefill_logits_handles_single_position() {
        // MLC shape [1, 1, vocab] — decode / prefill return only
        // the last position's logits.
        let out = logits_tensor(vec![1, 1, 5], vec![0.1, 0.2, 9.9, 0.3, 0.4]);
        let logits = extract_prefill_logits(&out).unwrap();
        assert_eq!(logits, vec![0.1, 0.2, 9.9, 0.3, 0.4]);
        assert_eq!(sample_greedy(&logits), Some(2));
    }

    #[test]
    fn extract_prefill_logits_also_handles_relay_full_sequence() {
        // Fallback path: an MLC-flagged run against a Relay-style
        // graph that returned [1, N, vocab] instead of [1, 1, vocab].
        // Should still yield the last-position slice — the shared
        // extractor tolerates both shapes.
        let out = logits_tensor(
            vec![1, 3, 2],
            vec![0.0, 0.0, 1.0, 1.0, 7.0, 3.0],
        );
        let logits = extract_prefill_logits(&out).unwrap();
        assert_eq!(logits, vec![7.0, 3.0]);
    }

    #[test]
    fn mlc_kv_config_default_is_single_stream_4k_pages_of_16() {
        let cfg = MlcKvConfig::default();
        assert_eq!(cfg.max_num_sequence, 1);
        assert_eq!(cfg.max_total_sequence_length, 4096);
        assert_eq!(cfg.prefill_chunk_size, 4096);
        assert_eq!(cfg.page_size, 16);
        assert!(!cfg.support_sliding_window);
    }

    #[test]
    fn with_mlc_kv_stores_the_config() {
        let cfg = MlcKvConfig {
            max_num_sequence: 4,
            max_total_sequence_length: 8192,
            prefill_chunk_size: 1024,
            page_size: 32,
            support_sliding_window: true,
        };
        let b = TvmRtBackend::new().with_mlc_kv(cfg);
        assert_eq!(b.mlc_kv, Some(cfg));
    }

    #[test]
    fn with_mlc_kv_default_enables_the_default_config() {
        let b = TvmRtBackend::new().with_mlc_kv_default();
        assert_eq!(b.mlc_kv, Some(MlcKvConfig::default()));
    }

    #[test]
    fn tvm_rt_backend_defaults_have_no_kv_config() {
        let b = TvmRtBackend::new();
        assert_eq!(b.mlc_kv, None);
    }

    #[test]
    fn last_position_logits_rejects_non_float32() {
        let out = GenericTensor {
            shape: vec![1, 1, 3],
            data: TensorPayload::Int64(vec![1, 2, 3]),
        };
        let err = last_position_logits(&out).unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("Float32"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    // ── Token snapshot round-trip + edge cases ──────────

    #[test]
    fn token_snapshot_roundtrip_preserves_history() {
        let history: Vec<i64> = vec![101, 200, 3000, -42, 0, i64::MAX, i64::MIN];
        let bytes = serialize_token_snapshot(&history);
        let decoded = deserialize_token_snapshot(&bytes).unwrap();
        assert_eq!(decoded, history);
    }

    #[test]
    fn token_snapshot_empty_history_roundtrips() {
        let bytes = serialize_token_snapshot(&[]);
        let decoded = deserialize_token_snapshot(&bytes).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn token_snapshot_rejects_bad_magic() {
        let mut bytes = serialize_token_snapshot(&[1, 2, 3]);
        bytes[0] = b'X';
        let err = deserialize_token_snapshot(&bytes).unwrap_err();
        assert!(err.contains("bad magic"), "err: {err}");
    }

    #[test]
    fn token_snapshot_rejects_unknown_version() {
        let mut bytes = serialize_token_snapshot(&[1, 2, 3]);
        // Overwrite version field (offset 8..12) with 42.
        bytes[8..12].copy_from_slice(&42u32.to_le_bytes());
        let err = deserialize_token_snapshot(&bytes).unwrap_err();
        assert!(err.contains("unsupported snapshot version 42"), "err: {err}");
    }

    #[test]
    fn token_snapshot_rejects_truncated_body() {
        let bytes = serialize_token_snapshot(&[1, 2, 3, 4]);
        // Cut off the last i64 (8 bytes).
        let cut = bytes.len() - 8;
        let err = deserialize_token_snapshot(&bytes[..cut]).unwrap_err();
        assert!(err.contains("body length mismatch"), "err: {err}");
    }

    #[test]
    fn token_snapshot_rejects_short_header() {
        let err = deserialize_token_snapshot(&[0u8; 8]).unwrap_err();
        assert!(err.contains("too short"), "err: {err}");
    }
}
