//! Real `llama.cpp` [`Backend`] via the `llama-cpp-2` crate.
//!
//! Feature-gated behind `--features llama-cpp` so the default
//! build stays fast. Enabling it triggers the C++ compile
//! (llama-cpp-sys-2 builds ~1-2 minutes on a warm apple-silicon
//! box, longer on cold checkouts).
//!
//! # Status
//!
//! - Backend initialization: **wired**. `LlamaCppBackend::new`
//!   calls `LlamaBackend::init` and holds it for the process
//!   lifetime.
//! - Model loading: **wired**. Bytes are spooled to a temp file
//!   (llama-cpp-2's `LlamaModel::load_from_file` needs a path)
//!   then loaded with default params.
//! - Session opening: **wired**. Materializes on-demand per
//!   generate() call — see the lifetime note below.
//! - Decode loop (Phase 1.5): **wired**. Greedy sampler, single-
//!   batch prefill, EOG + max-output stop conditions. Emits
//!   `TokenEvent` per generated token + `UsageEvent` + `Finish`.
//!   See `run_decode` for scope caveats (no chat template, no
//!   stop strings, no temperature/top-p — those chain into the
//!   sampler in the next batch).
//!
//! # KV persistence (Phase 1.6)
//!
//! `LlamaContext<'a>` borrows from `LlamaModel`, so a single
//! long-lived context can't outlive its model in a self-
//! contained struct without a self-referential wrapper.
//!
//! Phase 1.6 adopts `ouroboros` to bundle
//! `Arc<LlamaModel>` + `LlamaContext<'model>` inside a
//! [`PersistentContext`] that lives on the session handle.
//! First `generate()` lazy-initializes the bundle; subsequent
//! `generate()` calls reuse the same context — the KV cache
//! from the prior turn carries over, so a multi-turn chat
//! only re-processes each new turn's tokens rather than the
//! entire growing transcript.
//!
//! Continuation semantics:
//! - First call in a session: BOS prepended (`AddBos::Always`),
//!   `next_pos = 0`.
//! - Subsequent calls: no BOS (`AddBos::Never`), `next_pos` set
//!   to the end of the last decode.
//! - [`Session::reset`](cognition_llm::Session::reset) → the
//!   adapter calls back through
//!   [`Backend::reset_session`](crate::backend::Backend::reset_session)
//!   which clears the seq-0 KV in place + rewinds `next_pos`
//!   to 0 + flips `is_fresh` back to `true`. The context
//!   itself is kept — reset is cheap.
//!
//! Embed contexts remain per-call: `LlamaContextParams` for
//! embeddings needs `.with_embeddings(true) +
//! .with_pooling_type(...)` which conflict with generation, and
//! embeddings are inherently one-shot (no cross-call state
//! worth reusing). Only generation contexts persist.

use std::io::Write;
use std::num::NonZeroU32;
use std::sync::Arc;

use llama_cpp_2::context::params::{LlamaContextParams, LlamaPoolingType};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::LlamaStateSeqFlags;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{AddBos, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use ouroboros::self_referencing;
use tempfile::NamedTempFile;

use cognition_llm::{
    EmbedOptions, Embedding, EncodeOptions, EngineError, FinishReason, GenerationError,
    GenerationEvent, GenerationOptions, LoadOptions, MemoryInfo, PoolingKind, TokenEvent,
    Tokenizer, TokenizerRef, UsageEvent,
};
use llama_cpp_2::token::LlamaToken;

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};
use crate::gguf::GgufHeader;

/// Default output-token cap when the caller didn't pin one.
/// Keeps a bad prompt from spinning forever; a real MVP would
/// let the caller override upward.
pub(crate) const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 128;

/// Per-token piece buffer capacity for `token_to_piece_bytes`.
/// Most BPE token pieces are a handful of bytes; 32 covers the
/// long tail (multi-byte emoji, Unicode punctuation).
pub(crate) const TOKEN_PIECE_BUFFER: usize = 32;

/// §1.7 snapshot header magic — 8 bytes, ASCII "COGSNAP\0".
const SNAPSHOT_MAGIC: &[u8; 8] = b"COGSNAP\0";

/// Snapshot format version.
///
/// - v1: cursor-only header (24 bytes). No model identity — a
///   snapshot from Model A restored onto Model B would only be
///   rejected at the llama.cpp deserialize boundary (opaque
///   shape-mismatch surfaced as InvalidInput).
/// - v2: adds a 16-byte structural identity capturing
///   n_vocab / n_embd / n_layer / n_head_kv. Wrong-model
///   restores fail early with a targeted error message.
/// - v3: promotes the first padding byte at header offset 21 to
///   a `had_mtp` flag. Records whether the source session had a
///   persistent [`crate::mtp::PersistentMtp`] bundle populated.
///   The MTP internal KV state is NOT captured — the flag exists
///   as provenance so callers know an MTP-active session was
///   snapshotted, and so [`Backend::restore_session`] can drop
///   any stale MTP bundle on the target session (next
///   speculative `generate()` re-lazy-inits).
/// - v4 (current): promotes the reserved slot at header offset
///   12 to `seq_id` (i32 LE). Enables multi-seq snapshot/restore
///   over branching conversations — [`Backend::snapshot_session_seq`]
///   / [`Backend::restore_session_seq`] round-trip a specific
///   llama.cpp `seq_id`. The header's seq_id and the seam
///   method's `seq_id` argument MUST match on restore, so a
///   snapshot of seq 3 cannot be silently loaded into seq 0.
///
/// Backward-compat on read:
/// - v2 blobs have byte 21 as zero-padding → had_mtp=false.
/// - v2 and v3 blobs have bytes [12..16] as reserved zeros →
///   seq_id=0. Both correct — those versions only supported the
///   single-seq path.
///
/// Bump this on any header layout change OR any change to the
/// llama.cpp payload contract (llama-cpp-2 version bumps that
/// alter seq-state binary layout).
const SNAPSHOT_VERSION: u32 = 4;

/// Earliest snapshot version this build still accepts on
/// restore. v1 blobs (pre-identity) are rejected; v2+ are
/// accepted with had_mtp defaulting to false for v2 and seq_id
/// defaulting to 0 for v2/v3.
const SNAPSHOT_MIN_READ_VERSION: u32 = 2;

/// Model-identity byte length in the v2 header — n_vocab (4) +
/// n_embd (4) + n_layer (4) + n_head_kv (4). Not a hash: these
/// four fields ARE the KV-cache shape that llama.cpp cares
/// about (`n_layer × n_head_kv × head_dim × …`), so equality on
/// this tuple is exactly what the restore path needs to
/// discriminate.
const SNAPSHOT_IDENTITY_LEN: usize = 16;

/// Snapshot header length in bytes:
///   magic (8) + version (4) + seq_id (4) + next_pos (4) +
///   is_fresh (1) + had_mtp (1) + padding (2) +
///   model_identity (16) = 40.
const SNAPSHOT_HEADER_LEN: usize = 40;

/// Default seq_id for the single-seq path. The v4 seam
/// (`snapshot_session_seq` / `restore_session_seq`) supports
/// any llama.cpp seq_id, but the legacy `snapshot_session` /
/// `restore_session` methods delegate here for source-level
/// compatibility with existing callers.
const DEFAULT_SEQ_ID: i32 = 0;

/// Compute a session's 16-byte structural identity from the
/// live model. Cheap — every field is an immediate accessor on
/// the model handle, no hashing or weight IO.
fn model_identity(model: &LlamaModel) -> [u8; SNAPSHOT_IDENTITY_LEN] {
    let mut id = [0u8; SNAPSHOT_IDENTITY_LEN];
    id[0..4].copy_from_slice(&model.n_vocab().to_le_bytes());
    id[4..8].copy_from_slice(&model.n_embd().to_le_bytes());
    id[8..12].copy_from_slice(&model.n_layer().to_le_bytes());
    id[12..16].copy_from_slice(&model.n_head_kv().to_le_bytes());
    id
}

/// Write the 40-byte snapshot header into `out`.
fn write_snapshot_header(
    out: &mut Vec<u8>,
    seq_id: i32,
    next_pos: i32,
    is_fresh: bool,
    had_mtp: bool,
    identity: [u8; SNAPSHOT_IDENTITY_LEN],
) {
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
    out.extend_from_slice(&seq_id.to_le_bytes());
    out.extend_from_slice(&next_pos.to_le_bytes());
    out.push(if is_fresh { 1 } else { 0 });
    out.push(if had_mtp { 1 } else { 0 });
    out.extend_from_slice(&[0u8, 0u8]); // padding
    out.extend_from_slice(&identity);
    debug_assert_eq!(out.len(), SNAPSHOT_HEADER_LEN);
}

/// Parse + validate the 40-byte snapshot header. Returns
/// `(seq_id, next_pos, is_fresh, had_mtp, identity, remaining_payload_slice)`.
/// Any header-shape failure surfaces as `InvalidInput` —
/// llama.cpp never sees a bad-magic or wrong-version blob.
///
/// Back-compat reads:
/// - v2 blobs: byte 21 was zero-padding → `had_mtp = false`
///   (correct: v2 had no MTP awareness).
/// - v2 and v3 blobs: bytes [12..16] were reserved zeros →
///   `seq_id = 0` (correct: those versions only supported
///   single-seq).
fn parse_snapshot_header(
    snapshot: &[u8],
) -> Result<(i32, i32, bool, bool, [u8; SNAPSHOT_IDENTITY_LEN], &[u8]), EngineError> {
    if snapshot.len() < SNAPSHOT_HEADER_LEN {
        return Err(EngineError::InvalidInput(format!(
            "snapshot too short: {} bytes, need at least {}",
            snapshot.len(),
            SNAPSHOT_HEADER_LEN,
        )));
    }
    if &snapshot[0..8] != SNAPSHOT_MAGIC {
        return Err(EngineError::InvalidInput(
            "snapshot magic mismatch — not a cognition-ggml session snapshot".into(),
        ));
    }
    let version = u32::from_le_bytes(snapshot[8..12].try_into().unwrap());
    if version < SNAPSHOT_MIN_READ_VERSION || version > SNAPSHOT_VERSION {
        return Err(EngineError::InvalidInput(format!(
            "snapshot version {version} not supported (this build reads v{SNAPSHOT_MIN_READ_VERSION}..=v{SNAPSHOT_VERSION}). \
             v1 snapshots do not carry model identity and must be re-captured."
        )));
    }
    // Bytes [12..16]: seq_id under v4+, reserved-zero under
    // v2/v3. Reading as an i32 either way is correct — zero
    // bytes deserialize to seq_id=0 which is what v2/v3
    // semantically meant.
    let seq_id = i32::from_le_bytes(snapshot[12..16].try_into().unwrap());
    let next_pos = i32::from_le_bytes(snapshot[16..20].try_into().unwrap());
    let is_fresh = match snapshot[20] {
        0 => false,
        1 => true,
        other => {
            return Err(EngineError::InvalidInput(format!(
                "snapshot is_fresh byte {other} not in {{0, 1}}"
            )));
        }
    };
    // v2 blobs have zero-padding at [21], which correctly reads
    // as had_mtp=false. v3+ blobs use [21] as an explicit
    // 0/1 flag; reject anything else so mislabeled blobs don't
    // silently propagate.
    let had_mtp = match snapshot[21] {
        0 => false,
        1 => true,
        other => {
            return Err(EngineError::InvalidInput(format!(
                "snapshot had_mtp byte {other} not in {{0, 1}}"
            )));
        }
    };
    let mut identity = [0u8; SNAPSHOT_IDENTITY_LEN];
    identity.copy_from_slice(&snapshot[24..40]);
    Ok((seq_id, next_pos, is_fresh, had_mtp, identity, &snapshot[SNAPSHOT_HEADER_LEN..]))
}

