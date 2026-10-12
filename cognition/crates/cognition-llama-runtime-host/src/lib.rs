//! ADR-0029 abstraction-side satisfier for
//! `host:llama-runtime/runtime@0.1.0` — slice 5d of the semantic-
//! model framework's text-generation lane (see
//! `docs/spec/cognition-semantic-model-framework.md` queue #5 +
//! `wit/deps/host-llama-runtime/llama-runtime.wit`).
//!
//! Migrated from `wasmtime::component::bindgen!` to
//! `wasmos-runtime-api`'s `#[host_iface]` seam on 2026-10-11 as
//! Slice 2A of the cognition ADR-0029 migration arc. No wasmtime
//! dep on this crate; consumers that still run on raw wasmtime
//! linkers bridge the handler onto their linker via
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`
//! (see `cognition-text-generation-runner` and `decision-composed-
//! host` for live call-sites).
//!
//! # Wiring (ADR-0029 consumers)
//!
//! ```ignore
//! use cognition_llama_runtime_host::LlamaRuntimeHost;
//! use wasmos_runtime_api::HostImports;
//!
//! let imports = LlamaRuntimeHost::new().install_on(HostImports::new());
//! // attach `imports` to the ExecutionContext at instantiate time
//! ```
//!
//! # Wiring (raw-wasmtime consumers via the bridge)
//!
//! ```ignore
//! use std::sync::Arc;
//! use cognition_llama_runtime_host::{LlamaRuntimeHost, INTERFACE_NAME};
//! use wasmos_runtime_select::sync_bridge_resource;
//!
//! let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
//!     Arc::new(LlamaRuntimeHost::new());
//! sync_bridge_resource::install_host_call::<HostState>(
//!     &engine, &mut linker, &component, INTERFACE_NAME, handler,
//! )?;
//! ```
//!
//! # Concurrency
//!
//! `LlamaCppBackend::new()` is idempotent and process-wide — a
//! second `load()` call across sessions reuses the same shared
//! backend. Each session carries its own model handle + its own
//! session handle; concurrent guests calling `generate` against
//! distinct sessions each get their own KV cache + sampler.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitEnum, WitRecord, WitVariant,
};

use cognition_ggml_adapter::{
    Backend, GgufHeader, LlamaCppBackend, LlamaCppModelHandle, LlamaCppSessionHandle,
    SessionOpenOptions,
};
use cognition_llm::{
    EmbedOptions, EngineError, FinishReason, GenerationError, GenerationEvent,
    GenerationOptions, LoadOptions,
};

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "host:llama-runtime/runtime@0.1.0";

// ── WIT mirror types ───────────────────────────────────────────

/// Mirror of `host:llama-runtime/runtime.sampling-options`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SamplingOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub seed: Option<u64>,
    pub stop_sequences: Vec<String>,
}

/// Mirror of `host:llama-runtime/runtime.stop-reason` (an enum —
/// no payloads on any arm). Must use `WitEnum`, not `WitVariant`:
/// WIT `enum` lowers to `Val::Enum(String)` on the wire, while
/// `WitVariant` lowers to `Val::Variant(String, Option<Box<Val>>)`.
/// Pre-close drift (2026-10-12): the pre-arc code had `WitVariant`
/// here which caused wasmtime's component-model type-check to fire
/// "type mismatch: expected enum, found variant" at
/// `event::done(stop-reason)` lowering time. Changing the derive
/// fixes the Val encoding; no WIT change needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum StopReason {
    StopToken,
    MaxTokens,
    Cancelled,
    OutOfCache,
}

/// Mirror of `host:llama-runtime/runtime.event`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Event {
    Token(String),
    Done(StopReason),
    Error(String),
}

/// Mirror of `host:llama-runtime/runtime.runtime-error`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum LlamaRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

// ── Resource marker ────────────────────────────────────────────

/// `HostResourceType` marker for the WIT `session` resource.
/// Consumers accept `Resource<LlamaRuntimeSession>` through the
/// `#[host_iface]` classifier; the real session triple
/// (`backend` + `model` + `session`) lives in the handler's
/// side-table keyed by `rep`.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:llama-runtime/runtime", name = "session")]
pub struct LlamaRuntimeSession;

// ── Handler ────────────────────────────────────────────────────

/// Per-rep side-table entry — the actual llama.cpp triple that
/// used to live inline on the resource carrier under the pre-
/// ADR-0029 `wasmtime::component::ResourceTable` pattern.
struct SessionData {
    backend: Arc<LlamaCppBackend>,
    model: LlamaCppModelHandle,
    session: LlamaCppSessionHandle,
}

struct Inner {
    /// Monotonic rep allocator. Starts at 1 so rep 0 stays
    /// available as a sentinel.
    next_rep: u32,
    sessions: HashMap<u32, SessionData>,
}

