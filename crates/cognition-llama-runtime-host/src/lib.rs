//! Native `host:llama-runtime/runtime@0.1.0` satisfier — slice
//! 5d of the semantic-model framework's text-generation lane
//! (see `docs/spec/cognition-semantic-model-framework.md` queue
//! #5 + `wit/deps/host-llama-runtime/llama-runtime.wit`).
//!
//! Mirrors `cognition-openvino-adapter-host`'s shape exactly:
//!
//! - `wasmtime::component::bindgen!()` generates the Rust surface
//!   from `wit/deps/host-llama-runtime/llama-runtime.wit`.
//! - [`LlamaRuntimeSession`] is the resource carrier — owns one
//!   `LlamaCppBackend` + one `LlamaCppModelHandle` + one
//!   `LlamaCppSessionHandle` triple (a session, its weights, and
//!   the sampling context).
//! - `runtime::Host` + `runtime::HostSession` impls sit on
//!   [`wasmtime::component::ResourceTable`] so any consumer that
//!   owns a `ResourceTable` can satisfy the primitive via a
//!   `fn(&mut HostState) -> &mut ResourceTable` getter.
//! - [`add_llama_runtime_to_linker`] is the public helper.
//!
//! # Concurrency
//!
//! `LlamaCppBackend::new()` is idempotent and process-wide — a
//! second `load()` call across sessions reuses the same shared
//! backend Arc. Each `LlamaRuntimeSession` holds its own model
//! handle + its own session handle; concurrent guests calling
//! `generate` against distinct sessions each get their own KV
//! + sampler.

use std::sync::Arc;

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

use cognition_ggml_adapter::{
    Backend, GgufHeader, LlamaCppBackend, LlamaCppModelHandle, LlamaCppSessionHandle,
    SessionOpenOptions,
};
use cognition_llm::{
    EmbedOptions, EngineError, FinishReason, GenerationError, GenerationEvent,
    GenerationOptions, LoadOptions,
};

// `interfaces:` mode generates just the interface's Rust surface
// (types, `Host` + `HostSession` traits, per-interface
// `add_to_linker` fn) — no world type is emitted; consumers keep
// their own world bindgen and use `with:` to substitute this
// crate's `runtime` module for a re-generated copy.
//
// `imports: { default: trappable }` matches wasmtime 48's
// replacement for the older `trappable_imports: true` short-hand;
// interface functions return `wasmtime::Result<_>` so a host impl
// can trap.
//
// The `with:` clause substitutes the imported `session` resource
// with our own [`LlamaRuntimeSession`] carrier so the generated
// trait methods take / return `Resource<LlamaRuntimeSession>`
// directly.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import host:llama-runtime/runtime@0.1.0;",
    with: {
        "host:llama-runtime/runtime.session": crate::LlamaRuntimeSession,
    },
    imports: { default: trappable },
});

pub use host::llama_runtime::runtime;

/// Backing store for one imported
/// `host:llama-runtime/runtime.session` resource. Owns the full
/// llama.cpp triple: shared backend Arc, loaded model, live
/// session.
///
/// The three fields track the cognition-ggml-adapter's three
/// resources verbatim (§10-§11 of the LLM-runtime spec):
///
///   * `backend` — the shared `LlamaBackend` init (idempotent
///     process-wide).
///   * `model` — one GGUF loaded into memory.
///   * `session` — one KV cache + sampler pair against those
///     weights.
///
/// Dropping the resource drops the session first (releasing KV
/// + sampler), then the model (releasing weights + the spooled
/// tempfile), leaving the shared backend Arc alive for
/// subsequent loads.
pub struct LlamaRuntimeSession {
    backend: Arc<LlamaCppBackend>,
    model: LlamaCppModelHandle,
    session: LlamaCppSessionHandle,
}

impl LlamaRuntimeSession {
    /// Load a GGUF model from raw bytes + open a fresh session.
    /// The full v0.1.0 wire flow: backend init → header parse →
    /// model load → session open.
    fn build(model_bytes: Vec<u8>) -> Result<Self, runtime::RuntimeError> {
        let backend = LlamaCppBackend::new()
            .map_err(|e| map_engine_error_load(&e))?;

        // Validate the GGUF magic + version before handing bytes
        // to llama.cpp — surfaces a clearer error than
        // llama.cpp's own generic "model load failed".
        let header = GgufHeader::parse(&model_bytes).map_err(|e| {
            runtime::RuntimeError::InvalidModel(format!("GGUF header: {e}"))
        })?;

        let model = backend
            .load(&header, &model_bytes, &LoadOptions::default())
            .map_err(|e| map_engine_error_load(&e))?;

        let session = backend
            .open_session(&model, &SessionOpenOptions::default())
            .map_err(|e| map_engine_error_load(&e))?;

        Ok(Self {
            backend: Arc::new(backend),
            model,
            session,
        })
    }
}