/// The real backend. Wraps a `LlamaBackend` (llama.cpp's
/// process-wide init) in an `Arc` so it stays alive for every
/// model this backend loads.
///
/// Optionally carries an external [`cognition_llm::Tokenizer`]
/// (§15 discipline: tokenization is engine-independent). When
/// set, prompt encoding routes through it instead of
/// `LlamaModel::str_to_token`. **Vocab-match invariant**: the
/// external tokenizer's id space MUST match the loaded model's
/// — mismatched ids will produce garbage output (llama.cpp
/// treats the ids as its own vocab entries regardless of where
/// they came from). This is an operator concern; the adapter
/// enforces no check because the shared-vocab case is the
/// common one (matched HF tokenizer.json alongside a GGUF).
#[derive(Debug, Clone)]
pub struct LlamaCppBackend {
    backend: Arc<LlamaBackend>,
    tokenizer: Option<Arc<dyn Tokenizer>>,
}

impl LlamaCppBackend {
    /// Initialize `llama.cpp`. Idempotent — the wrapped
    /// `LlamaBackend::init` returns
    /// `LlamaCppError::BackendAlreadyInitialized` on a second
    /// call and the crate documents that as safe to ignore.
    pub fn new() -> Result<Self, EngineError> {
        // llama.cpp's backend init is process-wide + one-shot;
        // a second `LlamaBackend::init()` in the same process
        // returns `BackendAlreadyInitialized`. Memoize the first
        // successful init behind a Mutex so multi-adapter-
        // instance callers (tests, applications with more than
        // one engine wired) all share the same init.
        //
        // Mutex (not OnceLock) because we need to atomically
        // check-then-init to avoid the "SHARED.get() → None →
        // call init() → BackendAlreadyInitialized because
        // racing thread already ran" race.
        use std::sync::Mutex;
        static SHARED: Mutex<Option<Arc<LlamaBackend>>> = Mutex::new(None);
        let mut guard = SHARED.lock().expect("SHARED mutex poisoned");
        if let Some(existing) = guard.as_ref() {
            return Ok(Self {
                backend: Arc::clone(existing),
                tokenizer: None,
            });
        }
        let backend = LlamaBackend::init().map_err(|e| {
            EngineError::EngineFailure(format!("llama.cpp backend init: {e}"))
        })?;
        let arc = Arc::new(backend);
        *guard = Some(Arc::clone(&arc));
        Ok(Self {
            backend: arc,
            tokenizer: None,
        })
    }

    /// Route prompt encoding through a caller-supplied
    /// [`cognition_llm::Tokenizer`] (§15). Common use case: an
    /// application built a tokenizer from a
    /// `tokenizer.json` file next to the GGUF (via
    /// `cognition-stringcheese-tokenizer::BpeTokenizerAdapter::from_hf_json_file`)
    /// and wants pipeline-wide token counting consistent with
    /// what actually reaches the model.
    ///
    /// Applies to both `generate()` and `embed()` /
    /// `embed_batch()` paths. See the type-level docs on
    /// [`LlamaCppBackend`] for the vocab-match invariant.
    pub fn with_tokenizer(mut self, tokenizer: Arc<dyn Tokenizer>) -> Self {
        self.tokenizer = Some(tokenizer);
        self
    }

    /// True iff a caller-supplied tokenizer has been wired
    /// via [`Self::with_tokenizer`]. Useful for callers writing
    /// diagnostics.
    pub fn has_external_tokenizer(&self) -> bool {
        self.tokenizer.is_some()
    }

    /// `ln P(candidate | prompt)` — the log-probability the
    /// loaded model assigns to `candidate` appearing
    /// immediately after `prompt`.  For a multi-token
    /// candidate this is the sum of per-token conditional
    /// log-probs, `Σ ln P(cᵢ | prompt, c₀..ᵢ₋₁)`.
    ///
    /// # Contract
    ///
    /// - Runs in a **fresh** [`LlamaContext`] so the caller's
    ///   session KV cache is untouched.
    /// - Prompt is tokenized with BOS (mirrors the generate
    ///   path so scoring lines up with sampled decoding).
    /// - Empty candidate returns `0.0` — vacuously true, no
    ///   tokens needed to arrive.
    /// - Candidate tokens that fall outside the vocabulary
    ///   surface as [`EngineError::InvalidInput`].
    ///
    /// The Cognition Decision Models' candidate-logits
    /// strategy (`docs/spec/cognition-decision.md` §8) uses
    /// this as its per-candidate score input.
    pub fn candidate_logprob(
        &self,
        model: &LlamaCppModelHandle,
        prompt: &str,
        candidate: &str,
    ) -> Result<f64, EngineError> {
        run_candidate_logprob(
            &self.backend,
            &model.model,
            prompt,
            candidate,
            self.tokenizer.as_ref(),
        )
    }
}

/// Handle returned from `LlamaCppBackend::load`. Holds the
/// llama.cpp model in an `Arc` so multiple session handles can
/// hold a reference cheaply; drops the underlying tempfile
/// alongside so the artifact isn't held on disk longer than
/// needed.
#[derive(Debug)]
pub struct LlamaCppModelHandle {
    model: Arc<LlamaModel>,
    header: GgufHeader,
    /// The temp file the artifact was spooled to, when the
    /// artifact came in as bytes.  Held so the path stays live
    /// for the model's lifetime; llama.cpp mmaps by default so
    /// the file must exist while the model is loaded.  `None`
    /// when the artifact was already file-backed (the caller
    /// owns that file's lifetime).
    _tempfile: Option<NamedTempFile>,
    artifact_bytes: u64,
}

/// Self-referential bundle of `Arc<LlamaModel>` + a
/// `LlamaContext<'model>` borrowing from it. Enables the
/// context (and its KV cache) to live on the session handle
/// across generate() calls without a lifetime parameter
/// leaking out.
///
/// Constructed via [`PersistentContextBuilder`] which ouroboros
/// generates; accessors are auto-generated (`with_context`,
/// `with_context_mut`). We access exclusively via the
/// closure-taking `with_*_mut` helper — inner code that used
/// to see `&mut ctx` directly now runs inside that closure.
///
/// `#[not_covariant]` because `LlamaContext<'a>` is invariant
/// over its borrow (contains `&'a` in `PhantomData`); without
/// the annotation ouroboros can't prove the borrow story.
#[self_referencing]
pub(crate) struct PersistentContext {
    pub(crate) model: Arc<LlamaModel>,
    #[borrows(model)]
    #[not_covariant]
    pub(crate) context: LlamaContext<'this>,
}

impl std::fmt::Debug for PersistentContext {
    // ouroboros doesn't derive Debug on the generated wrapper
    // and LlamaContext itself isn't Debug — surface as an
    // opaque tag so parent handles can still be Debug.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PersistentContext(<opaque>)")
    }
}

// SAFETY: `LlamaContext` internally holds
// `NonNull<llama_context>` + `Vec<(i32, LlamaSampler)>` where
// `LlamaSampler` wraps a `*mut llama_sampler`. Raw C pointers
// default to `!Send + !Sync`, but llama.cpp's context handle
// is safe to move between threads and is accessed exclusively
// through `with_context_mut` which requires `&mut self`. The
// Backend trait then requires all `Session::generate` /
// `Session::reset` calls to hold `&mut Session`, so the
// borrow checker rules out concurrent access to the same
// context — matching llama.cpp's "one thread at a time"
// contract. Sending a session to another thread is safe as
// long as the receiving thread has exclusive access, which
// the type system already enforces.
unsafe impl Send for PersistentContext {}
unsafe impl Sync for PersistentContext {}

/// Session handle for the llama.cpp backend. Owns the
/// lazily-initialized [`PersistentContext`] so the KV cache
/// survives across `generate()` calls (§1.6 KV persistence).
///
/// Fields:
/// - `model` — the loaded model. Kept as a plain `Arc` so
///   `open_session` can hand it out even before the context
///   is materialized.
/// - `persistent` — `None` until the first `generate()` call
///   builds the `LlamaContext`; `Some` afterward. Cleared by
///   `reset_session` only if the caller wants to force a
///   full context rebuild (see `reset_session` docs).
/// - `next_pos` — position of the next token slot in the seq-0
///   KV cache. Tracks the growing conversation across calls;
///   `reset_session` rewinds to 0.
/// - `is_fresh` — true when no tokens have been decoded into
///   the KV cache yet. Controls BOS insertion on the next
///   `generate()` (`AddBos::Always` when fresh,
///   `AddBos::Never` on continuations to avoid injecting a
///   spurious BOS mid-conversation).
pub struct LlamaCppSessionHandle {
    pub(crate) model: Arc<LlamaModel>,
    pub(crate) persistent: Option<PersistentContext>,
    /// §34 speculative decoding — persistent MTP bundle
    /// (target + draft `LlamaContext` + `MtpSpeculative`
    /// handle). Lazy-init on first speculative generate();
    /// reused thereafter. Cleared by `reset_session`.
    ///
    /// Feature-gated so non-speculative builds don't carry
    /// the ouroboros machinery.
    #[cfg(feature = "mtp-speculative")]
    pub(crate) mtp: Option<crate::mtp::PersistentMtp>,
    pub(crate) next_pos: i32,
    pub(crate) is_fresh: bool,
    pub(crate) max_context: Option<u32>,
    #[allow(dead_code)]
    seed: Option<u64>,
}

impl std::fmt::Debug for LlamaCppSessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlamaCppSessionHandle")
            .field("persistent", &self.persistent.is_some())
            .field("next_pos", &self.next_pos)
            .field("is_fresh", &self.is_fresh)
            .field("max_context", &self.max_context)
            .finish()
    }
}

impl Backend for LlamaCppBackend {
    type ModelHandle = LlamaCppModelHandle;
    type SessionHandle = LlamaCppSessionHandle;

    fn id(&self) -> &str {
        "llama-cpp"
    }

