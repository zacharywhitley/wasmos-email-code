//! `RemoteEngine` — the concrete `cognition_llm::LlmEngine`
//! that dispatches through a [`Transport`].
//!
//! Sits at the same layer as `cognition_ggml_adapter::GgmlEngine`
//! but points OUT (to a server) instead of IN (to a local
//! process). §25 architecture:
//!
//! ```text
//!   Application → LlmEngine (this crate)
//!                     ↓ Transport
//!                     ↓
//!                 Remote server (vLLM / OpenAI-compat / native)
//! ```
//!
//! Everything a local backend would own (weights, KV, sampler)
//! lives on the remote side; the adapter is a thin router.
//!
//! Model handling: the "model" in a remote context is a NAME
//! the transport routes on, not artifact bytes. `load()` accepts
//! any bytes-or-empty (transports typically ignore artifact
//! content); the loaded `EngineModel` carries the TRI string
//! forward to `Transport::generate`.

use std::sync::Arc;

use cognition_llm::{
    Content, DeviceKind, EmbedOptions, Embedding, EngineError, EngineFeature, EngineInfo,
    EngineModel, ExecutionRequirements, FinishReason, Generation, GenerationError,
    GenerationEvent, GenerationOptions, InstrumentedGeneration, LazyArtifact, LlmEngine,
    LoadOptions, MemoryInfo, Message, ModelRef, Role, Session, SessionOptions, SessionStats,
    SharedUsageAggregator, SupportDetail, SupportReason, SupportResult, Task, TokenizerRef,
};

use crate::transport::Transport;

/// The remote engine. Wraps a [`Transport`] in an `Arc` so
/// clones share the underlying integration; transports are
/// Send + Sync.
#[derive(Debug)]
pub struct RemoteEngine<T: Transport> {
    transport: Arc<T>,
    /// The default model TRI to use when `load()`'s `LoadOptions`
    /// doesn't carry one. Optional — many transports let the
    /// caller specify per-request.
    default_model: Option<String>,
    /// §41 telemetry sink; see cognition-ggml-adapter for the flow.
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<T: Transport> Clone for RemoteEngine<T> {
    fn clone(&self) -> Self {
        Self {
            transport: Arc::clone(&self.transport),
            default_model: self.default_model.clone(),
            usage_aggregator: self.usage_aggregator.clone(),
        }
    }
}

impl<T: Transport> RemoteEngine<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport: Arc::new(transport),
            default_model: None,
            usage_aggregator: None,
        }
    }

    /// Set the default model TRI. When `load()` is called
    /// without a model TRI in its bytes, this is used.
    pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    /// §41 telemetry — install a shared aggregator.  See
    /// `cognition-ggml-adapter::GgmlEngine::with_usage_aggregator`
    /// for full semantics.  Especially valuable on the remote
    /// lane where per-generation usage comes back verbatim from
    /// the server response.
    pub fn with_usage_aggregator(mut self, aggregator: SharedUsageAggregator) -> Self {
        self.usage_aggregator = Some(aggregator);
        self
    }

    pub fn engine_id(&self) -> String {
        format!("cognition.remote/{}", self.transport.id())
    }
}

fn wrap_with_telemetry(
    raw: Box<dyn Generation>,
    sink: Option<&SharedUsageAggregator>,
) -> Box<dyn Generation> {
    match sink {
        Some(agg) => Box::new(InstrumentedGeneration::new(raw, agg.clone())),
        None => raw,
    }
}