// ── Options mapping (WIT → cognition-llm) ────────────────────

fn map_sampling_options(opts: &runtime::SamplingOptions) -> GenerationOptions {
    GenerationOptions {
        max_output_tokens: opts.max_tokens,
        temperature: opts.temperature,
        top_p: opts.top_p,
        top_k: opts.top_k,
        seed: opts.seed,
        stop: opts.stop_sequences.clone(),
        ..GenerationOptions::default()
    }
}

// ── Event mapping (cognition-llm → WIT) ──────────────────────

/// Flatten one [`GeneratedBatch`] into the WIT event stream the
/// text-generation surface consumes. The mapping:
///
///   * `Token(t)` → `event::token(t.text)` (uses text field —
///     the runtime maps decoded token bytes to a UTF-8 string
///     at emit time)
///   * `Text(t)` → `event::token(t.text)` (Text and Token are
///     both surface pieces; the WIT interface only distinguishes
///     terminal events)
///   * `Finish(reason)` → terminal `event::done(stop-reason)`
///     mapped per the [`stop_reason_to_wit`] table
///   * `Usage`, `ToolCall`, `ToolCallDelta` — dropped (not
///     surfaced on the text-generation Layer-1 primitive; a
///     future v0.2 can add them as additional event arms if a
///     caller needs them)
///
/// Guarantees exactly one terminal event: if the batch has no
/// `Finish`, a synthesized `done(stop-token)` is appended so
/// consumers can safely rely on the terminator.
fn map_events(batch: cognition_ggml_adapter::GeneratedBatch) -> Vec<runtime::Event> {
    let mut out = Vec::with_capacity(batch.events.len());
    let mut seen_terminal = false;
    for ev in batch.events {
        match ev {
            GenerationEvent::Token(t) => {
                // TokenEvent carries the token id in `token` +
                // rendered bytes in `piece`. The Layer-1
                // primitive only surfaces the decoded string;
                // `from_utf8_lossy` handles the mid-UTF-8 token
                // case (byte-pair encodings can split a
                // codepoint) — a caller doing per-token rendering
                // buffers + joins before decoding, but for the
                // WIT boundary a lossy per-token decode gives a
                // reasonable stream when interior bytes are
                // whole codepoints.
                out.push(runtime::Event::Token(
                    String::from_utf8_lossy(&t.piece).into_owned(),
                ));
            }
            GenerationEvent::Text(t) => {
                out.push(runtime::Event::Token(t.text));
            }
            GenerationEvent::Finish(reason) => {
                out.push(runtime::Event::Done(stop_reason_to_wit(reason)));
                seen_terminal = true;
            }
            // Non-terminal, non-surface events are dropped at
            // this Layer-1 primitive — see docstring.
            _ => {}
        }
    }
    if !seen_terminal {
        out.push(runtime::Event::Done(runtime::StopReason::StopToken));
    }
    out
}

fn stop_reason_to_wit(reason: FinishReason) -> runtime::StopReason {
    match reason {
        FinishReason::Stop => runtime::StopReason::StopToken,
        FinishReason::Length => runtime::StopReason::MaxTokens,
        FinishReason::Cancelled => runtime::StopReason::Cancelled,
        FinishReason::Error => runtime::StopReason::OutOfCache,
        // ToolCall + ContentFilter don't have direct v0.1.0
        // arms — surface as MaxTokens (soft-stop that isn't a
        // caller-facing bug). Refinement lives with the future
        // v0.2 event surface that mirrors the full FinishReason.
        FinishReason::ToolCall | FinishReason::ContentFilter => runtime::StopReason::MaxTokens,
    }
}

// ── EngineError / GenerationError mapping ─────────────────────