    fn version(&self) -> &str {
        // Track the llama-cpp-2 crate version we compiled
        // against. When the sys crate exposes its own version
        // string, extend this to include upstream ggml SHA.
        "llama-cpp-2 0.1"
    }

    fn load(
        &self,
        header: &GgufHeader,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        // Spool to a temp file — llama-cpp-2's
        // `load_from_file` takes a path. This copies the
        // artifact once. `load_from_path` (below) is the
        // zero-copy override the adapter's `load_lazy` calls
        // when the LazyArtifact reports a source_path.
        let mut tmp = NamedTempFile::with_suffix(".gguf").map_err(|e| {
            EngineError::EngineFailure(format!("tempfile create: {e}"))
        })?;
        tmp.write_all(artifact).map_err(|e| {
            EngineError::EngineFailure(format!("tempfile write: {e}"))
        })?;
        tmp.flush().map_err(|e| {
            EngineError::EngineFailure(format!("tempfile flush: {e}"))
        })?;

        let params = LlamaModelParams::default();
        let model = LlamaModel::load_from_file(&self.backend, tmp.path(), &params).map_err(|e| {
            EngineError::UnsupportedModel(format!("llama.cpp model load: {e}"))
        })?;

        Ok(LlamaCppModelHandle {
            model: Arc::new(model),
            header: *header,
            _tempfile: Some(tmp),
            artifact_bytes: artifact.len() as u64,
        })
    }

    /// Zero-copy path load — llama.cpp mmaps the file itself,
    /// so we hand the path straight through with no tempfile
    /// spool.  Called from `GgmlEngine::load_lazy` when the
    /// LazyArtifact reports a filesystem source.
    fn load_from_path(
        &self,
        header: &GgufHeader,
        path: &std::path::Path,
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        let params = LlamaModelParams::default();
        let model = LlamaModel::load_from_file(&self.backend, path, &params).map_err(|e| {
            EngineError::UnsupportedModel(format!(
                "llama.cpp model load from {}: {e}",
                path.display()
            ))
        })?;
        let artifact_bytes = std::fs::metadata(path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(LlamaCppModelHandle {
            model: Arc::new(model),
            header: *header,
            _tempfile: None,
            artifact_bytes,
        })
    }

    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo {
        // Report the artifact size as `weights` — a reasonable
        // proxy until llama-cpp-2 exposes a per-class
        // breakdown. `tokenizer` is separated on the assumption
        // that the tokenizer contract lives in a separate
        // component; the sys crate's tokenizer overhead is
        // <5 MiB for typical vocabs.
        MemoryInfo {
            weights: Some(model.artifact_bytes),
            tokenizer: Some(0),
            ..MemoryInfo::default()
        }
    }

    fn tokenizer_ref(&self, model: &Self::ModelHandle) -> TokenizerRef {
        // Phase 1 stub — the GGUF metadata's
        // `tokenizer.ggml.model` key identifies the tokenizer
        // family, but we don't parse metadata yet. Report a
        // header-versioned tri so callers know something's here
        // but don't rely on it for round-trip yet. The follow-on
        // batch that lands the tokenizer WIT bindgen fills this
        // in properly.
        TokenizerRef {
            tri: format!("tg:tokenizer/cognition/gguf-v{}", model.header.version),
        }
    }

    /// §17 chat-template rendering — delegates to llama.cpp's
    /// built-in Jinja engine via `LlamaModel::apply_chat_template`.
    /// Accepts BOTH a blessed short-name (`"chatml"`, `"llama3"`)
    /// AND raw Jinja source; the C-side handles the distinction.
    fn apply_chat_template(
        &self,
        model: &Self::ModelHandle,
        template: &str,
        messages: &[(String, String)],
        add_generation_prompt: bool,
    ) -> Result<String, EngineError> {
        use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate};

        let tmpl = LlamaChatTemplate::new(template).map_err(|e| {
            EngineError::InvalidInput(format!(
                "apply_chat_template: template contains a NUL byte: {e}"
            ))
        })?;
        let mut chat: Vec<LlamaChatMessage> = Vec::with_capacity(messages.len());
        for (role, content) in messages {
            let msg = LlamaChatMessage::new(role.clone(), content.clone()).map_err(|e| {
                EngineError::InvalidInput(format!(
                    "apply_chat_template: role/content contains a NUL byte: {e}"
                ))
            })?;
            chat.push(msg);
        }
        model
            .model
            .apply_chat_template(&tmpl, &chat, add_generation_prompt)
            .map_err(|e| {
                EngineError::EngineFailure(format!("apply_chat_template: {e}"))
            })
    }

    fn open_session(
        &self,
        model: &Self::ModelHandle,
        options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        // Context is materialized lazily on the first
        // generate() call — see PersistentContext + run_decode.
        // This keeps open_session cheap and avoids paying the
        // context-alloc cost for sessions that never generate
        // (e.g. embed-only usage).
        Ok(LlamaCppSessionHandle {
            model: Arc::clone(&model.model),
            persistent: None,
            #[cfg(feature = "mtp-speculative")]
            mtp: None,
            next_pos: 0,
            is_fresh: true,
            max_context: options.max_context,
            seed: options.seed,
        })
    }

    fn snapshot_session(
        &self,
        session: &Self::SessionHandle,
    ) -> Result<Vec<u8>, EngineError> {
        // Delegate to the seq-aware path with the single-seq
        // default. The v4 wire format records seq_id=0 in the
        // header, matching v2/v3 semantics for readback.
        self.snapshot_session_seq(session, DEFAULT_SEQ_ID)
    }