/// Abstraction-side satisfier for
/// [`INTERFACE_NAME`]. Owns the per-instance side table of
/// loaded llama.cpp sessions.
///
/// Construct via [`Self::new`], then wire onto a
/// [`HostImports`](wasmos_runtime_api::HostImports) via
/// [`Self::install_on`] (ADR-0029 consumers) or hand the
/// `Arc<Self>` to
/// `wasmos_runtime_select::sync_bridge_resource::install_host_call`
/// (raw-wasmtime consumers).
pub struct LlamaRuntimeHost {
    inner: Mutex<Inner>,
}

impl Default for LlamaRuntimeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LlamaRuntimeHost {
    /// Fresh handler with an empty session table.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// `#[host_iface(sync)]` classifies each fn into a
/// `SyncMethodHandler`, generates `SyncHostCall::call` dispatch
/// keyed on the WIT method name, and routes
/// `[resource-drop]session` to the drop handler.
#[host_iface(sync)]
impl LlamaRuntimeHost {
    /// `[static]session.load(model-bytes) -> result<session,
    /// runtime-error>` — load a GGUF model from raw bytes +
    /// open a fresh session. Allocates a rep in the side-table.
    #[method("[static]session.load")]
    fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<LlamaRuntimeSession>, LlamaRuntimeError>> {
        match try_build_session(model_bytes) {
            Ok(data) => {
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.sessions.insert(rep, data);
                Ok(Ok(Resource::<LlamaRuntimeSession>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]session.generate(prompt, options)
    ///   -> result<list<event>, runtime-error>`.
    ///
    /// Holds the handler's mutex across the generate() call — the
    /// handler is per-instance (not a shared global), so concurrent
    /// generate calls on distinct sessions each live in distinct
    /// handler instances. Within one handler the lock serialises
    /// generate calls across its own sessions; the forward passes
    /// are already serialised by llama.cpp's internal state anyway.
    #[method("[method]session.generate")]
    fn session_generate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<LlamaRuntimeSession>,
        prompt: String,
        options: SamplingOptions,
    ) -> RuntimeResult<Result<Vec<Event>, LlamaRuntimeError>> {
        let rep = self_.handle();
        let gen_opts = map_sampling_options(&options);
        let mut g = self.inner.lock().unwrap();
        let data = g.sessions.get_mut(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "llama-runtime: generate() on unknown session rep {rep}"
            ))
        })?;
        // Snapshot the backend Arc so the &backend + &mut
        // session_handle borrows don't collide against `data`.
        let backend_arc = Arc::clone(&data.backend);
        let batch = match backend_arc.generate(&mut data.session, &prompt, &gen_opts) {
            Ok(b) => b,
            Err(e) => return Ok(Err(map_generation_error(&e))),
        };
        Ok(Ok(map_events(batch)))
    }

    /// `[method]session.embed(text) -> result<list<f32>,
    /// runtime-error>`.
    #[method("[method]session.embed")]
    fn session_embed(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<LlamaRuntimeSession>,
        text: String,
    ) -> RuntimeResult<Result<Vec<f32>, LlamaRuntimeError>> {
        let rep = self_.handle();
        let g = self.inner.lock().unwrap();
        let data = g.sessions.get(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "llama-runtime: embed() on unknown session rep {rep}"
            ))
        })?;
        let backend_arc = Arc::clone(&data.backend);
        let model = &data.model;
        match backend_arc.embed(model, &text, &EmbedOptions::default()) {
            Ok(embed) => Ok(Ok(embed.vector)),
            Err(e) => Ok(Err(map_engine_error_embed(&e))),
        }
    }

    /// `[method]session.candidate-logprob(prompt, candidate)
    ///   -> result<f64, runtime-error>`. Stateless w.r.t. the
    /// session KV — see WIT for the semantics.
    #[method("[method]session.candidate-logprob")]
    fn session_candidate_logprob(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<LlamaRuntimeSession>,
        prompt: String,
        candidate: String,
    ) -> RuntimeResult<Result<f64, LlamaRuntimeError>> {
        let rep = self_.handle();
        let g = self.inner.lock().unwrap();
        let data = g.sessions.get(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "llama-runtime: candidate-logprob() on unknown session rep {rep}"
            ))
        })?;
        let backend_arc = Arc::clone(&data.backend);
        match backend_arc.candidate_logprob(&data.model, &prompt, &candidate) {
            Ok(lp) => Ok(Ok(lp)),
            Err(e) => Ok(Err(map_engine_error_load(&e))),
        }
    }

    /// `[resource-drop]session(rep)` — release the side-table
    /// entry when the guest gives up the handle. Dropping the
    /// entry drops the session first (releasing KV + sampler),
    /// then the model (releasing weights), leaving the shared
    /// backend Arc alive for subsequent loads elsewhere.
    #[method("[resource-drop]session")]
    fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<LlamaRuntimeSession>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.sessions.remove(&rep.handle());
        Ok(())
    }
}

// ── Session construction ───────────────────────────────────────