fn map_engine_error_load(e: &EngineError) -> runtime::RuntimeError {
    match e {
        EngineError::UnsupportedModel(m) => {
            runtime::RuntimeError::InvalidModel(m.clone())
        }
        EngineError::UnsupportedTask(m) => {
            runtime::RuntimeError::Unsupported(m.clone())
        }
        EngineError::InvalidInput(m) => runtime::RuntimeError::InvalidInput(m.clone()),
        EngineError::EngineFailure(m) => runtime::RuntimeError::InternalError(m.clone()),
        _ => runtime::RuntimeError::InternalError(format!("{e}")),
    }
}

fn map_engine_error_embed(e: &EngineError) -> runtime::RuntimeError {
    // Embedding-time errors follow the same coarse mapping as
    // load-time — same variant space, same conservative fallback.
    map_engine_error_load(e)
}

fn map_generation_error(e: &GenerationError) -> runtime::RuntimeError {
    match e {
        GenerationError::EngineFailure(m) => {
            runtime::RuntimeError::ExecutionFailed(m.clone())
        }
        GenerationError::Cancelled => runtime::RuntimeError::ExecutionFailed(
            "generation cancelled".to_string(),
        ),
        _ => runtime::RuntimeError::ExecutionFailed(format!("{e}")),
    }
}

// ── Host trait impls ─────────────────────────────────────────

impl runtime::Host for ResourceTable {}