impl<T: Transport + 'static> LlmEngine for RemoteEngine<T> {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: self.engine_id(),
            version: self.transport.version().to_owned(),
            // Transports commonly accept application/json over
            // HTTP — the "format" here is the wire protocol, not
            // an artifact media type.
            formats: vec!["application/json".into()],
            architectures: self.transport.advertised_models(),
            // Remote engines dispatch to whatever the server
            // runs on — from the local process's perspective,
            // the device is Remote.
            devices: vec![DeviceKind::Remote],
            features: vec![
                EngineFeature::Streaming,
                EngineFeature::Cancellation,
                // Real remote endpoints usually support
                // structured output + tool calls; the transport
                // decides when it sees the request.
                EngineFeature::StructuredOutput,
                EngineFeature::ToolCalls,
            ],
        }
    }

    fn supports(&self, _model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult {
        match requirements.task {
            Task::Chat | Task::TextGeneration | Task::Embedding => {}
            _ => return SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
        }
        // Remote engines can serve regardless of local device
        // constraints — the SERVER's device does the work.
        // Reject only if the caller REQUIRES a specific local
        // device and it's not Remote.
        if requirements.require_device {
            if let Some(dev) = requirements.device_preference {
                if dev != DeviceKind::Remote {
                    return SupportResult::Unsupported(vec![SupportReason::UnsupportedDevice]);
                }
            }
        }
        SupportResult::Supported(SupportDetail {
            score: 70,
            device: DeviceKind::Remote,
            estimated_memory: Some(0), // Local memory footprint is negligible.
            features: vec![
                EngineFeature::Streaming,
                EngineFeature::Cancellation,
                EngineFeature::StructuredOutput,
            ],
        })
    }

    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        // Remote engines don't consume artifact bytes for
        // weights (the server has them). We accept them as a
        // model TRI or name: if the artifact bytes are valid
        // UTF-8 and non-empty, treat them as the model
        // identifier; otherwise fall back to the engine's
        // default.
        let model_id = if !artifact.is_empty() {
            std::str::from_utf8(artifact)
                .map_err(|_| {
                    EngineError::InvalidInput(
                        "remote engine expected model name as UTF-8 bytes".into(),
                    )
                })?
                .to_owned()
        } else {
            self.default_model.clone().ok_or_else(|| {
                EngineError::InvalidInput(
                    "remote engine has no default model and load() got empty artifact".into(),
                )
            })?
        };

        Ok(Box::new(RemoteModel::<T> {
            transport: Arc::clone(&self.transport),
            model_id,
            usage_aggregator: self.usage_aggregator.clone(),
        }))
    }

    /// Override the trait default: a remote engine never needs
    /// artifact bytes on the local side (the server owns
    /// weights), so `load_lazy` skips `read_all()` entirely and
    /// uses `LazyArtifact::identity()` as the model
    /// identifier. Falls back to the configured default model
    /// when the identity is empty.
    fn load_lazy(
        &self,
        artifact: &dyn LazyArtifact,
        _options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        let identity = artifact.identity();
        let model_id = if !identity.is_empty() {
            identity
        } else {
            self.default_model.clone().ok_or_else(|| {
                EngineError::InvalidInput(
                    "remote engine has no default model and lazy artifact identity is empty"
                        .into(),
                )
            })?
        };
        Ok(Box::new(RemoteModel::<T> {
            transport: Arc::clone(&self.transport),
            model_id,
            usage_aggregator: self.usage_aggregator.clone(),
        }))
    }
}

#[derive(Debug)]
struct RemoteModel<T: Transport> {
    transport: Arc<T>,
    model_id: String,
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<T: Transport + 'static> EngineModel for RemoteModel<T> {
    fn create_session(&self, _options: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(RemoteSession::<T> {
            transport: Arc::clone(&self.transport),
            model_id: self.model_id.clone(),
            stats: Arc::new(std::sync::Mutex::new(SessionStats::default())),
            usage_aggregator: self.usage_aggregator.clone(),
        }))
    }

    fn memory_usage(&self) -> MemoryInfo {
        // Local footprint is essentially zero; the server
        // holds the weights.
        MemoryInfo::default()
    }

    fn tokenizer_ref(&self) -> TokenizerRef {
        // Transports don't reveal the server's tokenizer; the
        // remote lane doesn't round-trip tokens between client
        // and server. Report a sentinel TRI so callers know
        // the field isn't meaningful.
        TokenizerRef {
            tri: format!("tg:tokenizer/cognition/remote/{}", self.model_id),
        }
    }

    fn embed(&self, _text: &str, _options: &EmbedOptions) -> Result<Embedding, EngineError> {
        // A follow-on adds Transport::embed. The current
        // trait shape only covers generate(); when embed lands
        // on Transport, this delegates to it.
        Err(EngineError::UnsupportedTask(
            "embed: RemoteEngine transport doesn't yet implement embeddings — \
             extend Transport with an embed() method in a follow-on batch"
                .into(),
        ))
    }
}

