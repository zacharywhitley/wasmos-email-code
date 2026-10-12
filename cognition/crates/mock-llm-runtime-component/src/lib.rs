//! Reference-mock runtime satisfier for the LLM engine SPI.
//!
//! Exports `tegmentum:cognition-llm-engine/llm-engine@0.1.0`
//! with the same echo-tokenize-user-turn behavior that
//! `cognition_llm::MockEngine` implements on the Rust side.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "mock-llm-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    use core::cell::RefCell;

    use bindings::exports::tegmentum::cognition_llm_engine::llm_engine::Guest as LlmEngineGuest;
    use bindings::exports::tegmentum::cognition_llm_engine::types::{
        DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel, ExecutionRequirements,
        FinishReason, Generation, GenerationError, GenerationEvent, GenerationOptions,
        Guest as TypesGuest, GuestEngineModel, GuestGeneration, GuestSession, LoadOptions,
        MemoryInfo, Message, ModelRef, Session, SessionOptions, SessionStats, SupportDetail,
        SupportReason, SupportResult, Task, TextEvent, TokenizerRef, UsageEvent,
    };

    struct Component;

    const MOCK_ENGINE_ID: &str = "cognition:mock";
    const MOCK_ENGINE_VERSION: &str = "0.1.0";
    const MOCK_ARTIFACT_MEDIA_TYPE: &str = "application/vnd.mock";
    const MOCK_TOKENIZER_TRI: &str = "tg:tokenizer/cognition/mock@0.1.0";

    // ── llm-engine interface impl ────────────────────────────

    impl LlmEngineGuest for Component {
        fn inspect() -> EngineInfo {
            EngineInfo {
                id: MOCK_ENGINE_ID.into(),
                version: MOCK_ENGINE_VERSION.into(),
                formats: vec![MOCK_ARTIFACT_MEDIA_TYPE.into()],
                architectures: vec!["mock".into()],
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
                    score: 50,
                    device: DeviceKind::Cpu,
                    estimated_memory: Some(1024 * 1024),
                    features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
                }),
                _ => SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
            }
        }

        fn load(
            artifact: Vec<u8>,
            _options: LoadOptions,
        ) -> Result<EngineModel, EngineError> {
            if artifact.is_empty() {
                return Err(EngineError::InvalidInput(
                    "mock engine rejects empty artifacts".into(),
                ));
            }
            Ok(EngineModel::new(MockEngineModel {
                artifact_len: artifact.len() as u64,
            }))
        }
    }

    // ── types interface: resource impls ──────────────────────

    impl TypesGuest for Component {
        type EngineModel = MockEngineModel;
        type Session = MockSession;
        type Generation = MockGeneration;
    }

    pub struct MockEngineModel {
        artifact_len: u64,
    }

    impl GuestEngineModel for MockEngineModel {
        fn create_session(
            &self,
            _options: SessionOptions,
        ) -> Result<Session, EngineError> {
            Ok(Session::new(MockSession {
                stats: RefCell::new(SessionStats {
                    input_tokens: 0,
                    output_tokens: 0,
                    load_duration_ns: None,
                    prefill_duration_ns: 0,
                    decode_duration_ns: 0,
                    first_token_duration_ns: None,
                    peak_memory: None,
                }),
            }))
        }

        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo {
                weights: Some(self.artifact_len),
                kernels: None,
                kv_cache: None,
                temporary: None,
                gpu_buffers: None,
                tokenizer: Some(0),
            }
        }

        fn tokenizer(&self) -> TokenizerRef {
            TokenizerRef {
                tri: MOCK_TOKENIZER_TRI.into(),
            }
        }
    }

    pub struct MockSession {
        stats: RefCell<SessionStats>,
    }

    impl GuestSession for MockSession {
        fn generate(
            &self,
            messages: Vec<Message>,
            options: GenerationOptions,
        ) -> Result<Generation, GenerationError> {
            let prompt = last_user_text(&messages).ok_or_else(|| {
                GenerationError::InvalidInput(
                    "mock engine needs a role::user text-content message".into(),
                )
            })?;

            let mut words: Vec<String> = prompt.split_whitespace().map(String::from).collect();
            let input_tokens = words.len() as u64;
            if let Some(cap) = options.max_output_tokens {
                words.truncate(cap as usize);
            }
            let output_tokens = words.len() as u64;

            {
                let mut s = self.stats.borrow_mut();
                s.input_tokens = s.input_tokens.saturating_add(input_tokens);
                s.output_tokens = s.output_tokens.saturating_add(output_tokens);
            }

            let mut queue: Vec<GenerationEvent> = Vec::with_capacity(words.len() + 2);
            for w in words {
                queue.push(GenerationEvent::Text(TextEvent { text: w }));
            }
            queue.push(GenerationEvent::Usage(UsageEvent {
                input_tokens,
                output_tokens,
            }));
            queue.push(GenerationEvent::Finish(FinishReason::Stop));

            Ok(Generation::new(MockGeneration {
                queue: RefCell::new(queue.into_iter()),
            }))
        }

        fn reset(&self) {
            *self.stats.borrow_mut() = SessionStats {
                input_tokens: 0,
                output_tokens: 0,
                load_duration_ns: None,
                prefill_duration_ns: 0,
                decode_duration_ns: 0,
                first_token_duration_ns: None,
                peak_memory: None,
            };
        }

        fn stats(&self) -> SessionStats {
            self.stats.borrow().clone()
        }
    }

    pub struct MockGeneration {
        queue: RefCell<std::vec::IntoIter<GenerationEvent>>,
    }

    impl GuestGeneration for MockGeneration {
        fn next(&self) -> Result<Option<GenerationEvent>, GenerationError> {
            Ok(self.queue.borrow_mut().next())
        }

        fn cancel(&self) {
            // Drain the queue so subsequent next() returns None.
            self.queue.borrow_mut().by_ref().for_each(drop);
        }
    }

    /// Find the last message with `role::user` and extract its
    /// first `content::text` variant.  Mirrors the Rust
    /// MockEngine's `last_user_text`.
    fn last_user_text(messages: &[Message]) -> Option<String> {
        use bindings::exports::tegmentum::cognition_llm_engine::types::{Content, Role};
        for msg in messages.iter().rev() {
            if !matches!(msg.role, Role::User) {
                continue;
            }
            for c in &msg.content {
                if let Content::Text(s) = c {
                    return Some(s.clone());
                }
            }
        }
        None
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
