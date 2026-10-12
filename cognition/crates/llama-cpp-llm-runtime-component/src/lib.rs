//! Fourth runtime satisfier for the LLM-engine WIT slot.
//! Bridges `host:llama-runtime@0.1.0` (native llama.cpp
//! binding) to `tegmentum:cognition-llm-engine/llm-engine@0.1.0`
//! (the framework's LLM SPI slot).
//!
//! The host side provides a `session` resource with
//! `load(bytes) → session`, `generate(prompt, options) →
//! list<event>`, and `embed(text) → list<f32>`.  This
//! satisfier lifts that into the slot's richer resource
//! triple (`engine-model` → `session` → `generation`) with
//! chat-message shape + generation-event streaming
//! semantics.
//!
//! # Model discovery
//!
//! Reads model bytes from a `wasi:filesystem` preopen on
//! load().  Compose-time harnesses preopen the model
//! directory; the fixed guest-side path is
//! `/models/llm/model.gguf` (override via `MODEL_PATH`
//! environment variable).

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "llama-cpp-llm-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    use core::cell::RefCell;

    use bindings::exports::tegmentum::cognition_llm_engine::llm_engine::Guest as LlmEngineGuest;
    use bindings::exports::tegmentum::cognition_llm_engine::types::{
        Content, DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel,
        ExecutionRequirements, FinishReason, Generation, GenerationError, GenerationEvent,
        GenerationOptions, Guest as TypesGuest, GuestEngineModel, GuestGeneration, GuestSession,
        LoadOptions, MemoryInfo, Message, ModelRef, Role, Session, SessionOptions,
        SessionStats, SupportDetail, SupportReason, SupportResult, Task, TextEvent,
        TokenizerRef, UsageEvent,
    };
    use bindings::host::llama_runtime::runtime as host;

    struct Component;

    const ENGINE_ID: &str = "cognition:llama-cpp";
    const ENGINE_VERSION: &str = "0.1.0";
    const ARTIFACT_MEDIA_TYPE: &str = "application/vnd.gguf";
    const TOKENIZER_TRI: &str = "tg:tokenizer/cognition/llama-cpp@0.1.0";

    const DEFAULT_MODEL_PATH: &str = "/models/llm/model.gguf";
    const MODEL_PATH_ENV: &str = "MODEL_PATH";

    fn model_path() -> String {
        for (k, v) in bindings::wasi::cli::environment::get_environment() {
            if k == MODEL_PATH_ENV && !v.is_empty() {
                return v;
            }
        }
        DEFAULT_MODEL_PATH.into()
    }

    /// Read the GGUF bytes off the wasi:filesystem preopen.
    fn read_model_bytes(path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|e| format!("read {path}: {e}"))
    }

    // ── llm-engine interface impl ────────────────────────────

    impl LlmEngineGuest for Component {
        fn inspect() -> EngineInfo {
            EngineInfo {
                id: ENGINE_ID.into(),
                version: ENGINE_VERSION.into(),
                formats: vec![ARTIFACT_MEDIA_TYPE.into()],
                architectures: vec![
                    "llama".into(),
                    "mistral".into(),
                    "phi".into(),
                    "gemma".into(),
                    "qwen".into(),
                ],
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu],
                features: vec![
                    EngineFeature::Streaming,
                    EngineFeature::Cancellation,
                    EngineFeature::KvCache,
                ],
            }
        }

        fn supports(
            _model: ModelRef,
            requirements: ExecutionRequirements,
        ) -> SupportResult {
            match requirements.task {
                Task::Chat | Task::TextGeneration => SupportResult::Supported(SupportDetail {
                    score: 70,
                    device: DeviceKind::Cpu,
                    estimated_memory: Some(0),
                    features: vec![
                        EngineFeature::Streaming,
                        EngineFeature::Cancellation,
                        EngineFeature::KvCache,
                    ],
                }),
                Task::Embedding => SupportResult::Supported(SupportDetail {
                    score: 60,
                    device: DeviceKind::Cpu,
                    estimated_memory: Some(0),
                    features: vec![EngineFeature::Embeddings],
                }),
                _ => SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
            }
        }

        fn load(
            artifact: Vec<u8>,
            _options: LoadOptions,
        ) -> Result<EngineModel, EngineError> {
            // Priority: caller-supplied artifact bytes if
            // non-empty AND well-formed (GGUF magic); else read
            // from the wasi preopen at MODEL_PATH.
            //
            // The `tg:model/*` placeholder pattern
            // `text-generation-llm-adapter::ARTIFACT_PLACEHOLDER`
            // ships bytes across the ABI is a leftover from the
            // mock satisfier's "non-empty is enough" contract —
            // real satisfiers ignore the content per the phase-0
            // note in llm-engine.wit.  Treat the placeholder (and
            // anything else that isn't valid GGUF magic) as an
            // empty signal → read the model from the preopen.
            let is_placeholder = artifact.is_empty()
                || artifact.starts_with(b"tg:")
                || (artifact.len() >= 4 && &artifact[0..4] != b"GGUF");
            let bytes = if is_placeholder {
                read_model_bytes(&model_path())
                    .map_err(EngineError::EngineFailure)?
            } else {
                artifact
            };
            Ok(EngineModel::new(LlamaEngineModel { bytes }))
        }
    }

    // ── types interface: resource impls ──────────────────────

    impl TypesGuest for Component {
        type EngineModel = LlamaEngineModel;
        type Session = LlamaSession;
        type Generation = LlamaGeneration;
    }

    pub struct LlamaEngineModel {
        bytes: Vec<u8>,
    }

    impl GuestEngineModel for LlamaEngineModel {
        fn create_session(
            &self,
            _options: SessionOptions,
        ) -> Result<Session, EngineError> {
            // Every LLM-engine session opens a fresh host
            // llama.cpp session — one loaded model + one KV
            // pair per session, matching the host contract.
            let host_session = host::Session::load(&self.bytes).map_err(host_error)?;
            Ok(Session::new(LlamaSession {
                host: host_session,
                stats: RefCell::new(empty_stats()),
            }))
        }

        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo {
                weights: Some(self.bytes.len() as u64),
                kernels: None,
                kv_cache: None,
                temporary: None,
                gpu_buffers: None,
                tokenizer: None,
            }
        }

        fn tokenizer(&self) -> TokenizerRef {
            TokenizerRef {
                tri: TOKENIZER_TRI.into(),
            }
        }
    }

    pub struct LlamaSession {
        host: host::Session,
        stats: RefCell<SessionStats>,
    }

    impl GuestSession for LlamaSession {
        fn generate(
            &self,
            messages: Vec<Message>,
            options: GenerationOptions,
        ) -> Result<Generation, GenerationError> {
            let prompt = flatten_messages(&messages);
            let input_tokens = prompt.split_whitespace().count() as u64;

            let host_options = host::SamplingOptions {
                max_tokens: options.max_output_tokens,
                temperature: options.temperature,
                top_p: options.top_p,
                top_k: options.top_k,
                seed: options.seed,
                stop_sequences: options.stop.clone(),
            };

            let host_events = self
                .host
                .generate(&prompt, &host_options)
                .map_err(host_to_generation_error)?;

            let mut queue: Vec<GenerationEvent> = Vec::with_capacity(host_events.len() + 2);
            let mut output_tokens = 0u64;
            let mut finish_reason = FinishReason::Stop;
            for ev in host_events {
                match ev {
                    host::Event::Token(text) => {
                        output_tokens = output_tokens.saturating_add(1);
                        queue.push(GenerationEvent::Text(TextEvent { text }));
                    }
                    host::Event::Done(reason) => {
                        finish_reason = match reason {
                            host::StopReason::StopToken => FinishReason::Stop,
                            host::StopReason::MaxTokens => FinishReason::Length,
                            host::StopReason::Cancelled => FinishReason::Cancelled,
                            host::StopReason::OutOfCache => FinishReason::Length,
                        };
                    }
                    host::Event::Error(msg) => {
                        return Err(GenerationError::EngineFailure(msg));
                    }
                }
            }
            queue.push(GenerationEvent::Usage(UsageEvent {
                input_tokens,
                output_tokens,
            }));
            queue.push(GenerationEvent::Finish(finish_reason));

            {
                let mut s = self.stats.borrow_mut();
                s.input_tokens = s.input_tokens.saturating_add(input_tokens);
                s.output_tokens = s.output_tokens.saturating_add(output_tokens);
            }

            Ok(Generation::new(LlamaGeneration {
                queue: RefCell::new(queue.into_iter()),
            }))
        }

        fn reset(&self) {
            *self.stats.borrow_mut() = empty_stats();
        }

        fn stats(&self) -> SessionStats {
            self.stats.borrow().clone()
        }
    }

    pub struct LlamaGeneration {
        queue: RefCell<std::vec::IntoIter<GenerationEvent>>,
    }

    impl GuestGeneration for LlamaGeneration {
        fn next(&self) -> Result<Option<GenerationEvent>, GenerationError> {
            Ok(self.queue.borrow_mut().next())
        }

        fn cancel(&self) {
            self.queue.borrow_mut().by_ref().for_each(drop);
        }
    }

    /// Flatten the LLM-engine slot's multi-message chat shape
    /// into a single prompt string.  A more capable satisfier
    /// (chat-template-aware) would consult the model's
    /// tokenizer.chat_template + build a proper prompt; v0.1
    /// here just concatenates role-prefixed text-content
    /// segments.
    fn flatten_messages(messages: &[Message]) -> String {
        let mut out = String::new();
        for msg in messages {
            let role = match msg.role {
                Role::System => "system",
                Role::Developer => "developer",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            for c in &msg.content {
                if let Content::Text(s) = c {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(role);
                    out.push_str(": ");
                    out.push_str(s);
                }
            }
        }
        // Nudge the model into an assistant turn.
        if !out.is_empty() {
            out.push_str("\nassistant: ");
        }
        out
    }

    fn host_error(e: host::RuntimeError) -> EngineError {
        match e {
            host::RuntimeError::InvalidModel(m) => EngineError::UnsupportedModel(m),
            host::RuntimeError::InvalidInput(m) => EngineError::InvalidInput(m),
            host::RuntimeError::ExecutionFailed(m) => EngineError::EngineFailure(m),
            host::RuntimeError::Unsupported(m) => EngineError::UnsupportedTask(m),
            host::RuntimeError::InternalError(m) => EngineError::EngineFailure(m),
        }
    }

    fn host_to_generation_error(e: host::RuntimeError) -> GenerationError {
        match e {
            host::RuntimeError::InvalidInput(m) => GenerationError::InvalidInput(m),
            host::RuntimeError::ExecutionFailed(m) => GenerationError::EngineFailure(m),
            host::RuntimeError::Unsupported(m) => GenerationError::EngineFailure(m),
            host::RuntimeError::InvalidModel(m) => GenerationError::EngineFailure(m),
            host::RuntimeError::InternalError(m) => GenerationError::EngineFailure(m),
        }
    }

    fn empty_stats() -> SessionStats {
        SessionStats {
            input_tokens: 0,
            output_tokens: 0,
            load_duration_ns: None,
            prefill_duration_ns: 0,
            decode_duration_ns: 0,
            first_token_duration_ns: None,
            peak_memory: None,
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