#[derive(Debug)]
struct RemoteSession<T: Transport> {
    transport: Arc<T>,
    model_id: String,
    /// Shared with the iterator-backed RemoteGeneration so
    /// usage events update stats as they flow past — the
    /// caller sees cumulative session totals via
    /// `Session::stats` after the generation stream drains.
    stats: Arc<std::sync::Mutex<SessionStats>>,
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<T: Transport + 'static> Session for RemoteSession<T> {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        // Same InvalidInput guard the ggml adapter uses so
        // consumers see identical semantics across engines.
        if last_user_text(messages).is_none() {
            return Err(GenerationError::InvalidInput(
                "remote engine needs a Role::User text-content message".into(),
            ));
        }
        // Route through the streaming path — every transport
        // has one. Batch-only transports (ScriptedTransport,
        // any Transport that doesn't override generate_stream)
        // get a Vec-as-iterator via the trait's default impl;
        // streaming transports (OpenAI with SSE + future
        // WebSocket protocols) hand back a real live iterator
        // over wire chunks so the AgentLoop observer sees
        // events in real time.
        let stream = self
            .transport
            .generate_stream(&self.model_id, messages, options)?;
        Ok(wrap_with_telemetry(
            Box::new(RemoteGeneration::new(stream, Arc::clone(&self.stats))),
            self.usage_aggregator.as_ref(),
        ))
    }

    fn reset(&mut self) {
        *self.stats.lock().expect("stats mutex poisoned") = SessionStats::default();
    }

    fn stats(&self) -> SessionStats {
        self.stats.lock().expect("stats mutex poisoned").clone()
    }
}

/// Iterator-backed generation resource — pulls events from the
/// transport's stream one at a time. Cancellation is local-
/// only for now (the iterator drops on cancel; server-side
/// cancel needs Transport::cancel(request_id), deferred).
///
/// Session stats update via a shared Arc<Mutex<SessionStats>>
/// as usage events flow past — the RemoteSession sees
/// cumulative totals after the caller drains the generation.
struct RemoteGeneration {
    iter: Option<crate::transport::EventStream>,
    stats: Arc<std::sync::Mutex<SessionStats>>,
    cancelled: bool,
    end_returned: bool,
}

impl std::fmt::Debug for RemoteGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteGeneration")
            .field("cancelled", &self.cancelled)
            .field("end_returned", &self.end_returned)
            .field("iter", &"<EventStream>")
            .finish()
    }
}

impl RemoteGeneration {
    fn new(
        iter: crate::transport::EventStream,
        stats: Arc<std::sync::Mutex<SessionStats>>,
    ) -> Self {
        Self {
            iter: Some(iter),
            stats,
            cancelled: false,
            end_returned: false,
        }
    }
}