/// Internal session-build helper. Separated so unit tests can
/// exercise the GGUF-rejection path without going through the
/// `#[host_iface]` dispatcher.
fn try_build_session(model_bytes: Vec<u8>) -> Result<SessionData, LlamaRuntimeError> {
    let backend = LlamaCppBackend::new().map_err(|e| map_engine_error_load(&e))?;

    // Validate the GGUF magic + version before handing bytes to
    // llama.cpp — surfaces a clearer error than llama.cpp's own
    // generic "model load failed".
    let header = GgufHeader::parse(&model_bytes)
        .map_err(|e| LlamaRuntimeError::InvalidModel(format!("GGUF header: {e}")))?;

    let model = backend
        .load(&header, &model_bytes, &LoadOptions::default())
        .map_err(|e| map_engine_error_load(&e))?;

    let session = backend
        .open_session(&model, &SessionOpenOptions::default())
        .map_err(|e| map_engine_error_load(&e))?;

    Ok(SessionData {
        backend: Arc::new(backend),
        model,
        session,
    })
}

// ── Options mapping (WIT → cognition-llm) ──────────────────────

fn map_sampling_options(opts: &SamplingOptions) -> GenerationOptions {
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

// ── Event mapping (cognition-llm → WIT) ────────────────────────

fn map_events(batch: cognition_ggml_adapter::GeneratedBatch) -> Vec<Event> {
    let mut out = Vec::with_capacity(batch.events.len());
    let mut seen_terminal = false;
    for ev in batch.events {
        match ev {
            GenerationEvent::Token(t) => {
                out.push(Event::Token(
                    String::from_utf8_lossy(&t.piece).into_owned(),
                ));
            }
            GenerationEvent::Text(t) => {
                out.push(Event::Token(t.text));
            }
            GenerationEvent::Finish(reason) => {
                out.push(Event::Done(stop_reason_to_wit(reason)));
                seen_terminal = true;
            }
            // Non-terminal, non-surface events (Usage, ToolCall,
            // ToolCallDelta) are dropped at this Layer-1 primitive.
            _ => {}
        }
    }
    if !seen_terminal {
        out.push(Event::Done(StopReason::StopToken));
    }
    out
}

fn stop_reason_to_wit(reason: FinishReason) -> StopReason {
    match reason {
        FinishReason::Stop => StopReason::StopToken,
        FinishReason::Length => StopReason::MaxTokens,
        FinishReason::Cancelled => StopReason::Cancelled,
        FinishReason::Error => StopReason::OutOfCache,
        // ToolCall + ContentFilter don't have direct v0.1.0 arms
        // — surface as MaxTokens (soft-stop that isn't a caller-
        // facing bug).
        FinishReason::ToolCall | FinishReason::ContentFilter => StopReason::MaxTokens,
    }
}

// ── EngineError / GenerationError mapping ──────────────────────

fn map_engine_error_load(e: &EngineError) -> LlamaRuntimeError {
    match e {
        EngineError::UnsupportedModel(m) => LlamaRuntimeError::InvalidModel(m.clone()),
        EngineError::UnsupportedTask(m) => LlamaRuntimeError::Unsupported(m.clone()),
        EngineError::InvalidInput(m) => LlamaRuntimeError::InvalidInput(m.clone()),
        EngineError::EngineFailure(m) => LlamaRuntimeError::InternalError(m.clone()),
        _ => LlamaRuntimeError::InternalError(format!("{e}")),
    }
}

fn map_engine_error_embed(e: &EngineError) -> LlamaRuntimeError {
    map_engine_error_load(e)
}

fn map_generation_error(e: &GenerationError) -> LlamaRuntimeError {
    match e {
        GenerationError::EngineFailure(m) => {
            LlamaRuntimeError::ExecutionFailed(m.clone())
        }
        GenerationError::Cancelled => {
            LlamaRuntimeError::ExecutionFailed("generation cancelled".to_string())
        }
        _ => LlamaRuntimeError::ExecutionFailed(format!("{e}")),
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Sanity: `try_build_session` rejects clearly-invalid bytes
    /// with an `invalid-model` error before touching the
    /// llama.cpp backend.
    #[test]
    fn rejects_non_gguf_bytes() {
        let bytes = b"not a gguf file at all".to_vec();
        match try_build_session(bytes) {
            Err(LlamaRuntimeError::InvalidModel(msg)) => {
                assert!(
                    msg.to_ascii_lowercase().contains("gguf") || msg.contains("magic"),
                    "expected GGUF-magic complaint, got {msg}"
                );
            }
            Err(other) => panic!("expected InvalidModel, got {other:?}"),
            Ok(_) => panic!("expected Err on non-GGUF bytes, got Ok"),
        }
    }

    #[test]
    fn sampling_options_map_preserves_fields() {
        let wit = SamplingOptions {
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
        assert!(matches!(&out[0], Event::Done(StopReason::StopToken)));
    }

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
        assert!(matches!(&out[0], Event::Token(t) if t == "hi "));
        assert!(matches!(&out[1], Event::Token(t) if t == "there"));
        assert!(matches!(&out[2], Event::Done(StopReason::MaxTokens)));
    }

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
        assert!(matches!(&out[1], Event::Done(StopReason::StopToken)));
    }

    #[test]
    fn install_registers_the_interface() {
        let imports = LlamaRuntimeHost::new().install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler should register under {INTERFACE_NAME}"
        );
    }
}