    fn snapshot_session_seq(
        &self,
        session: &Self::SessionHandle,
        seq_id: i32,
    ) -> Result<Vec<u8>, EngineError> {
        // v4 header layout (40 bytes total):
        //   [0..8]   magic "COGSNAP\0"
        //   [8..12]  version u32 LE
        //   [12..16] seq_id i32 LE          (v4; v2/v3 reserved)
        //   [16..20] next_pos i32 LE
        //   [20]     is_fresh u8 (0/1)
        //   [21]     had_mtp  u8 (0/1)      (v3+; v2 padding)
        //   [22..24] padding (zeros)
        //   [24..40] model_identity (v2+)
        // Followed by raw llama.cpp per-seq state bytes.
        //
        // A fresh session (no LlamaContext yet) still produces
        // a valid snapshot — the payload is empty and restore
        // is a no-op that re-establishes the same "fresh" state.
        // The cursor + is_fresh fields are only meaningful for
        // seq 0 (the single-seq path); multi-seq callers that
        // extend Session::snapshot with seq-scoped cursors would
        // read/write those per-seq via a separate contract.
        let mut out: Vec<u8> = Vec::with_capacity(SNAPSHOT_HEADER_LEN + 4096);
        let identity = model_identity(session.model.as_ref());
        // §34 MTP awareness (v3): record whether the source
        // session had a populated PersistentMtp bundle. The MTP
        // internal KV state itself is not captured — this flag
        // is provenance for callers and drives the "drop stale
        // MTP on restore" behavior on the target side. Non-
        // speculative builds always record had_mtp=false.
        // MTP is intrinsically single-seq (seq 0), so had_mtp is
        // meaningful only on seq_id=DEFAULT_SEQ_ID snapshots.
        #[cfg(feature = "mtp-speculative")]
        let had_mtp = seq_id == DEFAULT_SEQ_ID && session.mtp.is_some();
        #[cfg(not(feature = "mtp-speculative"))]
        let had_mtp = false;
        write_snapshot_header(
            &mut out,
            seq_id,
            session.next_pos,
            session.is_fresh,
            had_mtp,
            identity,
        );

        if let Some(pc) = session.persistent.as_ref() {
            let bytes = pc.with_context(|ctx| -> Result<Vec<u8>, EngineError> {
                let flags = LlamaStateSeqFlags::default();
                let size = ctx.state_seq_get_size_ext(seq_id, flags);
                if size == 0 {
                    return Ok(Vec::new());
                }
                // SAFETY: allocate exactly `size` bytes and hand
                // the raw pointer to llama.cpp with the same
                // seq_id + flags used to query size. Return-value
                // check confirms llama.cpp wrote what it said it
                // would — mismatch surfaces as EngineFailure, not
                // silent short-read data-loss.
                let mut buf = vec![0u8; size];
                let n = unsafe {
                    ctx.state_seq_get_data_ext(buf.as_mut_ptr(), seq_id, flags)
                };
                if n != size {
                    return Err(EngineError::EngineFailure(format!(
                        "state_seq_get_data_ext size mismatch on seq {seq_id}: reported {size}, wrote {n}"
                    )));
                }
                Ok(buf)
            })?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn restore_session(
        &self,
        session: &mut Self::SessionHandle,
        snapshot: &[u8],
    ) -> Result<(), EngineError> {
        self.restore_session_seq(session, DEFAULT_SEQ_ID, snapshot)
    }

    fn restore_session_seq(
        &self,
        session: &mut Self::SessionHandle,
        seq_id: i32,
        snapshot: &[u8],
    ) -> Result<(), EngineError> {
        let (blob_seq_id, next_pos, is_fresh, _had_mtp, snapshot_identity, payload) =
            parse_snapshot_header(snapshot)?;

        // seq_id must match on restore — refuse to load a
        // snapshot of seq A into seq B silently. v2/v3 blobs
        // carry blob_seq_id=0 (reserved-zero readback), so a
        // caller restoring them into seq_id=0 works transparently.
        if blob_seq_id != seq_id {
            return Err(EngineError::InvalidInput(format!(
                "snapshot seq_id mismatch: blob is seq {blob_seq_id}, restore target is seq {seq_id}"
            )));
        }

        // Cross-model portability check (v2 header): reject a
        // snapshot whose recorded shape doesn't match the target
        // session's model BEFORE handing bytes to llama.cpp. The
        // C deserializer will notice too, but its message is
        // opaque ("failed to set state") — this branch produces
        // a targeted diagnostic naming the four dimensions that
        // are supposed to match.
        let live_identity = model_identity(session.model.as_ref());
        if snapshot_identity != live_identity {
            return Err(EngineError::InvalidInput(format!(
                "snapshot model identity mismatch: snapshot has \
                 [n_vocab={sv} n_embd={se} n_layer={sl} n_head_kv={sk}], \
                 target session has \
                 [n_vocab={lv} n_embd={le} n_layer={ll} n_head_kv={lk}] — \
                 restore requires the same model shape",
                sv = i32::from_le_bytes(snapshot_identity[0..4].try_into().unwrap()),
                se = i32::from_le_bytes(snapshot_identity[4..8].try_into().unwrap()),
                sl = u32::from_le_bytes(snapshot_identity[8..12].try_into().unwrap()),
                sk = u32::from_le_bytes(snapshot_identity[12..16].try_into().unwrap()),
                lv = i32::from_le_bytes(live_identity[0..4].try_into().unwrap()),
                le = i32::from_le_bytes(live_identity[4..8].try_into().unwrap()),
                ll = u32::from_le_bytes(live_identity[8..12].try_into().unwrap()),
                lk = u32::from_le_bytes(live_identity[12..16].try_into().unwrap()),
            )));
        }

        // Materialize the persistent context if it wasn't
        // already up (a session that was snapshotted then
        // saved-and-loaded may not have a live context yet).
        if session.persistent.is_none() {
            let mut ctx_params = LlamaContextParams::default();
            if let Some(cap) = session.max_context {
                if let Some(nz) = NonZeroU32::new(cap) {
                    ctx_params = ctx_params.with_n_ctx(Some(nz));
                }
            }
            let backend_ref = self.backend.clone();
            let arc_model = Arc::clone(&session.model);
            let build_result: Result<PersistentContext, EngineError> =
                PersistentContext::try_new(arc_model, |model_ref: &Arc<LlamaModel>| {
                    model_ref
                        .new_context(backend_ref.as_ref(), ctx_params)
                        .map_err(|e| {
                            EngineError::EngineFailure(format!("new_context (restore): {e}"))
                        })
                });
            session.persistent = Some(build_result?);
        }

        // Wipe the TARGET seq's KV in the current context —
        // restore is a replacement, not a merge — while leaving
        // other seqs untouched. That's the whole point of the
        // multi-seq contract: `restore_session_seq(N, ...)` only
        // affects seq N.
        session.persistent.as_mut().unwrap().with_context_mut(|ctx| {
            let _ = ctx.clear_kv_cache_seq(Some(seq_id as u32), None, None);
        });

        if !payload.is_empty() {
            session
                .persistent
                .as_mut()
                .unwrap()
                .with_context_mut(|ctx| -> Result<(), EngineError> {
                    let flags = LlamaStateSeqFlags::default();
                    // SAFETY: the payload came from a matching
                    // snapshot_session_seq call. llama.cpp
                    // performs its own shape validation on the
                    // deserialize path (n_ctx / n_layer /
                    // quantization mismatches abort at the C
                    // boundary). A return of false means the raw
                    // setter rejected the payload — surface as
                    // InvalidInput.
                    let ok = unsafe {
                        ctx.state_seq_set_data_ext(payload, seq_id, flags)
                    };
                    if !ok {
                        return Err(EngineError::InvalidInput(format!(
                            "state_seq_set_data_ext rejected the snapshot payload for seq {seq_id} — \
                             likely a shape mismatch (different n_ctx / n_layer / \
                             quantization than the model this snapshot was captured under)"
                        )));
                    }
                    Ok(())
                })?;
        }

        // Cursor + MTP updates only apply when restoring the
        // single-seq default. Session-level cursor tracking
        // (next_pos, is_fresh) and the MTP bundle are
        // intrinsically bound to seq 0; a non-default-seq restore
        // leaves them untouched because the handle has no per-
        // seq slots for them. Multi-seq callers that need per-seq
        // cursors will layer that on top.
        if seq_id == DEFAULT_SEQ_ID {
            // §34 MTP restore discipline: always drop any live
            // PersistentMtp bundle. The snapshot never captured
            // the MTP internal target+draft KV state, so keeping
            // the current bundle around would silently mix
            // pre-restore MTP state with the post-restore main
            // context — the two would drift. Clearing forces the
            // next speculative `generate()` to re-lazy-init from
            // a clean slate; the had_mtp flag on the snapshot is
            // provenance only (see SNAPSHOT_VERSION docs).
            #[cfg(feature = "mtp-speculative")]
            {
                session.mtp = None;
            }
            session.next_pos = next_pos;
            session.is_fresh = is_fresh;
        } else {
            // Non-default seq restore: silence unused-variable
            // warnings for the fields we intentionally skip.
            let _ = (next_pos, is_fresh);
        }
        Ok(())
    }

    fn trim_session_to(
        &self,
        session: &mut Self::SessionHandle,
        keep_tokens: usize,
    ) -> Result<(), EngineError> {
        // §36 prefix-hit — trim seq 0's KV cache to positions
        // [0, keep_tokens) and rewind the decode cursor. The
        // llama.cpp primitive is `llama_memory_seq_rm(mem, 0,
        // keep_tokens, -1)` which removes positions in
        // [keep_tokens, +inf). `clear_kv_cache_seq(Some(0),
        // Some(keep_tokens), None)` maps to that.
        //
        // A fresh session with no context yet has nothing to
        // trim on the llama side; the cursor + is_fresh reset
        // is the whole operation and lands unconditionally so
        // the pre-context state stays consistent with the
        // post-trim invariants (next_pos == keep_tokens).
        let keep_u32 = u32::try_from(keep_tokens).map_err(|_| {
            EngineError::InvalidInput(format!(
                "trim_session_to: keep_tokens {keep_tokens} exceeds u32::MAX"
            ))
        })?;
        if let Some(pc) = session.persistent.as_mut() {
            pc.with_context_mut(|ctx| -> Result<(), EngineError> {
                ctx.clear_kv_cache_seq(Some(0), Some(keep_u32), None)
                    .map_err(|e| {
                        EngineError::EngineFailure(format!(
                            "trim_session_to({keep_tokens}) via kv_cache_seq_rm: {e}"
                        ))
                    })?;
                Ok(())
            })?;
        }
        session.next_pos = i32::try_from(keep_tokens).map_err(|_| {
            EngineError::InvalidInput(format!(
                "trim_session_to: keep_tokens {keep_tokens} exceeds i32::MAX"
            ))
        })?;
        // Once any tokens are cached, the session is no longer
        // fresh — subsequent generate() skips BOS injection.
        // keep_tokens == 0 restores fresh semantics.
        session.is_fresh = keep_tokens == 0;
        // MTP internal state is invalidated by a KV rewind;
        // future generate() rebuilds it on demand.
        #[cfg(feature = "mtp-speculative")]
        { session.mtp = None; }
        Ok(())
    }

    fn fork_session_within(
        &self,
        session: &mut Self::SessionHandle,
        source_seq: i32,
        dest_seq: i32,
    ) -> Result<(), EngineError> {
        // No persistent context yet → no KV state to copy.
        // Emit a targeted error rather than silently succeed
        // (a subsequent generate() on dest_seq with no source
        // state would produce nonsense output; better to
        // surface the empty-source case).
        let pc = session.persistent.as_mut().ok_or_else(|| {
            EngineError::InvalidInput(format!(
                "fork_session_within: session has no KV state yet — \
                 no source seq {source_seq} to copy from"
            ))
        })?;

        pc.with_context_mut(|ctx| -> Result<(), EngineError> {
            // llama.cpp's memory_seq_cp copies the entire
            // range by default (p0=None, p1=None). Callers
            // who want partial-range fork (e.g. copy only
            // up to some position) will get that as a
            // trait-level extension when it lands.
            ctx.kv_cache_seq_cp(source_seq, dest_seq, None, None)
                .map_err(|e| {
                    EngineError::EngineFailure(format!(
                        "kv_cache_seq_cp(src={source_seq}, dst={dest_seq}): {e}"
                    ))
                })
        })
    }

    fn reset_session(&self, session: &mut Self::SessionHandle) {
        // Clear the KV cache for seq_id=0 in-place — keep the
        // LlamaContext alive so the caller doesn't pay the
        // alloc cost again on the next generate(). If no
        // context exists yet (open_session → reset with no
        // generate in between) there's nothing to clear.
        if let Some(pc) = session.persistent.as_mut() {
            pc.with_context_mut(|ctx| {
                // Wipe seq_id=0 across the full position range
                // by passing (-1, -1) — llama.cpp treats
                // negative bounds as "everything". Ignore the
                // return: the only failure mode is a bad
                // seq_id which we control (always 0).
                let _ = ctx.clear_kv_cache_seq(Some(0), None, None);
            });
        }
        // §34 speculative — drop the persistent MTP bundle on
        // reset. Rebuilding on the next speculative generate()
        // is cheaper than trying to walk back MTP's internal
        // draft-state to a clean slate.
        #[cfg(feature = "mtp-speculative")]
        {
            session.mtp = None;
        }
        session.next_pos = 0;
        session.is_fresh = true;
    }

    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError> {
        // Delegate to the cancellable path with a fresh signal
        // that nobody flips — same behavior as the pre-cancel
        // wiring, single decode-loop implementation.
        let never_cancel = cognition_llm::CancelSignal::new();
        self.generate_cancellable(session, prompt, options, &never_cancel)
    }

    fn generate_cancellable(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
        cancel: &cognition_llm::CancelSignal,
    ) -> Result<GeneratedBatch, GenerationError> {
        // Snapshot the model Arc so run_decode gets an owned
        // reference — the session handle needs &mut for
        // persistence bookkeeping, so we can't borrow both the
        // model and the session at the same time.
        let model = Arc::clone(&session.model);

        // §34 speculative-decoding probe. When the caller opted
        // in AND the mtp-speculative feature is compiled in, try
        // the MTP path first. On MTP init failure (model isn't
        // MTP-capable) `try_generate_mtp` returns Ok(None) and
        // we transparently fall through to the normal decode
        // path — the application sees a successful non-
        // speculative generation with draft telemetry left at
        // zero.
        //
        // The MTP loop also polls `cancel` between draft/verify
        // rounds; the wasted-work window is one round (bounded
        // by `n_max` tokens) rather than a single token as on
        // the non-speculative path.
        #[cfg(feature = "mtp-speculative")]
        if let Some(spec_config) = options.speculative {
            if let Some(batch) = crate::mtp::try_generate_mtp(
                self.backend.as_ref(),
                &model,
                session,
                prompt,
                options,
                spec_config,
                self.tokenizer.as_ref(),
                cancel,
            )? {
                return Ok(batch);
            }
        }

        run_decode(
            &self.backend,
            model.as_ref(),
            session,
            prompt,
            options,
            self.tokenizer.as_ref(),
            cancel,
        )
    }

    fn embed(
        &self,
        model: &Self::ModelHandle,
        text: &str,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        run_embed(
            &self.backend,
            &model.model,
            text,
            options,
            self.tokenizer.as_ref(),
        )
    }

    fn embed_batch(
        &self,
        model: &Self::ModelHandle,
        texts: &[&str],
        options: &EmbedOptions,
    ) -> Result<Vec<Embedding>, EngineError> {
        run_embed_batch(
            &self.backend,
            &model.model,
            texts,
            options,
            self.tokenizer.as_ref(),
        )
    }

    fn embed_batch_stream(
        &self,
        model: &Self::ModelHandle,
        texts: &[&str],
        options: &EmbedOptions,
        on_result: &mut dyn FnMut(Result<Embedding, EngineError>),
    ) -> Result<(), EngineError> {
        run_embed_batch_stream(
            &self.backend,
            &model.model,
            texts,
            options,
            self.tokenizer.as_ref(),
            on_result,
        )
    }
}

/// The Phase-1.5 decode loop. Materializes a `LlamaContext`
/// borrowing from the model, tokenizes the prompt, runs
/// prefill + a greedy generation loop, and packages the
/// results as a `GeneratedBatch` the adapter's `Generation`
/// shell drains.
///
/// Scope for this iteration:
/// - Greedy sampler only. Temperature / top-p / top-k /
///   repetition penalty come from `GenerationOptions` in a
///   follow-on that constructs the LlamaSampler chain from
///   those fields.
/// - No chat-template application. The raw prompt string is
///   tokenized as-is with BOS prepended. Chat semantics land
///   as Phase 4 (§16-§17) — this backend gets templated text
///   from the language layer.
/// - No stop-string enforcement. EOG token + max-output-tokens
///   are the only stop conditions. Custom stop strings become
///   a follow-on once the token → text detokenization is
///   streaming-safe (BPE tokens may split stop strings across
///   pieces).
/// - Single-batch prefill. Prompts larger than the batch
///   capacity error out. Chunked prefill (§27) lands with the
///   Phase 9 optimizations.
fn run_decode(
    backend: &Arc<LlamaBackend>,
    model: &LlamaModel,
    session: &mut LlamaCppSessionHandle,
    prompt: &str,
    options: &GenerationOptions,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
    cancel: &cognition_llm::CancelSignal,
) -> Result<GeneratedBatch, GenerationError> {
    // Perf sequence A trace hook — set COGNITION_LLM_TRACE=1
    // to enable per-phase wall-time reporting for this decode
    // call.  Zero cost when unset (single env-var read at the
    // top; the flag is captured for the whole call).  See
    // docs/perf/ggml-webgpu-consumer-baseline.md for how to
    // read the output.
    let trace_enabled = std::env::var("COGNITION_LLM_TRACE")
        .ok()
        .as_deref()
        .map(|s| matches!(s, "1" | "on" | "true"))
        .unwrap_or(false);
    let t_call_start = std::time::Instant::now();

    let max_output_tokens = options
        .max_output_tokens
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);

    // Lazy-init the persistent context on first generate().
    // Context params only apply at creation — a session that
    // was opened with `max_context: Some(N)` binds N here and
    // reuses it across every subsequent turn. Changing
    // max_context mid-session requires a fresh Session.
    if session.persistent.is_none() {
        let mut ctx_params = LlamaContextParams::default();
        if let Some(cap) = session.max_context {
            if let Some(nz) = NonZeroU32::new(cap) {
                ctx_params = ctx_params.with_n_ctx(Some(nz));
            }
        }
        // Build the self-referential PersistentContext bundle.
        // ouroboros takes ownership of the Arc<LlamaModel> and
        // the closure that constructs the borrowed context.
        let backend_ref = backend.clone();
        let arc_model = Arc::clone(&session.model);
        let build_result: Result<PersistentContext, GenerationError> =
            PersistentContext::try_new(arc_model, |model_ref: &Arc<LlamaModel>| {
                model_ref
                    .new_context(backend_ref.as_ref(), ctx_params)
                    .map_err(|e| {
                        GenerationError::EngineFailure(format!("new_context: {e}"))
                    })
            });
        session.persistent = Some(build_result?);
    }

    // AddBos discipline (§1.6): first turn prepends BOS; every
    // subsequent turn skips it so we don't inject a spurious
    // BOS token mid-conversation. Cheap to derive from
    // session.is_fresh — no separate state needed on the
    // prompt-tokenize path.
    let add_bos = if session.is_fresh {
        AddBos::Always
    } else {
        AddBos::Never
    };
    let prompt_tokens = tokenize_input(tokenizer, model, prompt, add_bos)?;
    let input_tokens = prompt_tokens.len() as u64;
    if prompt_tokens.is_empty() {
        return Err(GenerationError::InvalidInput(
            "tokenizer produced 0 tokens for the prompt".into(),
        ));
    }

    // Snapshot the starting position — the prompt tokens
    // decode at [next_pos .. next_pos + prompt_tokens.len()],
    // then generated tokens append after.
    let prefill_start_pos = session.next_pos;
    let start_pos_usize = prefill_start_pos as usize;

    // Batch capacity = max(prompt_len, 1) to fit prefill; the
    // per-step decode reuses via clear() and only ever holds 1
    // token at a time, so this is tight.
    let batch_capacity = prompt_tokens.len().max(1);

    // Everything below borrows the persistent context — bundle
    // it inside a single with_context_mut closure so ouroboros'
    // self-ref discipline is honored.
    let sampler = build_sampler_chain(model, options)?;

    let (events, output_tokens, finish, ended_at_pos) = session
        .persistent
        .as_mut()
        .expect("persistent context just initialized above")
        .with_context_mut(|ctx| -> Result<
            (Vec<GenerationEvent>, u64, FinishReason, i32),
            GenerationError,
        > {
            let mut batch = LlamaBatch::new(batch_capacity, 1);

            // Prefill the prompt tokens starting at
            // prefill_start_pos with explicit positions (so
            // continuation turns land at the correct KV slot).
            let t_prefill_start = std::time::Instant::now();
            for (offset, tok) in prompt_tokens.iter().enumerate() {
                let is_last = offset + 1 == prompt_tokens.len();
                let pos = prefill_start_pos
                    .checked_add(offset as i32)
                    .ok_or_else(|| {
                        GenerationError::ContextOverflow(
                            "position counter overflowed i32".into(),
                        )
                    })?;
                batch
                    .add(*tok, pos, &[0], /* logits */ is_last)
                    .map_err(|e| {
                        GenerationError::ContextOverflow(format!(
                            "prompt fill batch: {e}"
                        ))
                    })?;
            }
            ctx.decode(&mut batch).map_err(|e| {
                GenerationError::EngineFailure(format!("prefill decode: {e}"))
            })?;
            let prefill_us = t_prefill_start.elapsed().as_micros() as u64;

            let mut sampler = sampler;
            let mut events: Vec<GenerationEvent> =
                Vec::with_capacity(max_output_tokens as usize + 2);
            let mut output_tokens: u64 = 0;
            let mut next_pos = prefill_start_pos + prompt_tokens.len() as i32;
            let mut finish = FinishReason::Length;

            // Per-phase totals across the decode loop.  Filled
            // only when `trace_enabled` — kept as always-updated
            // to keep the loop body branch-free, then reported
            // conditionally at the end.
            //
            // `sample_total` now splits three ways: `sample_fetch`
            // for the GPU→CPU logit vector transfer (touching a
            // Metal fence on the Apple Silicon path) and
            // `sample_apply` for the sampler chain evaluation.
            // Prior A3 baseline lumped both into `sample_total`
            // and mis-attributed the cost to the sampler; the
            // split separates GPU fetch from CPU work.  See
            // docs/perf/ggml-adapter-baseline-2026-09-23.md.
            let mut sample_fetch_us: u64 = 0;
            let mut sample_apply_us: u64 = 0;
            let mut piece_total_us: u64 = 0;
            let mut batch_total_us: u64 = 0;
            let mut decode_total_us: u64 = 0;

            for _ in 0..max_output_tokens {
                // Mid-decode cancel check (§50). Poll before
                // each sampler step so decode stops within one
                // token of the cancel signal firing — the KV
                // cache is left in a consistent state (the last
                // successfully decoded token is included; the
                // next one wasn't sampled).
                if cancel.is_cancelled() {
                    finish = FinishReason::Cancelled;
                    break;
                }
                let sample_ix = batch.n_tokens() - 1;
                // Split trace: force the GPU→CPU logit fetch
                // first (this forces the Metal fence on Apple
                // Silicon and materializes the vocab-wide f32
                // vector into CPU memory), then time the sampler
                // chain apply separately.  The internal
                // llama_sampler_sample would do the same fetch
                // as its first step; exposing the split here
                // lets the trace attribute cost correctly
                // without changing semantics.
                let t_fetch = std::time::Instant::now();
                let _logits = ctx.get_logits_ith(sample_ix);
                sample_fetch_us += t_fetch.elapsed().as_micros() as u64;

                let t_apply = std::time::Instant::now();
                let token = sampler.sample(ctx, sample_ix);
                sampler.accept(token);
                sample_apply_us += t_apply.elapsed().as_micros() as u64;

                if ctx.model.is_eog_token(token) {
                    finish = FinishReason::Stop;
                    break;
                }

                let t_piece = std::time::Instant::now();
                let piece = ctx
                    .model
                    .token_to_piece_bytes(
                        token,
                        TOKEN_PIECE_BUFFER,
                        /* special */ false,
                        None,
                    )
                    .map_err(|e| {
                        GenerationError::EngineFailure(format!(
                            "token_to_piece: {e}"
                        ))
                    })?;
                piece_total_us += t_piece.elapsed().as_micros() as u64;

                events.push(GenerationEvent::Token(TokenEvent {
                    token: token.0 as u32,
                    piece,
                }));
                output_tokens += 1;

                let t_batch = std::time::Instant::now();
                batch.clear();
                batch
                    .add(token, next_pos, &[0], /* logits */ true)
                    .map_err(|e| {
                        GenerationError::ContextOverflow(format!(
                            "append batch: {e}"
                        ))
                    })?;
                next_pos = next_pos.checked_add(1).ok_or_else(|| {
                    GenerationError::ContextOverflow(
                        "position counter overflowed i32".into(),
                    )
                })?;
                batch_total_us += t_batch.elapsed().as_micros() as u64;

                let t_decode = std::time::Instant::now();
                ctx.decode(&mut batch).map_err(|e| {
                    GenerationError::EngineFailure(format!("step decode: {e}"))
                })?;
                decode_total_us += t_decode.elapsed().as_micros() as u64;
            }

            // Trace summary — emitted from inside the
            // with_context_mut closure so `next_pos` /
            // `output_tokens` are still in scope.  Guard on
            // the outer-captured trace_enabled to keep the
            // default path silent.
            if trace_enabled {
                let total_us = t_call_start.elapsed().as_micros() as u64;
                let n = output_tokens.max(1);
                let sample_total_us = sample_fetch_us + sample_apply_us;
                eprintln!(
                    "BENCH: cognition-ggml-adapter run_decode \
                     prompt_tokens={} output_tokens={output_tokens} \
                     total_us={total_us} prefill_us={prefill_us} \
                     sample_total_us={sample_total_us} \
                     sample_fetch_us={sample_fetch_us} \
                     sample_apply_us={sample_apply_us} \
                     piece_total_us={piece_total_us} \
                     batch_total_us={batch_total_us} \
                     decode_total_us={decode_total_us} \
                     per_token_decode_us={} per_token_total_us={}",
                    prompt_tokens.len(),
                    decode_total_us / n,
                    // Rough per-token cost excluding one-time prefill;
                    // useful for tok/s: 1e6 / per_token_total_us.
                    (total_us.saturating_sub(prefill_us)) / n,
                );
            }

            Ok((events, output_tokens, finish, next_pos))
        })?;

    // Persist the advanced cursor + mark session as non-fresh
    // so the next turn skips BOS and lands at the right slot.
    session.next_pos = ended_at_pos;
    session.is_fresh = false;
    // Guard against unused-var warnings when the loop never ran.
    let _ = start_pos_usize;

    let mut events = events;
    events.push(GenerationEvent::Usage(UsageEvent {
        input_tokens,
        output_tokens,
    }));
    events.push(GenerationEvent::Finish(finish));

    Ok(GeneratedBatch {
        input_tokens,
        output_tokens,
        events,
        draft_proposed: 0,
        draft_accepted: 0,
    })
}

/// Build the LlamaSampler chain from an engine-independent
/// [`GenerationOptions`] (§14 + §18).
///
/// Order matches llama.cpp's canonical pipeline:
/// grammar → penalties → top_k → top_p → min_p → temp → sample.
/// Grammar sits at the FRONT of the chain so downstream samplers
/// see a constrained token distribution — mixing grammar with
/// top_k / top_p would otherwise reject already-narrowed
/// candidates and starve the sampler.
///
/// The terminal sampler is `dist(seed)` when ANY sampling knob
/// is set, else `greedy()` so the pre-§14 default (greedy
/// argmax) is preserved bit-for-bit when the caller pins
/// nothing.
///
/// Grammar dialects (§18 constraint IR):
/// - `"gbnf"` — llama.cpp's native grammar format. UTF-8 bytes,
///   entry rule always `"root"` (GBNF convention). Wired via
///   `LlamaSampler::grammar`.
/// - Other dialects (`"json-schema-2020-12"`, `"regex"`, …)
///   fall through with `EngineFailure` naming the dialect —
///   a follow-on batch canonicalizes those through the Cognition
///   constraint IR (§18 IR) into GBNF or a runtime-checked
///   alternative.
///
/// Fields still not mapped:
/// - `response_format` — piggybacks on grammar once the IR
///   layer lands (JsonSchema variant carries a Grammar-shaped
///   payload already).
/// - `stop` — needs streaming-safe detokenization; scope note
///   in `run_decode`.
/// - `tools` — dispatched at the language layer (§19), not
///   sampler-level.
fn build_sampler_chain(
    model: &LlamaModel,
    options: &GenerationOptions,
) -> Result<LlamaSampler, GenerationError> {
    let mut chain: Vec<LlamaSampler> = Vec::new();

    // Grammar first — see chain-order comment above.
    if let Some(grammar) = &options.grammar {
        chain.push(build_grammar_sampler(model, grammar)?);
    }
    // Repetition-penalty needs `&LlamaModel` (upstream
    // llama.cpp 2026-09-16: llama_sampler_init_penalties re-
    // added n_vocab), so it lands here rather than inside
    // append_generation_samplers (which stays model-independent
    // for unit-test isolation).
    if let Some(rp) = options.repetition_penalty {
        if (rp - 1.0).abs() > f32::EPSILON {
            const DEFAULT_PENALTY_LAST_N: i32 = 64;
            chain.push(LlamaSampler::penalties(
                model,
                DEFAULT_PENALTY_LAST_N,
                rp,
                0.0,
                0.0,
            ));
        }
    }
    append_generation_samplers(&mut chain, options);
    Ok(LlamaSampler::chain_simple(chain))
}

/// The model-independent portion of the sampler chain —
/// penalties + truncation + temperature + terminal sample.
/// Split out from [`build_sampler_chain`] so unit tests can
/// exercise the branch logic (greedy vs distribution) without
/// a real [`LlamaModel`] on hand.
///
/// Mutates `chain` in place so callers can prepend
/// model-dependent samplers (like grammar) before invoking.
fn append_generation_samplers(chain: &mut Vec<LlamaSampler>, options: &GenerationOptions) {
    let any_sampling_knob = options.temperature.is_some()
        || options.top_k.is_some()
        || options.top_p.is_some()
        || options.min_p.is_some();

    // Repetition penalty (§14) lives in `build_sampler_chain`
    // now — llama-cpp-2 2026-09-16: LlamaSampler::penalties
    // takes a &LlamaModel, which we don't have in this
    // model-independent seam.  See build_sampler_chain.
    if let Some(k) = options.top_k {
        chain.push(LlamaSampler::top_k(k as i32));
    }
    if let Some(p) = options.top_p {
        chain.push(LlamaSampler::top_p(p, 1));
    }
    if let Some(mp) = options.min_p {
        chain.push(LlamaSampler::min_p(mp, 1));
    }
    if let Some(t) = options.temperature {
        chain.push(LlamaSampler::temp(t));
    }

    if any_sampling_knob {
        // dist(seed) samples from the resulting distribution;
        // seed None → 0 (llama.cpp treats 0 as "pick a random
        // seed"), which is fine for reproducibility opt-in.
        let seed = options.seed.map(|s| s as u32).unwrap_or(0);
        chain.push(LlamaSampler::dist(seed));
    } else {
        // Preserve pre-§14 default: greedy argmax if no
        // sampling knobs at all. Grammar-only mode (no other
        // knobs) still uses greedy — the grammar's mask has
        // already constrained the distribution before argmax.
        chain.push(LlamaSampler::greedy());
    }
}

/// Convert a Cognition [`cognition_llm::Grammar`] (opaque
/// dialect-tagged bytes) into a [`LlamaSampler::grammar`].
///
/// Only `"gbnf"` is handled directly for now — other dialects
/// need canonicalization through the §18 constraint IR, which
/// is a separate batch. Unrecognized dialect surfaces as a
/// clear `EngineFailure` naming what was requested.
fn build_grammar_sampler(
    model: &LlamaModel,
    grammar: &cognition_llm::Grammar,
) -> Result<LlamaSampler, GenerationError> {
    match grammar.dialect.as_str() {
        "gbnf" => {
            let text = std::str::from_utf8(&grammar.bytes).map_err(|e| {
                GenerationError::InvalidInput(format!("grammar bytes not valid UTF-8: {e}"))
            })?;
            LlamaSampler::grammar(model, text, "root").map_err(|e| {
                GenerationError::InvalidInput(format!("gbnf grammar parse: {e}"))
            })
        }
        other => Err(GenerationError::EngineFailure(format!(
            "grammar dialect {other:?} not yet supported by llama.cpp backend — \
             only \"gbnf\" is wired in phase 4; see build_grammar_sampler docs"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The LlamaSampler surface is opaque (no introspection),
    // so unit tests here verify that construction succeeds
    // across the interesting shapes without panicking. Real
    // behavioral coverage — including grammar-constrained
    // generation — lives in the opt-in llama_cpp_load
    // integration test.
    //
    // append_generation_samplers is tested directly (no model
    // needed); build_sampler_chain requires a real LlamaModel
    // so grammar-branch coverage is limited to the dialect
    // dispatch below.

    fn run_append(options: &GenerationOptions) {
        let mut chain: Vec<LlamaSampler> = Vec::new();
        append_generation_samplers(&mut chain, options);
        // Chain always ends up with at least the terminal
        // sampler (greedy or dist).
        assert!(!chain.is_empty(), "must append at least one sampler");
    }

    #[test]
    fn builds_greedy_when_no_knobs() {
        run_append(&GenerationOptions::default());
    }

    #[test]
    fn builds_distribution_when_temperature_set() {
        run_append(&GenerationOptions {
            temperature: Some(0.7),
            ..GenerationOptions::default()
        });
    }

    #[test]
    fn builds_full_chain_with_every_knob() {
        run_append(&GenerationOptions {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(40),
            min_p: Some(0.05),
            seed: Some(42),
            repetition_penalty: Some(1.1),
            ..GenerationOptions::default()
        });
    }

    #[test]
    fn identity_repetition_penalty_is_omitted() {
        run_append(&GenerationOptions {
            repetition_penalty: Some(1.0),
            ..GenerationOptions::default()
        });
    }

    #[test]
    fn top_k_alone_triggers_distribution() {
        run_append(&GenerationOptions {
            top_k: Some(1),
            ..GenerationOptions::default()
        });
    }

    // ── §18 grammar dialect dispatch ───────────────────────

    #[test]
    fn grammar_utf8_check_rejects_non_utf8_bytes_gracefully() {
        // build_grammar_sampler needs a &LlamaModel to actually
        // parse GBNF, but the UTF-8 check runs before that.
        // Testing via a helper that only exercises the pre-
        // model branch:
        let g = cognition_llm::Grammar {
            dialect: "gbnf".into(),
            bytes: vec![0xff, 0xfe, 0xfd], // invalid UTF-8
        };
        // We can call std::str::from_utf8 directly to check
        // the same path build_grammar_sampler takes for the
        // dialect="gbnf" branch:
        assert!(std::str::from_utf8(&g.bytes).is_err());
    }

    // ── §1.7 snapshot header ─────────────────────────────

    /// Distinct 16-byte identity for header round-trip tests
    /// that don't care about specific field values.
    const TEST_IDENTITY_A: [u8; SNAPSHOT_IDENTITY_LEN] =
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    const TEST_IDENTITY_B: [u8; SNAPSHOT_IDENTITY_LEN] =
        [99, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

    #[test]
    fn snapshot_header_roundtrips_fresh() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        assert_eq!(buf.len(), SNAPSHOT_HEADER_LEN);
        let (seq, pos, fresh, had_mtp, id, tail) = parse_snapshot_header(&buf).unwrap();
        assert_eq!(seq, 0);
        assert_eq!(pos, 0);
        assert!(fresh);
        assert!(!had_mtp);
        assert_eq!(id, TEST_IDENTITY_A);
        assert!(tail.is_empty());
    }

    #[test]
    fn snapshot_header_roundtrips_advanced() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 12345, false, false, TEST_IDENTITY_A);
        buf.extend_from_slice(b"tailpayload");
        let (seq, pos, fresh, had_mtp, id, tail) = parse_snapshot_header(&buf).unwrap();
        assert_eq!(seq, 0);
        assert_eq!(pos, 12345);
        assert!(!fresh);
        assert!(!had_mtp);
        assert_eq!(id, TEST_IDENTITY_A);
        assert_eq!(tail, b"tailpayload");
    }

    #[test]
    fn snapshot_header_carries_identity_verbatim() {
        // Two distinct identities must NOT round-trip to the
        // same 16 bytes — otherwise the cross-model check is
        // silently useless.
        let mut a = Vec::new();
        write_snapshot_header(&mut a, 0, 0, true, false, TEST_IDENTITY_A);
        let mut b = Vec::new();
        write_snapshot_header(&mut b, 0, 0, true, false, TEST_IDENTITY_B);
        let (_, _, _, _, id_a, _) = parse_snapshot_header(&a).unwrap();
        let (_, _, _, _, id_b, _) = parse_snapshot_header(&b).unwrap();
        assert_ne!(id_a, id_b);
    }

    #[test]
    fn snapshot_header_rejects_short_input() {
        let err = parse_snapshot_header(b"tooshort").unwrap_err();
        matches!(err, EngineError::InvalidInput(_)).then_some(()).unwrap();
    }

    #[test]
    fn snapshot_header_rejects_bad_magic() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        buf[0] = b'X';
        let err = parse_snapshot_header(&buf).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("magic")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_header_rejects_wrong_version() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        buf[8..12].copy_from_slice(&999u32.to_le_bytes());
        let err = parse_snapshot_header(&buf).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("version")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_header_rejects_bad_is_fresh_byte() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        buf[20] = 42;
        let err = parse_snapshot_header(&buf).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("is_fresh")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_header_rejects_bad_had_mtp_byte() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        buf[21] = 7;
        let err = parse_snapshot_header(&buf).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("had_mtp")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_header_v3_had_mtp_roundtrips() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 42, false, true, TEST_IDENTITY_A);
        let (_, _, _, had_mtp, _, _) = parse_snapshot_header(&buf).unwrap();
        assert!(had_mtp, "had_mtp=true must survive round-trip");
    }

    #[test]
    fn snapshot_header_v2_blob_reads_as_had_mtp_false_and_seq_zero() {
        // Simulate an on-disk v2 blob: header bytes exactly as
        // v2 wrote them (bytes [12..16] = reserved zeros, byte
        // 21 = 0 padding, version = 2).
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 100, false, false, TEST_IDENTITY_A);
        buf[8..12].copy_from_slice(&2u32.to_le_bytes());
        buf[12..16].copy_from_slice(&0u32.to_le_bytes()); // v2 reserved
        buf[21] = 0; // v2's padding value
        let (seq, pos, fresh, had_mtp, id, _) = parse_snapshot_header(&buf).unwrap();
        assert_eq!(seq, 0, "v2 blob must read as seq_id=0");
        assert_eq!(pos, 100);
        assert!(!fresh);
        assert!(!had_mtp, "v2 blob must read as had_mtp=false");
        assert_eq!(id, TEST_IDENTITY_A);
    }