impl Generation for RemoteGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if self.end_returned {
            return Ok(None);
        }
        if self.cancelled {
            self.end_returned = true;
            // Drop the iterator so any underlying HTTP
            // connection closes — best-effort local cancel.
            self.iter = None;
            return Ok(Some(GenerationEvent::Finish(FinishReason::Cancelled)));
        }
        let iter = match self.iter.as_mut() {
            Some(i) => i,
            None => {
                self.end_returned = true;
                return Ok(None);
            }
        };
        let event = match iter.next() {
            Some(Ok(e)) => e,
            Some(Err(e)) => return Err(e),
            None => {
                self.end_returned = true;
                return Ok(None);
            }
        };
        if let GenerationEvent::Usage(u) = &event {
            let mut s = self.stats.lock().expect("stats mutex poisoned");
            s.input_tokens = s.input_tokens.saturating_add(u.input_tokens);
            s.output_tokens = s.output_tokens.saturating_add(u.output_tokens);
        }
        if matches!(event, GenerationEvent::Finish(_)) {
            self.end_returned = true;
        }
        Ok(Some(event))
    }

    fn cancel(&mut self) {
        // Real server-side cancel needs Transport::cancel(id)
        // — a follow-on adds it for OpenAI-shape servers.
        self.cancelled = true;
    }
}

fn last_user_text(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        if msg.role != Role::User {
            continue;
        }
        for content in msg.content.iter().rev() {
            if let Content::Text(t) = content {
                return Some(t.clone());
            }
        }
    }
    None
}

#[cfg(test)]
mod load_lazy_tests {
    use super::*;
    use crate::scripted::ScriptedTransport;
    use cognition_llm::lazy_artifact::{LazyArtifact, LazyArtifactError};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Artifact whose `read_range` panics — proves the remote
    /// `load_lazy` override never materializes bytes and only
    /// consults `identity()`.
    struct PanicOnReadArtifact {
        identity: String,
        read_touched: std::sync::Arc<AtomicBool>,
    }

    impl LazyArtifact for PanicOnReadArtifact {
        fn len(&self) -> u64 {
            0
        }
        fn read_range(&self, _o: u64, _l: u64) -> Result<Vec<u8>, LazyArtifactError> {
            self.read_touched.store(true, Ordering::SeqCst);
            Err(LazyArtifactError::IoError("remote must not read".into()))
        }
        fn identity(&self) -> String {
            self.identity.clone()
        }
    }

    #[test]
    fn load_lazy_uses_identity_and_skips_bytes() {
        let engine = RemoteEngine::new(ScriptedTransport::new("scripted-test"));
        let touched = std::sync::Arc::new(AtomicBool::new(false));
        let src = PanicOnReadArtifact {
            identity: "openai:gpt-4o-mini".into(),
            read_touched: touched.clone(),
        };
        let model = engine
            .load_lazy(&src, &LoadOptions::default())
            .expect("remote load_lazy should route on identity");
        // If the override touched bytes, this atomic flips.
        assert!(
            !touched.load(Ordering::SeqCst),
            "remote load_lazy must NOT call read_range/read_all"
        );
        // Reference the model to prove it constructed.
        let _ = model.memory_usage();
    }

    #[test]
    fn load_lazy_empty_identity_falls_back_to_default_model() {
        let engine = RemoteEngine::new(ScriptedTransport::new("scripted-test"))
            .with_default_model("openai:gpt-4o");
        let touched = std::sync::Arc::new(AtomicBool::new(false));
        let src = PanicOnReadArtifact {
            identity: String::new(),
            read_touched: touched.clone(),
        };
        let _ = engine
            .load_lazy(&src, &LoadOptions::default())
            .expect("empty identity + default model → ok");
        assert!(!touched.load(Ordering::SeqCst));
    }

    #[test]
    fn load_lazy_empty_identity_no_default_errors() {
        let engine = RemoteEngine::new(ScriptedTransport::new("scripted-test"));
        let src = PanicOnReadArtifact {
            identity: String::new(),
            read_touched: std::sync::Arc::new(AtomicBool::new(false)),
        };
        let err = engine
            .load_lazy(&src, &LoadOptions::default())
            .expect_err("no identity + no default → InvalidInput");
        match err {
            EngineError::InvalidInput(m) => assert!(m.contains("identity is empty")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }
}