impl runtime::HostSession for ResourceTable {
    fn load(
        &mut self,
        model_bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<Resource<LlamaRuntimeSession>, runtime::RuntimeError>>
    {
        let session = match LlamaRuntimeSession::build(model_bytes) {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let res = self.push(session)?;
        Ok(Ok(res))
    }

    fn generate(
        &mut self,
        self_: Resource<LlamaRuntimeSession>,
        prompt: String,
        options: runtime::SamplingOptions,
    ) -> wasmtime::Result<Result<Vec<runtime::Event>, runtime::RuntimeError>> {
        let gen_opts = map_sampling_options(&options);
        let session = self.get_mut(&self_)?;

        // Snapshot the backend Arc so we can hand a &backend +
        // &mut session to generate — the two borrows against the
        // same struct field would clash otherwise.
        let backend_arc = Arc::clone(&session.backend);
        let batch = match backend_arc.generate(&mut session.session, &prompt, &gen_opts) {
            Ok(b) => b,
            Err(e) => return Ok(Err(map_generation_error(&e))),
        };
        Ok(Ok(map_events(batch)))
    }

    fn embed(
        &mut self,
        self_: Resource<LlamaRuntimeSession>,
        text: String,
    ) -> wasmtime::Result<Result<Vec<f32>, runtime::RuntimeError>> {
        let session = self.get(&self_)?;
        let backend_arc = Arc::clone(&session.backend);
        let embed = match backend_arc.embed(&session.model, &text, &EmbedOptions::default()) {
            Ok(e) => e,
            Err(e) => return Ok(Err(map_engine_error_embed(&e))),
        };
        Ok(Ok(embed.vector))
    }

    fn candidate_logprob(
        &mut self,
        self_: Resource<LlamaRuntimeSession>,
        prompt: String,
        candidate: String,
    ) -> wasmtime::Result<Result<f64, runtime::RuntimeError>> {
        // `candidate_logprob` is stateless w.r.t. the
        // session — it creates a fresh LlamaContext internally,
        // so the caller's session KV cache is untouched.  See
        // cognition_ggml_adapter::llama_cpp::run_candidate_logprob.
        let session = self.get(&self_)?;
        let backend_arc = Arc::clone(&session.backend);
        match backend_arc.candidate_logprob(&session.model, &prompt, &candidate) {
            Ok(lp) => Ok(Ok(lp)),
            Err(e) => Ok(Err(map_engine_error_load(&e))),
        }
    }

    fn drop(&mut self, rep: Resource<LlamaRuntimeSession>) -> wasmtime::Result<()> {
        ResourceTable::delete(self, rep)?;
        Ok(())
    }
}

// ── Public linker helper ─────────────────────────────────────

/// Private marker used to plumb `&mut ResourceTable` through
/// `bindgen!`'s [`HasData`] layer. Not exposed to consumers —
/// they call [`add_llama_runtime_to_linker`] which hides it.
struct LlamaRuntimeData;

impl HasData for LlamaRuntimeData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register `host:llama-runtime/runtime@0.1.0` on `linker`.
/// `getter` returns the [`ResourceTable`] session handles are
/// stored in; consumers usually hand back a
/// `&mut s.llama_table` field. Any wasmtime resource type
/// coexists with [`LlamaRuntimeSession`] in the same table, so a
/// consumer that also owns other resource types (e.g. an
/// OpenVinoSession or an OrtSession) can share one table.
pub fn add_llama_runtime_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    runtime::add_to_linker::<T, LlamaRuntimeData>(linker, getter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sanity: `LlamaRuntimeSession::build` rejects clearly-invalid
    /// bytes with an `invalid-model` error before touching the
    /// llama.cpp backend.
    #[test]
    fn rejects_non_gguf_bytes() {
        let bytes = b"not a gguf file at all".to_vec();
        // Custom match rather than `.unwrap_err()` — LlamaRuntimeSession
        // holds the shared LlamaBackend Arc which isn't Debug (its
        // inner llama.cpp handle isn't printable).
        match LlamaRuntimeSession::build(bytes) {
            Err(runtime::RuntimeError::InvalidModel(msg)) => {
                assert!(
                    msg.to_ascii_lowercase().contains("gguf") || msg.contains("magic"),
                    "expected GGUF-magic complaint, got {msg}"
                );
            }
            Err(other) => panic!("expected InvalidModel, got {other:?}"),
            Ok(_) => panic!("expected Err on non-GGUF bytes, got Ok"),
        }
    }

    /// Sanity: options mapping preserves the fields the WIT
    /// interface carries.
    #[test]
    fn sampling_options_map_preserves_fields() {
        let wit = runtime::SamplingOptions {
            max_tokens: Some(64),
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(50),
            seed: Some(1234),
            stop_sequences: vec!["</s>".to_string()],
        };
        let opts = map_sampling_options(&wit);
        assert_eq!(opts.max_output_tokens, Some(64));
        assert_eq!(opts.temperature, Some(0.7));
        assert_eq!(opts.top_p, Some(0.9));
        assert_eq!(opts.top_k, Some(50));
        assert_eq!(opts.seed, Some(1234));
        assert_eq!(opts.stop, vec!["</s>".to_string()]);
    }

    /// Event mapping: a Finish(Stop) flows through as
    /// `event::done(stop-token)`.
    #[test]
    fn map_events_finish_stop_becomes_done_stop_token() {
        let batch = cognition_ggml_adapter::GeneratedBatch {
            input_tokens: 0,
            output_tokens: 0,
            events: vec![GenerationEvent::Finish(FinishReason::Stop)],
            draft_proposed: 0,
            draft_accepted: 0,
        };
        let out = map_events(batch);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0],
            runtime::Event::Done(runtime::StopReason::StopToken)
        ));
    }

    /// Event mapping: text events flatten into token events on
    /// the WIT surface (the WIT primitive doesn't distinguish
    /// token vs. text pieces — text-generation.wit does that
    /// higher up).
    #[test]
    fn map_events_text_becomes_token() {
        use cognition_llm::TextEvent;
        let batch = cognition_ggml_adapter::GeneratedBatch {
            input_tokens: 0,
            output_tokens: 0,
            events: vec![
                GenerationEvent::Text(TextEvent { text: "hi ".into() }),
                GenerationEvent::Text(TextEvent { text: "there".into() }),
                GenerationEvent::Finish(FinishReason::Length),
            ],
            draft_proposed: 0,
            draft_accepted: 0,
        };
        let out = map_events(batch);
        assert_eq!(out.len(), 3);
        assert!(matches!(&out[0], runtime::Event::Token(t) if t == "hi "));
        assert!(matches!(&out[1], runtime::Event::Token(t) if t == "there"));
        assert!(matches!(
            &out[2],
            runtime::Event::Done(runtime::StopReason::MaxTokens)
        ));
    }

    /// Event mapping: a batch with no Finish gains a synthesized
    /// terminator so consumers can rely on the invariant.
    #[test]
    fn map_events_synthesizes_terminal_when_absent() {
        use cognition_llm::TextEvent;
        let batch = cognition_ggml_adapter::GeneratedBatch {
            input_tokens: 0,
            output_tokens: 0,
            events: vec![GenerationEvent::Text(TextEvent { text: "x".into() })],
            draft_proposed: 0,
            draft_accepted: 0,
        };
        let out = map_events(batch);
        assert_eq!(out.len(), 2);
        assert!(matches!(
            &out[1],
            runtime::Event::Done(runtime::StopReason::StopToken)
        ));
    }
}