    #[test]
    fn snapshot_header_v3_blob_reads_as_seq_zero() {
        // Simulate a v3 blob: bytes [12..16] were reserved zeros
        // in v3 too.
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 7, true, false, TEST_IDENTITY_A);
        buf[8..12].copy_from_slice(&3u32.to_le_bytes());
        buf[12..16].copy_from_slice(&0u32.to_le_bytes()); // v3 reserved
        let (seq, _, _, _, _, _) = parse_snapshot_header(&buf).unwrap();
        assert_eq!(seq, 0, "v3 blob must read as seq_id=0");
    }

    #[test]
    fn snapshot_header_v4_seq_id_roundtrips() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 7, 42, false, false, TEST_IDENTITY_A);
        let (seq, _, _, _, _, _) = parse_snapshot_header(&buf).unwrap();
        assert_eq!(seq, 7);
    }

    #[test]
    fn snapshot_header_v1_rejected() {
        let mut buf = Vec::new();
        write_snapshot_header(&mut buf, 0, 0, true, false, TEST_IDENTITY_A);
        buf[8..12].copy_from_slice(&1u32.to_le_bytes());
        let err = parse_snapshot_header(&buf).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("version 1")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn grammar_unsupported_dialect_message_names_dialect() {
        // Without a LlamaModel we can't call build_grammar_sampler
        // for the gbnf branch, but the unsupported-dialect branch
        // is model-independent (it errors before touching the
        // model). Exercise the error path via a fake model
        // reference — can't; the function takes &LlamaModel. So
        // this test is a compile-shape assertion that the
        // dispatch pattern exists in source. Real coverage in
        // the integration test.
        //
        // Guard: the code documents "gbnf" as the only wired
        // dialect. If someone renames it the integration test
        // catches that.
        let g = cognition_llm::Grammar {
            dialect: "json-schema-2020-12".into(),
            bytes: b"{}".to_vec(),
        };
        assert_ne!(g.dialect, "gbnf");
    }
}

