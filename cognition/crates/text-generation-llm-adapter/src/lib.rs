//! Bridge component: `tegmentum:ai/text-generation` (export)
//! + `tegmentum:cognition-llm-engine/llm-engine` (import).
//!
//! The adapter's `generate` implementation:
//! 1. Loads an engine-model via the imported llm-engine
//!    (`load(artifact_bytes, load_options)`).  For v0.1 the
//!    artifact bytes are a hardcoded placeholder — real
//!    satisfiers ignore the content of the byte-slice (see
//!    the phase-0 note in `llm-engine.wit`); a follow-on
//!    switches to `wasi:filesystem` preopen once the
//!    artifact-source resource lands.
//! 2. Opens a session with default options.
//! 3. Wraps the input `prompt: string` into a single
//!    role::user message with a text-content payload.
//! 4. Translates the capability-shaped `sampling-options`
//!    into engine-shaped `generation-options`.
//! 5. Drains the returned `generation` resource until it
//!    yields `finish` (or an error), converting each
//!    engine-side event into a capability-side event.
//!
//! `embed` is a v0.1 stub: the `llm-engine` WIT doesn't
//! declare an embedding method on `session`, so the adapter
//! can't delegate.  Returns an empty vec.  A follow-on adds an
//! embed method to `llm-engine` (additive semver per the
//! WIT extension discipline) — or, alternatively, the app
//! composes a dedicated embedding component alongside.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "text-generation-llm-adapter",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::ai::text_generation::{
        Event as CapEvent, Guest as TextGenerationGuest,
        SamplingOptions as CapSamplingOptions, StopReason as CapStopReason,
    };
    use bindings::exports::tegmentum::ai_chat::text_generation_chat::{
        ChatEvent, ChatMessage as CapChatMessage, ChatRole as CapChatRole,
        ChatSamplingOptions, ChatStopReason, ChatToolCall,
        Guest as TextGenerationChatGuest, GuestStreamGeneration, StreamGeneration,
    };
    use core::cell::RefCell;
    use bindings::tegmentum::cognition_llm_engine::llm_engine as engine;
    use bindings::tegmentum::cognition_llm_engine::types::{
        Content, ExecutionRequirements, FinishReason as EngineFinishReason,
        Generation as EngineGeneration, GenerationEvent as EngineGenerationEvent,
        GenerationOptions as EngineGenerationOptions, LoadOptions, Message, ModelRef,
        Role, SessionOptions, Task,
    };

    struct Component;

    /// Placeholder artifact bytes.  Every real satisfier
    /// ignores this content (phase-0 signature carries the
    /// artifact inline; a proper `resource artifact-source`
    /// lands in a follow-on per the WIT's own comment).  For
    /// the mock satisfier the only requirement is "non-empty".
    const ARTIFACT_PLACEHOLDER: &[u8] = b"tg:model/adapter-placeholder";

    /// Model tri passed to the engine.  Real satisfiers will
    /// route this through a resolver; the mock ignores it.
    const MODEL_TRI: &str = "tg:model/adapter/default";

    impl TextGenerationGuest for Component {
        fn generate(prompt: String, options: CapSamplingOptions) -> Vec<CapEvent> {
            // Single-user shape: wrap the prompt into one
            // user-role Message and delegate to the shared
            // driver.
            let messages = vec![Message {
                role: Role::User,
                content: vec![Content::Text(prompt)],
            }];
            match run_generate_messages(messages, options) {
                Ok(events) => events,
                Err(msg) => vec![CapEvent::Error(msg)],
            }
        }

        fn embed(_text: String) -> Vec<f32> {
            // llm-engine 0.1.0 doesn't declare an embed method
            // on `session`.  Follow-on either extends the WIT
            // additively or composes a dedicated embedding
            // component alongside this adapter.
            Vec::new()
        }
    }

    impl TextGenerationChatGuest for Component {
        type StreamGeneration = StreamGenerationImpl;

        fn generate_chat(
            messages: Vec<CapChatMessage>,
            options: ChatSamplingOptions,
        ) -> Vec<ChatEvent> {
            let engine_messages: Vec<Message> = messages
                .into_iter()
                .map(cap_message_to_engine)
                .collect();
            let cap_options = CapSamplingOptions {
                max_tokens: options.max_tokens,
                temperature: options.temperature,
                top_p: options.top_p,
                top_k: options.top_k,
                seed: options.seed,
                stop_sequences: options.stop_sequences,
            };
            // Drive the engine directly so tool-call events
            // surface into the chat-event stream — the
            // text-generation single-turn path drops
            // ToolCall (its WIT can't express it), but the
            // chat surface can.  Same shape as
            // `run_generate_messages` but with a wider event
            // vocabulary.
            match open_generation(engine_messages, cap_options) {
                Ok(generation) => {
                    let mut out: Vec<ChatEvent> = Vec::new();
                    loop {
                        match generation.next() {
                            Ok(Some(EngineGenerationEvent::Text(t))) => {
                                out.push(ChatEvent::Token(t.text));
                            }
                            Ok(Some(EngineGenerationEvent::Token(tk))) => {
                                if let Ok(s) = std::str::from_utf8(&tk.piece) {
                                    out.push(ChatEvent::Token(s.to_string()));
                                }
                            }
                            Ok(Some(EngineGenerationEvent::ToolCall(tc))) => {
                                out.push(ChatEvent::ToolCall(engine_tool_call_to_chat(tc)));
                            }
                            Ok(Some(EngineGenerationEvent::Usage(_))) => continue,
                            Ok(Some(EngineGenerationEvent::Finish(reason))) => {
                                out.push(ChatEvent::Done(finish_reason_to_chat_stop(reason)));
                                break;
                            }
                            Ok(None) => break,
                            Err(e) => {
                                out.push(ChatEvent::Error(generation_error_to_string(e)));
                                break;
                            }
                        }
                    }
                    out
                }
                Err(msg) => vec![ChatEvent::Error(msg)],
            }
        }

        fn generate_chat_stream(
            messages: Vec<CapChatMessage>,
            options: ChatSamplingOptions,
        ) -> StreamGeneration {
            let engine_messages: Vec<Message> = messages
                .into_iter()
                .map(cap_message_to_engine)
                .collect();
            let cap_options = CapSamplingOptions {
                max_tokens: options.max_tokens,
                temperature: options.temperature,
                top_p: options.top_p,
                top_k: options.top_k,
                seed: options.seed,
                stop_sequences: options.stop_sequences,
            };
            StreamGeneration::new(match open_generation(engine_messages, cap_options) {
                Ok(g) => StreamGenerationImpl::live(g),
                Err(msg) => StreamGenerationImpl::error(msg),
            })
        }
    }

    /// Guest state for a `stream-generation` resource.  Wraps
    /// the imported llm-engine `generation` handle and the
    /// terminal-event bookkeeping: after the underlying pull
    /// yields `Finish` or `Err`, the next `next()` call returns
    /// `None` to signal end-of-stream.
    pub struct StreamGenerationImpl {
        state: RefCell<StreamState>,
    }

    enum StreamState {
        /// Live pull cursor over the guest's session.
        Live {
            generation: EngineGeneration,
            /// Set once the underlying pull produces a
            /// terminal event.  We emit the terminal chat-event
            /// on that step, then flip to `Exhausted` so the
            /// caller sees `None` on the next pull.
            terminal: Option<ChatEvent>,
            exhausted: bool,
        },
        /// Load/open failure — we still have a resource handle
        /// to hand back, but the FIRST pull surfaces the error
        /// then the stream ends.
        FailedOpen(Option<String>),
    }

    impl StreamGenerationImpl {
        fn live(generation: EngineGeneration) -> Self {
            Self {
                state: RefCell::new(StreamState::Live {
                    generation,
                    terminal: None,
                    exhausted: false,
                }),
            }
        }

        fn error(msg: String) -> Self {
            Self {
                state: RefCell::new(StreamState::FailedOpen(Some(msg))),
            }
        }
    }

    impl GuestStreamGeneration for StreamGenerationImpl {
        fn next(&self) -> Option<ChatEvent> {
            let mut state = self.state.borrow_mut();
            match &mut *state {
                StreamState::FailedOpen(msg) => msg.take().map(ChatEvent::Error),
                StreamState::Live {
                    generation,
                    terminal,
                    exhausted,
                } => {
                    if *exhausted {
                        return None;
                    }
                    if let Some(t) = terminal.take() {
                        *exhausted = true;
                        return Some(t);
                    }
                    loop {
                        match generation.next() {
                            Ok(Some(EngineGenerationEvent::Text(t))) => {
                                return Some(ChatEvent::Token(t.text));
                            }
                            Ok(Some(EngineGenerationEvent::Token(tk))) => {
                                if let Ok(s) = std::str::from_utf8(&tk.piece) {
                                    return Some(ChatEvent::Token(s.to_string()));
                                }
                                // Split codepoint — same suppress-and-continue
                                // policy as the buffered path.
                                continue;
                            }
                            Ok(Some(EngineGenerationEvent::ToolCall(tc))) => {
                                return Some(ChatEvent::ToolCall(engine_tool_call_to_chat(tc)));
                            }
                            Ok(Some(EngineGenerationEvent::Usage(_))) => continue,
                            Ok(Some(EngineGenerationEvent::Finish(reason))) => {
                                *exhausted = true;
                                return Some(ChatEvent::Done(finish_reason_to_chat_stop(reason)));
                            }
                            Ok(None) => {
                                *exhausted = true;
                                return None;
                            }
                            Err(e) => {
                                *exhausted = true;
                                return Some(ChatEvent::Error(generation_error_to_string(e)));
                            }
                        }
                    }
                }
            }
        }
    }

    fn open_generation(
        messages: Vec<Message>,
        options: CapSamplingOptions,
    ) -> Result<EngineGeneration, String> {
        let _ = engine::supports(
            &ModelRef {
                tri: MODEL_TRI.into(),
            },
            ExecutionRequirements {
                task: Task::Chat,
                device_preference: None,
                require_device: false,
                max_memory: None,
                need_structured_output: false,
                need_streaming: true,
            },
        );
        let model = engine::load(
            ARTIFACT_PLACEHOLDER,
            &LoadOptions {
                tokenizer: None,
                device: None,
            },
        )
        .map_err(engine_error_to_string)?;
        let session = model
            .create_session(SessionOptions {
                max_context: None,
                preallocate_kv: None,
                seed: None,
            })
            .map_err(engine_error_to_string)?;
        let gen_options = EngineGenerationOptions {
            max_output_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            min_p: None,
            seed: options.seed,
            stop: options.stop_sequences.unwrap_or_default(),
            repetition_penalty: None,
            grammar: None,
            response_format: None,
            tools: Vec::new(),
        };
        // NOTE: session is dropped at end of scope; the imported
        // `generation` resource is documented as keeping its own
        // reference to the session's KV state on the satisfier
        // side, so pulling from `generation` after the guest-
        // side session handle drops is intended (see
        // `wit/spec/llm-engine.wit` on Session::generate).  A
        // satisfier that requires session-lifetime coupling
        // must own that coupling internally.
        session
            .generate(&messages, &gen_options)
            .map_err(generation_error_to_string)
    }

    fn cap_message_to_engine(msg: CapChatMessage) -> Message {
        Message {
            role: match msg.role {
                CapChatRole::System => Role::System,
                CapChatRole::User => Role::User,
                CapChatRole::Assistant => Role::Assistant,
                CapChatRole::Tool => Role::Tool,
            },
            content: vec![Content::Text(msg.content)],
        }
    }

    fn cap_event_to_chat(ev: CapEvent) -> ChatEvent {
        match ev {
            CapEvent::Token(s) => ChatEvent::Token(s),
            CapEvent::Done(reason) => ChatEvent::Done(match reason {
                CapStopReason::StopToken => ChatStopReason::StopToken,
                CapStopReason::MaxTokens => ChatStopReason::MaxTokens,
                CapStopReason::Cancelled => ChatStopReason::Cancelled,
                CapStopReason::OutOfCache => ChatStopReason::OutOfCache,
            }),
            CapEvent::Error(s) => ChatEvent::Error(s),
        }
    }

    /// Convert an engine-side `tool-call-event` into the
    /// capability-side `chat-tool-call`.  The engine WIT
    /// carries arguments as opaque bytes + a media-type
    /// discriminator; the capability WIT narrows to the JSON
    /// case since that's the wire format every LLM API today
    /// uses.  If a satisfier ever wants to emit a non-JSON
    /// argument payload, the capability WIT would grow a
    /// `arguments-media-type` field alongside — for now the
    /// bytes are UTF-8-decoded lossily on non-JSON payloads
    /// so the shape doesn't panic on unusual satisfiers.
    fn engine_tool_call_to_chat(
        tc: bindings::tegmentum::cognition_llm_engine::types::ToolCallEvent,
    ) -> ChatToolCall {
        ChatToolCall {
            id: tc.id,
            name: tc.name,
            arguments_json: String::from_utf8_lossy(&tc.arguments).into_owned(),
        }
    }

    fn run_generate_messages(
        messages: Vec<Message>,
        options: CapSamplingOptions,
    ) -> Result<Vec<CapEvent>, String> {
        // Optionally check `supports()` first — for v0.1 we
        // just call load() and surface any error verbatim.
        let _ = engine::supports(
            &ModelRef {
                tri: MODEL_TRI.into(),
            },
            ExecutionRequirements {
                task: Task::Chat,
                device_preference: None,
                require_device: false,
                max_memory: None,
                need_structured_output: false,
                need_streaming: true,
            },
        );

        let model = engine::load(
            ARTIFACT_PLACEHOLDER,
            &LoadOptions {
                tokenizer: None,
                device: None,
            },
        )
        .map_err(engine_error_to_string)?;

        let session = model
            .create_session(SessionOptions {
                max_context: None,
                preallocate_kv: None,
                seed: None,
            })
            .map_err(engine_error_to_string)?;

        let gen_options = EngineGenerationOptions {
            max_output_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            min_p: None,
            seed: options.seed,
            stop: options.stop_sequences.unwrap_or_default(),
            repetition_penalty: None,
            grammar: None,
            response_format: None,
            tools: Vec::new(),
        };

        let generation = session
            .generate(&messages, &gen_options)
            .map_err(generation_error_to_string)?;

        let mut out: Vec<CapEvent> = Vec::new();
        loop {
            match generation.next() {
                Ok(Some(event)) => match event {
                    EngineGenerationEvent::Text(t) => out.push(CapEvent::Token(t.text)),
                    EngineGenerationEvent::Token(tk) => {
                        // Best-effort UTF-8 decode of token piece
                        // bytes.  Multi-byte codepoints split
                        // across pieces would need a per-session
                        // buffer; that's an §16 follow-on.
                        if let Ok(s) = std::str::from_utf8(&tk.piece) {
                            out.push(CapEvent::Token(s.to_string()));
                        }
                    }
                    EngineGenerationEvent::ToolCall(_) => {
                        // The capability WIT doesn't carry tool
                        // calls; suppress on this bridge.  A
                        // richer capability surface exposes them.
                    }
                    EngineGenerationEvent::Usage(_) => {
                        // No usage frame on the capability WIT.
                    }
                    EngineGenerationEvent::Finish(reason) => {
                        out.push(CapEvent::Done(finish_reason_to_stop(reason)));
                        break;
                    }
                },
                Ok(None) => break,
                Err(e) => {
                    out.push(CapEvent::Error(generation_error_to_string(e)));
                    break;
                }
            }
        }
        Ok(out)
    }

    fn finish_reason_to_stop(reason: EngineFinishReason) -> CapStopReason {
        match reason {
            EngineFinishReason::Stop => CapStopReason::StopToken,
            EngineFinishReason::Length => CapStopReason::MaxTokens,
            EngineFinishReason::Cancelled => CapStopReason::Cancelled,
            EngineFinishReason::ToolCall => CapStopReason::StopToken,
            EngineFinishReason::ContentFilter => CapStopReason::StopToken,
            EngineFinishReason::Error => CapStopReason::OutOfCache,
        }
    }

    fn finish_reason_to_chat_stop(reason: EngineFinishReason) -> ChatStopReason {
        match reason {
            EngineFinishReason::Stop => ChatStopReason::StopToken,
            EngineFinishReason::Length => ChatStopReason::MaxTokens,
            EngineFinishReason::Cancelled => ChatStopReason::Cancelled,
            EngineFinishReason::ToolCall => ChatStopReason::StopToken,
            EngineFinishReason::ContentFilter => ChatStopReason::StopToken,
            EngineFinishReason::Error => ChatStopReason::OutOfCache,
        }
    }

    fn engine_error_to_string(
        e: bindings::tegmentum::cognition_llm_engine::types::EngineError,
    ) -> String {
        use bindings::tegmentum::cognition_llm_engine::types::EngineError as E;
        match e {
            E::ModelNotFound(s) => format!("model-not-found: {s}"),
            E::ArtifactNotFound(s) => format!("artifact-not-found: {s}"),
            E::IntegrityFailure(s) => format!("integrity-failure: {s}"),
            E::UnsupportedModel(s) => format!("unsupported-model: {s}"),
            E::UnsupportedTask(s) => format!("unsupported-task: {s}"),
            E::UnsupportedDevice(s) => format!("unsupported-device: {s}"),
            E::InsufficientMemory(s) => format!("insufficient-memory: {s}"),
            E::InvalidInput(s) => format!("invalid-input: {s}"),
            E::InvalidTemplate(s) => format!("invalid-template: {s}"),
            E::EngineFailure(s) => format!("engine-failure: {s}"),
            E::DeviceLost(s) => format!("device-lost: {s}"),
            E::NetworkFailure(s) => format!("network-failure: {s}"),
            E::ResourceLimit(s) => format!("resource-limit: {s}"),
        }
    }

    fn generation_error_to_string(
        e: bindings::tegmentum::cognition_llm_engine::types::GenerationError,
    ) -> String {
        use bindings::tegmentum::cognition_llm_engine::types::GenerationError as G;
        match e {
            G::ContextOverflow(s) => format!("context-overflow: {s}"),
            G::InvalidInput(s) => format!("invalid-input: {s}"),
            G::InvalidTemplate(s) => format!("invalid-template: {s}"),
            G::EngineFailure(s) => format!("engine-failure: {s}"),
            G::DeviceLost(s) => format!("device-lost: {s}"),
            G::Cancelled => "cancelled".into(),
            G::ResourceLimit(s) => format!("resource-limit: {s}"),
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
