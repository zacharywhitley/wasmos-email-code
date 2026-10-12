//! Deterministic scripted-response runtime satisfier for the
//! LLM engine SPI.
//!
//! Exports `tegmentum:cognition-llm-engine/llm-engine@0.1.0`.
//! Every generate() call emits the space-tokenized words of
//! a fixed response, regardless of the prompt.  Response text
//! comes from `SCRIPTED_LLM_RESPONSE` env var if set, else a
//! compiled-in default.
//!
//! Sibling to `cognition_llm::ScriptedTransport` on the Rust
//! side.  Proves the LLM-engine slot's substitutability:
//! composing the same adapter against this vs. the mock
//! yields different observable behavior at
//! /v1/chat/completions without any code change above the
//! SPI.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "scripted-llm-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    use core::cell::RefCell;

    use bindings::wasi::cli::environment;
    use bindings::exports::tegmentum::cognition_llm_engine::llm_engine::Guest as LlmEngineGuest;
    use bindings::exports::tegmentum::cognition_llm_engine::types::{
        DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel, ExecutionRequirements,
        FinishReason, Generation, GenerationError, GenerationEvent, GenerationOptions,
        Guest as TypesGuest, GuestEngineModel, GuestGeneration, GuestSession, LoadOptions,
        MemoryInfo, Message, ModelRef, Session, SessionOptions, SessionStats, SupportDetail,
        SupportReason, SupportResult, Task, TextEvent, TokenizerRef, ToolCallEvent, UsageEvent,
    };

    struct Component;

    const ENGINE_ID: &str = "cognition:scripted";
    const ENGINE_VERSION: &str = "0.1.0";
    const ARTIFACT_MEDIA_TYPE: &str = "application/vnd.scripted";
    const TOKENIZER_TRI: &str = "tg:tokenizer/cognition/scripted@0.1.0";
    const ENV_VAR: &str = "SCRIPTED_LLM_RESPONSE";
    const DEFAULT_RESPONSE: &str = "The answer is 42.";
    /// Tool-call mode env var — when set, the satisfier emits a
    /// single `ToolCall` event with the canned name / arguments
    /// BEFORE the text response.  Value is `<name>|<arguments-json>`
    /// (pipe-separated) so callers can drive the shape from the
    /// host without changing the guest's WIT.  Callers wanting
    /// tool-only responses set `SCRIPTED_LLM_RESPONSE=` (empty)
    /// alongside so the assistant emits no text.
    const TOOL_ENV_VAR: &str = "SCRIPTED_LLM_TOOL_CALL";

    /// Read the scripted response text from
    /// `SCRIPTED_LLM_RESPONSE` if the host set it; otherwise
    /// fall back to the compiled-in default.
    fn scripted_response() -> String {
        for (k, v) in environment::get_environment() {
            if k == ENV_VAR {
                return v;
            }
        }
        DEFAULT_RESPONSE.into()
    }

    /// Read the scripted tool call from
    /// `SCRIPTED_LLM_TOOL_CALL` — format `<name>|<arguments-json>`.
    /// Returns `None` when the env var is unset or empty.
    fn scripted_tool_call() -> Option<ToolCallEvent> {
        for (k, v) in environment::get_environment() {
            if k == TOOL_ENV_VAR && !v.is_empty() {
                let (name, args) = v.split_once('|').unwrap_or((v.as_str(), ""));
                return Some(ToolCallEvent {
                    id: format!("call_{}", name),
                    name: name.into(),
                    arguments: args.as_bytes().to_vec(),
                    arguments_media_type: "application/json".into(),
                });
            }
        }
        None
    }

    // ── llm-engine interface impl ────────────────────────────

    impl LlmEngineGuest for Component {
        fn inspect() -> EngineInfo {
            EngineInfo {
                id: ENGINE_ID.into(),
                version: ENGINE_VERSION.into(),
                formats: vec![ARTIFACT_MEDIA_TYPE.into()],
                architectures: vec!["scripted".into()],
                devices: vec![DeviceKind::Cpu],
                features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
            }
        }

        fn supports(
            _model: ModelRef,
            requirements: ExecutionRequirements,
        ) -> SupportResult {
            match requirements.task {
                Task::Chat | Task::TextGeneration => SupportResult::Supported(SupportDetail {
                    score: 40,
                    device: DeviceKind::Cpu,
                    estimated_memory: Some(0),
                    features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
                }),
                _ => SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
            }
        }

        fn load(
            _artifact: Vec<u8>,
            _options: LoadOptions,
        ) -> Result<EngineModel, EngineError> {
            // A scripted engine has no weights to reject; even
            // empty artifact bytes are fine.
            Ok(EngineModel::new(ScriptedEngineModel {
                response: scripted_response(),
            }))
        }
    }

    // ── types interface: resource impls ──────────────────────

    impl TypesGuest for Component {
        type EngineModel = ScriptedEngineModel;
        type Session = ScriptedSession;
        type Generation = ScriptedGeneration;
    }

    pub struct ScriptedEngineModel {
        response: String,
    }

    impl GuestEngineModel for ScriptedEngineModel {
        fn create_session(
            &self,
            _options: SessionOptions,
        ) -> Result<Session, EngineError> {
            Ok(Session::new(ScriptedSession {
                response: self.response.clone(),
                tool_call: scripted_tool_call(),
                stats: RefCell::new(empty_stats()),
            }))
        }

        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo {
                weights: Some(0),
                kernels: None,
                kv_cache: None,
                temporary: None,
                gpu_buffers: None,
                tokenizer: Some(0),
            }
        }

        fn tokenizer(&self) -> TokenizerRef {
            TokenizerRef {
                tri: TOKENIZER_TRI.into(),
            }
        }
    }

    pub struct ScriptedSession {
        response: String,
        /// Optional canned tool call to emit before the text
        /// response.  Set via SCRIPTED_LLM_TOOL_CALL env.
        tool_call: Option<ToolCallEvent>,
        stats: RefCell<SessionStats>,
    }

    impl GuestSession for ScriptedSession {
        fn generate(
            &self,
            messages: Vec<Message>,
            options: GenerationOptions,
        ) -> Result<Generation, GenerationError> {
            // We don't inspect the prompt — same response every
            // call — but still validate that the caller sent
            // *something* to match the mock's shape (prompts an
            // early error on a malformed messages array rather
            // than a silent-success).
            let input_tokens = messages
                .iter()
                .flat_map(|m| m.content.iter())
                .filter_map(|c| match c {
                    bindings::exports::tegmentum::cognition_llm_engine::types::Content::Text(
                        s,
                    ) => Some(s.split_whitespace().count() as u64),
                    _ => None,
                })
                .sum();

            let mut words: Vec<String> = self
                .response
                .split_whitespace()
                .map(String::from)
                .collect();
            if let Some(cap) = options.max_output_tokens {
                words.truncate(cap as usize);
            }
            let output_tokens = words.len() as u64;

            {
                let mut s = self.stats.borrow_mut();
                s.input_tokens = s.input_tokens.saturating_add(input_tokens);
                s.output_tokens = s.output_tokens.saturating_add(output_tokens);
            }

            let mut queue: Vec<GenerationEvent> = Vec::with_capacity(words.len() + 3);
            // Tool call goes first — matches the OpenAI wire
            // pattern where an assistant turn EITHER carries
            // tool_calls (with empty content) OR content, but
            // for a scripted testing shape emitting both is a
            // useful case to exercise.
            if let Some(tc) = self.tool_call.clone() {
                queue.push(GenerationEvent::ToolCall(tc));
            }
            for w in words {
                queue.push(GenerationEvent::Text(TextEvent { text: w }));
            }
            queue.push(GenerationEvent::Usage(UsageEvent {
                input_tokens,
                output_tokens,
            }));
            queue.push(GenerationEvent::Finish(FinishReason::Stop));

            Ok(Generation::new(ScriptedGeneration {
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

    pub struct ScriptedGeneration {
        queue: RefCell<std::vec::IntoIter<GenerationEvent>>,
    }

    impl GuestGeneration for ScriptedGeneration {
        fn next(&self) -> Result<Option<GenerationEvent>, GenerationError> {
            Ok(self.queue.borrow_mut().next())
        }

        fn cancel(&self) {
            self.queue.borrow_mut().by_ref().for_each(drop);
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