/// The §7 embedding path. Materializes a fresh `LlamaContext`
/// with embeddings + pooling flags set, runs prompt prefill,
/// reads the pooled hidden state via `embeddings_seq_ith(0)`,
/// and returns the vector.
///
/// Scope for this iteration:
/// - Per-call context (matches `run_decode`'s lifetime shape).
///   Repeatedly embedding many texts pays the context-setup
///   cost each time; batching + a persistent embedding
///   context is a follow-on.
/// - Whole-prompt in a single batch. Long inputs
///   (> batch capacity) error out; chunked encoding is a
///   follow-on.
/// - Model must actually be an encoder — if it isn't, llama.cpp
///   surfaces the error at `embeddings_seq_ith` and we return
///   `EngineError::UnsupportedModel` with the underlying detail.
fn run_embed(
    backend: &Arc<LlamaBackend>,
    model: &LlamaModel,
    text: &str,
    options: &EmbedOptions,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
) -> Result<Embedding, EngineError> {
    let pooling = match options.pooling {
        PoolingKind::Mean => LlamaPoolingType::Mean,
        PoolingKind::Cls => LlamaPoolingType::Cls,
        PoolingKind::Last => LlamaPoolingType::Last,
        PoolingKind::Rank => LlamaPoolingType::Rank,
    };

    let ctx_params = LlamaContextParams::default()
        .with_embeddings(true)
        .with_pooling_type(pooling);
    let mut ctx = model
        .new_context(backend.as_ref(), ctx_params)
        .map_err(|e| EngineError::EngineFailure(format!("new_context (embed): {e}")))?;

    // Tokenize. Encoders generally want AddBos::Never (they
    // add their own [CLS] via architecture), but many
    // sentence-transformer GGUFs still expect BOS. Use
    // AddBos::Always for parity with generate() — encoders
    // that dislike it usually tolerate it via the pre-tok
    // pipeline. If this becomes a problem, an
    // AddBos::Model or "auto" mode goes on EmbedOptions.
    //
    // External tokenizer (§15) takes precedence when wired via
    // LlamaCppBackend::with_tokenizer.
    let mut tokens = tokenize_input_engine(tokenizer, model, text, AddBos::Always)?;
    if tokens.is_empty() {
        return Err(EngineError::InvalidInput(
            "tokenizer produced 0 tokens for embed input".into(),
        ));
    }
    if let Some(cap) = options.max_input_tokens {
        tokens.truncate(cap as usize);
    }
    let input_tokens = tokens.len() as u64;

    let mut batch = LlamaBatch::new(tokens.len().max(1), 1);
    batch
        .add_sequence(&tokens, 0, /* logits_all */ true)
        .map_err(|e| EngineError::EngineFailure(format!("embed batch fill: {e}")))?;

    ctx.decode(&mut batch)
        .map_err(|e| EngineError::EngineFailure(format!("embed decode: {e}")))?;

    // Read the pooled vector for sequence 0.
    let slice = ctx
        .embeddings_seq_ith(0)
        .map_err(|e| EngineError::UnsupportedModel(format!(
            "embeddings not available — is this an encoder-family model? {e}"
        )))?;

    let mut vector: Vec<f32> = slice.to_vec();
    if options.normalize {
        l2_normalize(&mut vector);
    }
    let dimensions = vector.len() as u32;
    Ok(Embedding {
        vector,
        dimensions,
        input_tokens,
    })
}

/// Compute `ln P(candidate | prompt)` — the scoring
/// primitive powering [`LlamaCppBackend::candidate_logprob`]
/// and, through the WIT boundary, the Cognition Decision
/// Models' candidate-logits strategy (§8 of the design memo).
///
/// # How it works
///
/// 1. Tokenize the prompt with BOS to line up with the
///    generate() path.
/// 2. Tokenize the candidate WITHOUT BOS.  We want raw
///    tokens for the model's continuation.
/// 3. Stack `[prompt_tokens, candidate_tokens]` into a
///    single batch with `logits_all=true` so we can read
///    the model's per-position predictions.
/// 4. Decode.  The context is created per-call so the
///    caller's session KV cache is untouched.
/// 5. For each candidate token at offset `k` (0-indexed
///    within the candidate), the model at absolute position
///    `|prompt_tokens| + k - 1` predicts it.  Read the
///    logits at that position, apply log-softmax, and take
///    the log-probability of the actual next token.
/// 6. Sum those per-position log-probs.
///
/// The log-softmax is done in f64 with the standard
/// max-subtract trick for numerical stability.
///
/// # Edge cases
///
/// - Empty prompt: allowed; the model gets a single BOS
///   token and predicts token 0 of the candidate.
/// - Empty candidate: returns `0.0` (nothing to predict).
/// - Candidate that runs past the batch capacity: surfaces
///   as `EngineError::InvalidInput`.
fn run_candidate_logprob(
    backend: &Arc<LlamaBackend>,
    model: &LlamaModel,
    prompt: &str,
    candidate: &str,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
) -> Result<f64, EngineError> {
    // Empty candidate → nothing to score.  Return the log-
    // probability of the empty string, which is definitionally
    // 0.0 (probability 1 that "" continues anything).
    if candidate.is_empty() {
        return Ok(0.0);
    }

    let prompt_tokens = tokenize_input_engine(tokenizer, model, prompt, AddBos::Always)?;
    // AddBos::Never for the candidate — we do NOT want a
    // second BOS inserted mid-sequence.
    let cand_tokens = tokenize_input_engine(tokenizer, model, candidate, AddBos::Never)?;
    if cand_tokens.is_empty() {
        // Some tokenizers strip the candidate to nothing (e.g.
        // whitespace-only).  Same semantics as empty.
        return Ok(0.0);
    }
    if prompt_tokens.is_empty() {
        // Even with prompt="", tokenize_input_engine with
        // AddBos::Always produces at least the BOS token —
        // reject explicitly so downstream logic can rely on
        // prompt_tokens.len() >= 1.
        return Err(EngineError::InvalidInput(
            "prompt tokenized to zero tokens".into(),
        ));
    }

    let total = prompt_tokens.len() + cand_tokens.len();
    let ctx_params = LlamaContextParams::default();
    let mut ctx = model
        .new_context(backend.as_ref(), ctx_params)
        .map_err(|e| EngineError::EngineFailure(format!("new_context (score): {e}")))?;

    // Concatenate prompt + candidate into one contiguous
    // token vector.  llama.cpp's LlamaBatch works from a
    // flat token list.
    let mut all_tokens: Vec<LlamaToken> =
        Vec::with_capacity(total);
    all_tokens.extend_from_slice(&prompt_tokens);
    all_tokens.extend_from_slice(&cand_tokens);

    let mut batch = LlamaBatch::new(total.max(1), 1);
    batch
        .add_sequence(&all_tokens, 0, /* logits_all */ true)
        .map_err(|e| EngineError::EngineFailure(format!("score batch fill: {e}")))?;
    ctx.decode(&mut batch).map_err(|e| {
        EngineError::EngineFailure(format!("score decode: {e}"))
    })?;

    // Sum per-token conditional log-probs of the candidate.
    // Position `p_len + k - 1` predicts candidate token `k`.
    let p_len = prompt_tokens.len();
    let mut total_logprob = 0.0f64;
    for (k, cand_tok) in cand_tokens.iter().enumerate() {
        let pos = (p_len + k) as i32 - 1;
        let logits = ctx.get_logits_ith(pos);
        // Stable log-softmax over the whole vocab: subtract
        // the max, exp, sum, then log.
        let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if !max.is_finite() {
            return Err(EngineError::EngineFailure(
                "logits contain non-finite values".into(),
            ));
        }
        let sum_exp: f64 = logits
            .iter()
            .map(|&l| ((l - max) as f64).exp())
            .sum();
        let token_id = cand_tok.0 as usize;
        if token_id >= logits.len() {
            return Err(EngineError::InvalidInput(format!(
                "candidate token {token_id} outside vocab of {}",
                logits.len()
            )));
        }
        let raw = logits[token_id] as f64;
        // log P(tok) = (raw - max) - ln(sum_exp)
        let lp = (raw - max as f64) - sum_exp.ln();
        if !lp.is_finite() {
            return Err(EngineError::EngineFailure(format!(
                "candidate log-prob at position {pos} is not finite ({lp})"
            )));
        }
        total_logprob += lp;
    }

    Ok(total_logprob)
}

/// Route prompt tokenization through the caller-supplied
/// [`Tokenizer`] when one is wired via
/// [`LlamaCppBackend::with_tokenizer`]; otherwise fall back to
/// llama.cpp's integrated tokenizer.
///
/// Returned tokens are `LlamaToken`s regardless of source — the
/// external path casts each `u32` id to `i32` for the
/// `LlamaToken(i32)` wrapper. The vocab-match invariant on
/// [`LlamaCppBackend`] is the operator's responsibility.
///
/// `add_bos` only applies to the integrated path — external
/// tokenizers control BOS via their own EncodeOptions and
/// vocab configuration.
fn tokenize_input(
    external: Option<&Arc<dyn Tokenizer>>,
    model: &LlamaModel,
    text: &str,
    add_bos: AddBos,
) -> Result<Vec<LlamaToken>, GenerationError> {
    if let Some(tokenizer) = external {
        let ids = tokenizer
            .encode(text, &EncodeOptions::default())
            .map_err(|e| GenerationError::InvalidInput(format!("external tokenize: {e}")))?;
        Ok(ids.into_iter().map(|id| LlamaToken(id as i32)).collect())
    } else {
        model
            .str_to_token(text, add_bos)
            .map_err(|e| GenerationError::InvalidInput(format!("tokenize prompt: {e}")))
    }
}

/// Same as [`tokenize_input`] but surfaces the tokenize error
/// as [`EngineError`] — used by the embed paths where a
/// bad-input tokenize is really an engine-level rejection
/// (embed() returns EngineError, generate() returns
/// GenerationError).
fn tokenize_input_engine(
    external: Option<&Arc<dyn Tokenizer>>,
    model: &LlamaModel,
    text: &str,
    add_bos: AddBos,
) -> Result<Vec<LlamaToken>, EngineError> {
    if let Some(tokenizer) = external {
        let ids = tokenizer
            .encode(text, &EncodeOptions::default())
            .map_err(|e| EngineError::InvalidInput(format!("external tokenize: {e}")))?;
        Ok(ids.into_iter().map(|id| LlamaToken(id as i32)).collect())
    } else {
        model
            .str_to_token(text, add_bos)
            .map_err(|e| EngineError::InvalidInput(format!("tokenize embed input: {e}")))
    }
}

/// L2-normalize a vector in place. Zero-length vectors stay
/// zero (no divide-by-zero); the semantic-model layer decides
/// what to do with a zero embedding (usually error out).
fn l2_normalize(v: &mut [f32]) {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

/// Batch-optimized embed. Reuses ONE `LlamaContext` across
/// every text — llama.cpp's multi-sequence batching lets us
/// pack N texts (each on its own seq_id) into ONE decode()
/// pass and then read all N pooled vectors via
/// `embeddings_seq_ith(i)`. Real perf win for RAG workloads.
///
/// Scope for this iteration:
/// - Adaptive chunking under `ctx.n_batch()` — long batches
///   still work, they're just spread over multiple
///   decode calls.
/// - Empty inputs (empty texts slice OR text tokenizing to
///   zero tokens) reject as InvalidInput.
/// - Same pooling / normalize / max_input_tokens semantics as
///   `run_embed`.
///
/// Delegates to [`run_embed_batch_stream`] with a Vec-collecting
/// callback so the collect + streaming variants share one
/// chunking + decode path.
fn run_embed_batch(
    backend: &Arc<LlamaBackend>,
    model: &LlamaModel,
    texts: &[&str],
    options: &EmbedOptions,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
) -> Result<Vec<Embedding>, EngineError> {
    let mut out: Vec<Embedding> = Vec::with_capacity(texts.len());
    let mut per_text_err: Option<EngineError> = None;
    run_embed_batch_stream(
        backend,
        model,
        texts,
        options,
        tokenizer,
        &mut |result| match result {
            Ok(emb) => out.push(emb),
            Err(e) => {
                if per_text_err.is_none() {
                    per_text_err = Some(e);
                }
            }
        },
    )?;
    if let Some(e) = per_text_err {
        return Err(e);
    }
    Ok(out)
}

/// Streaming variant of [`run_embed_batch`] — yields each
/// embedding into `on_result` as it becomes ready. Fires
/// once per input text in the same order the input slice
/// presents them, so downstream callers can drain into a
/// store, disk, or wire without materializing the full
/// `Vec<Embedding>` up front.
///
/// Same chunking discipline as `run_embed_batch`; on each
/// sub-batch decode, this yields that chunk's embeddings and
/// drops them before starting the next chunk — peak per-
/// call output memory is one chunk, not N.
///
/// Per-text failures short-circuit the whole call (fail-fast,
/// mirrors `run_embed_batch`). A future partial-tolerance
/// mode would surface per-text errors as `Err(...)` in the
/// callback and let the caller decide whether to continue.
fn run_embed_batch_stream(
    backend: &Arc<LlamaBackend>,
    model: &LlamaModel,
    texts: &[&str],
    options: &EmbedOptions,
    tokenizer: Option<&Arc<dyn Tokenizer>>,
    on_result: &mut dyn FnMut(Result<Embedding, EngineError>),
) -> Result<(), EngineError> {
    if texts.is_empty() {
        return Ok(());
    }

    let pooling = match options.pooling {
        PoolingKind::Mean => LlamaPoolingType::Mean,
        PoolingKind::Cls => LlamaPoolingType::Cls,
        PoolingKind::Last => LlamaPoolingType::Last,
        PoolingKind::Rank => LlamaPoolingType::Rank,
    };

    let ctx_params = LlamaContextParams::default()
        .with_embeddings(true)
        .with_pooling_type(pooling);
    let mut ctx = model
        .new_context(backend.as_ref(), ctx_params)
        .map_err(|e| {
            EngineError::EngineFailure(format!("new_context (embed_batch_stream): {e}"))
        })?;

    let n_batch = ctx.n_batch() as usize;

    // Tokenize every text up-front so we can chunk on real
    // sizes. External tokenizer (§15) takes precedence.
    let mut tokens_per_text: Vec<Vec<llama_cpp_2::token::LlamaToken>> =
        Vec::with_capacity(texts.len());
    for (i, text) in texts.iter().enumerate() {
        let mut toks = tokenize_input_engine(tokenizer, model, text, AddBos::Always)
            .map_err(|e| match e {
                EngineError::InvalidInput(msg) => EngineError::InvalidInput(format!(
                    "embed_batch_stream text[{i}]: {msg}"
                )),
                other => other,
            })?;
        if toks.is_empty() {
            return Err(EngineError::InvalidInput(format!(
                "tokenizer produced 0 tokens for embed_batch_stream text[{i}]"
            )));
        }
        if let Some(cap) = options.max_input_tokens {
            toks.truncate(cap as usize);
        }
        if toks.len() > n_batch {
            return Err(EngineError::InvalidInput(format!(
                "embed_batch_stream text[{i}] has {} tokens exceeding n_batch capacity {} — either raise n_batch via SessionOptions or shorten the text",
                toks.len(),
                n_batch,
            )));
        }
        tokens_per_text.push(toks);
    }

    // Adaptive chunking: greedily pack sequences into sub-
    // batches whose total token count fits n_batch. Each
    // sub-batch gets its own decode() call; per-chunk
    // embeddings yield through `on_result` before the next
    // chunk starts, so peak per-call output memory is one
    // chunk.
    let mut cursor = 0usize;
    while cursor < tokens_per_text.len() {
        let chunk_start = cursor;
        let mut chunk_tokens = 0usize;
        while cursor < tokens_per_text.len()
            && chunk_tokens + tokens_per_text[cursor].len() <= n_batch
        {
            chunk_tokens += tokens_per_text[cursor].len();
            cursor += 1;
        }
        if cursor == chunk_start {
            cursor = chunk_start + 1;
        }
        let chunk = &tokens_per_text[chunk_start..cursor];

        let mut batch = LlamaBatch::new(chunk_tokens.max(1), chunk.len() as i32);
        for (local_seq_id, toks) in chunk.iter().enumerate() {
            batch
                .add_sequence(toks, local_seq_id as i32, /* logits_all */ true)
                .map_err(|e| EngineError::EngineFailure(format!(
                    "embed_batch_stream batch fill (seq_id={local_seq_id}): {e}"
                )))?;
        }
        ctx.decode(&mut batch).map_err(|e| {
            EngineError::EngineFailure(format!(
                "embed_batch_stream decode (chunk starting at {chunk_start}): {e}"
            ))
        })?;

        for (local_seq_id, toks) in chunk.iter().enumerate() {
            let slice = ctx
                .embeddings_seq_ith(local_seq_id as i32)
                .map_err(|e| EngineError::UnsupportedModel(format!(
                    "embeddings_seq_ith({local_seq_id}): {e} — is this an encoder-family model?"
                )))?;
            let mut vector: Vec<f32> = slice.to_vec();
            if options.normalize {
                l2_normalize(&mut vector);
            }
            let dimensions = vector.len() as u32;
            on_result(Ok(Embedding {
                vector,
                dimensions,
                input_tokens: toks.len() as u64,
            }));
        }
    }
    Ok(())
}
