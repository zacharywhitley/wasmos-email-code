//! Fifth in-tree implementer of [`Cognition::generate`] — text
//! generation via `cognition_ggml_adapter::LlamaCppBackend`.
//!
//! # Shape
//!
//! Same pluggable-backend + adapter-shell pattern as the earlier
//! adapters, adapted for `GenerateRequest`'s variable-length
//! typed-input context.  The adapter:
//!
//! 1. Refuses `output != "text"` (this adapter only produces
//!    text).
//! 2. Finds a `Value::Text` in `req.context` — either named
//!    `"prompt"` (canonical) or the first Text-shaped entry if
//!    no such slot exists.
//! 3. Parses temperature / top-p / top-k / max-tokens / seed /
//!    stop from `options.parameters`.
//! 4. Dispatches to a [`GenerateBackend`], collects the emitted
//!    `GenerationEvent::{Token, Text}` payloads into a single
//!    `String`, and returns `Value::Text`.
//!
//! # Streaming
//!
//! This adapter returns a single-shot `Value` — the WIT contract
//! for `Cognition::generate` is buffered.  Streaming is a Phase
//! 5b concern (see `cognition_capability_api_queue`).

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    invoke::NamedValue,
    request::GenerateRequest,
    value::{Text, Value},
    CapabilityError, Cognition, Result,
};

/// Runner-side generation knobs — mirrors
/// `cognition_llm::GenerationOptions` at the fields this adapter
/// actively threads.  Callers plugging their own backend fill
/// the same shape.
#[derive(Debug, Clone, Default)]
pub struct BackendOptions {
    /// Hard cap on tokens produced.
    pub max_tokens: Option<u32>,
    /// Sampling temperature.
    pub temperature: Option<f32>,
    /// Nucleus (top-p) sampling cutoff.
    pub top_p: Option<f32>,
    /// Top-k sampling cutoff.
    pub top_k: Option<u32>,
    /// Deterministic seed.
    pub seed: Option<u64>,
    /// Stop-sequence strings — generation halts when any is
    /// emitted (the emitting-token portion is trimmed).
    pub stop: Vec<String>,
}

/// The concrete generation substrate behind
/// [`LlamaCppGenerateAdapter`].  Extracted as a trait so unit
/// tests can drive the type-marshalling / context-picking /
/// parameter-parsing paths without a GGUF file on disk.
pub trait GenerateBackend: Send + Sync {
    /// Run generation.  Returns the concatenated output text as
    /// a single String.
    fn run(
        &self,
        prompt: String,
        options: BackendOptions,
    ) -> core::result::Result<String, String>;
}

/// Adapter that implements [`Cognition::generate`] for text
/// output via a pluggable [`GenerateBackend`].
pub struct LlamaCppGenerateAdapter {
    backend: Box<dyn GenerateBackend>,
    /// Optional language tag stamped onto the returned
    /// `Value::Text`.  `None` = language field omitted.
    output_language: Option<String>,
}

impl LlamaCppGenerateAdapter {
    /// Construct the adapter from a caller-supplied backend.
    pub fn new(backend: Box<dyn GenerateBackend>) -> Self {
        Self {
            backend,
            output_language: None,
        }
    }

    /// Set the language tag stamped onto every returned
    /// `Value::Text`.
    #[must_use]
    pub fn with_output_language(mut self, language: impl Into<String>) -> Self {
        self.output_language = Some(language.into());
        self
    }

    /// Convenience constructor for the default llama.cpp backend.
    /// Feature-gated on `llama-cpp` (default-on).
    #[cfg(feature = "llama-cpp")]
    pub fn from_gguf_path(
        gguf_path: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        let backend = LlamaCppGenerateBackend::from_gguf_path(gguf_path)?;
        Ok(Self::new(Box::new(backend)))
    }
}

impl Cognition for LlamaCppGenerateAdapter {
    fn generate(&self, req: GenerateRequest) -> Result<Value> {
        if req.output != "text" {
            return Err(CapabilityError::InputMismatch(format!(
                "generate: this adapter only produces text output; \
                 got requested output modality {:?}",
                req.output
            )));
        }

        let prompt = pick_prompt(&req.context)?;
        let options = parse_backend_options(&req.options.parameters)?;

        let text = self
            .backend
            .run(prompt, options)
            .map_err(CapabilityError::Runtime)?;

        Ok(Value::Text(Text {
            content: text,
            language: self.output_language.clone(),
        }))
    }

    fn generate_stream(
        &self,
        req: GenerateRequest,
    ) -> Result<Box<dyn cognition_capability_api::stream::Stream + Send>> {
        // Phase 5c intra-stage streaming.  The current backend
        // trait produces a completed batch — so this
        // implementation runs generate to completion and emits
        // the text as a single Partial event followed by a
        // Final event with the buffered NamedOutputs.  When the
        // ggml backend gains a token-stream API, the executor
        // side of this stays unchanged and only the emit loop
        // here becomes lazy.
        use cognition_capability_api::{
            invoke::{NamedOutputs, NamedValue},
            stream::OutputEvent,
        };

        if req.output != "text" {
            return Err(CapabilityError::InputMismatch(format!(
                "generate_stream: this adapter only produces text output; \
                 got requested output modality {:?}",
                req.output
            )));
        }
        let prompt = pick_prompt(&req.context)?;
        let options = parse_backend_options(&req.options.parameters)?;
        let text = self
            .backend
            .run(prompt, options)
            .map_err(CapabilityError::Runtime)?;
        let language = self.output_language.clone();

        let partial = OutputEvent::Partial(serde_json::json!({ "text": text.clone() }));
        let final_output = OutputEvent::Final(NamedOutputs::from(vec![NamedValue {
            name: "output".into(),
            value: Value::Text(Text {
                content: text,
                language,
            }),
        }]));

        Ok(Box::new(BufferedGenerateStream {
            events: vec![partial, final_output].into_iter(),
        }))
    }
}

struct BufferedGenerateStream {
    events: std::vec::IntoIter<cognition_capability_api::stream::OutputEvent>,
}

impl cognition_capability_api::stream::Stream for BufferedGenerateStream {
    fn next(&mut self) -> Option<Result<cognition_capability_api::stream::OutputEvent>> {
        self.events.next().map(Ok)
    }
}

fn pick_prompt(context: &[NamedValue]) -> Result<String> {
    // Prefer the canonical "prompt" slot; fall through to the
    // first Text-shaped entry when no such slot exists.
    let text = context
        .iter()
        .find(|nv| nv.name == "prompt")
        .and_then(|nv| match &nv.value {
            Value::Text(t) => Some(t.content.clone()),
            _ => None,
        })
        .or_else(|| {
            context.iter().find_map(|nv| match &nv.value {
                Value::Text(t) => Some(t.content.clone()),
                _ => None,
            })
        });
    text.ok_or_else(|| {
        CapabilityError::InputMismatch(
            "generate: no Value::Text entry in request.context; \
             this adapter requires either a slot named \"prompt\" \
             or at least one Text-shaped context entry"
                .into(),
        )
    })
}

fn parse_backend_options(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<BackendOptions> {
    use cognition_capability_adapter_core::{
        parse_optional_f32, parse_optional_string_list, parse_optional_u32,
        parse_optional_u64,
    };
    Ok(BackendOptions {
        max_tokens: parse_optional_u32(params, "max-tokens")?,
        temperature: parse_optional_f32(params, "temperature")?,
        top_p: parse_optional_f32(params, "top-p")?,
        top_k: parse_optional_u32(params, "top-k")?,
        seed: parse_optional_u64(params, "seed")?,
        stop: parse_optional_string_list(params, "stop")?,
    })
}

// ── llama.cpp-backed GenerateBackend ─────────────────────────

/// Default backend — dispatches through
/// [`cognition_ggml_adapter::LlamaCppBackend`].  Loads the GGUF
/// once at construction; each [`GenerateBackend::run`] call opens
/// a fresh session (llama.cpp session init is cheap; each `run`
/// stays stateless w.r.t. adapter state).
///
/// Feature-gated on `llama-cpp` (default-on).
#[cfg(feature = "llama-cpp")]
pub struct LlamaCppGenerateBackend {
    backend: cognition_ggml_adapter::LlamaCppBackend,
    model: cognition_ggml_adapter::LlamaCppModelHandle,
}

#[cfg(feature = "llama-cpp")]
impl LlamaCppGenerateBackend {
    /// Load a GGUF file from disk.  Expensive — reads + parses
    /// the whole file + hands weights to llama.cpp.  Reuse the
    /// returned backend across many [`GenerateBackend::run`]
    /// calls.
    pub fn from_gguf_path(
        gguf_path: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        use cognition_ggml_adapter::{gguf::GgufHeader, Backend};
        use cognition_llm::LoadOptions;

        let bytes = std::fs::read(&gguf_path)
            .map_err(|e| format!("read {}: {e}", gguf_path.display()))?;
        let header = GgufHeader::parse(&bytes).map_err(|e| format!("gguf header: {e}"))?;
        let backend = cognition_ggml_adapter::LlamaCppBackend::new()
            .map_err(|e| format!("llama.cpp backend init: {e}"))?;
        let model = backend
            .load(&header, &bytes, &LoadOptions::default())
            .map_err(|e| format!("model load: {e}"))?;
        Ok(Self { backend, model })
    }
}

#[cfg(feature = "llama-cpp")]
impl GenerateBackend for LlamaCppGenerateBackend {
    fn run(
        &self,
        prompt: String,
        options: BackendOptions,
    ) -> core::result::Result<String, String> {
        use cognition_ggml_adapter::{Backend, SessionOpenOptions};
        use cognition_llm::{GenerationEvent, GenerationOptions};

        let mut session = self
            .backend
            .open_session(&self.model, &SessionOpenOptions::default())
            .map_err(|e| format!("open_session: {e}"))?;

        let gen_opts = GenerationOptions {
            max_output_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            seed: options.seed,
            stop: options.stop,
            ..GenerationOptions::default()
        };

        let batch = self
            .backend
            .generate(&mut session, &prompt, &gen_opts)
            .map_err(|e| format!("generate: {e}"))?;

        let mut buf: Vec<u8> = Vec::with_capacity(256);
        for event in batch.events {
            match event {
                GenerationEvent::Token(t) => buf.extend_from_slice(&t.piece),
                GenerationEvent::Text(t) => buf.extend_from_slice(t.text.as_bytes()),
                _ => {}
            }
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::{InvocationOptions, NamedValue},
        request::{ClassifyRequest, GenerateRequest},
        value::{Buffer, Image, PixelFormat, ColorSpace, Text},
    };

    #[derive(Debug, Clone)]
    struct FixedCall {
        prompt: String,
        options: BackendOptions,
    }

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<FixedCall>>>;

    struct FixedBackend {
        response: String,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(response: impl Into<String>) -> (Self, CallLog) {
            let log: CallLog = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    response: response.into(),
                    last_call: log.clone(),
                },
                log,
            )
        }

        fn responding(response: impl Into<String>) -> Self {
            Self::new(response).0
        }
    }

    impl GenerateBackend for FixedBackend {
        fn run(
            &self,
            prompt: String,
            options: BackendOptions,
        ) -> core::result::Result<String, String> {
            *self.last_call.lock().unwrap() = Some(FixedCall {
                prompt,
                options: options.clone(),
            });
            let _ = options; // moved into Option above
            Ok(self.response.clone())
        }
    }

    fn prompt_req(prompt: &str) -> GenerateRequest {
        GenerateRequest {
            context: vec![NamedValue {
                name: "prompt".into(),
                value: Value::Text(Text {
                    content: prompt.into(),
                    language: None,
                }),
            }],
            output: "text".into(),
            model: None,
            options: InvocationOptions::default(),
        }
    }

    #[test]
    fn generate_returns_value_text_with_backend_response() {
        let adapter =
            LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("hello world!")));
        let out = adapter.generate(prompt_req("say hi")).unwrap();
        match out {
            Value::Text(t) => {
                assert_eq!(t.content, "hello world!");
                assert_eq!(t.language, None);
            }
            other => panic!("expected Value::Text, got {other:?}"),
        }
    }

    #[test]
    fn generate_stamps_output_language_when_configured() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("hola")))
            .with_output_language("es");
        let out = adapter.generate(prompt_req("say hi in Spanish")).unwrap();
        match out {
            Value::Text(t) => {
                assert_eq!(t.language.as_deref(), Some("es"));
            }
            other => panic!("expected Value::Text, got {other:?}"),
        }
    }

    #[test]
    fn generate_finds_prompt_slot_when_present() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = LlamaCppGenerateAdapter::new(Box::new(backend));
        let mut req = prompt_req("target prompt");
        // Prepend a spurious Text-shaped entry; adapter should
        // still pick the one named "prompt".
        req.context.insert(
            0,
            NamedValue {
                name: "irrelevant".into(),
                value: Value::Text(Text {
                    content: "distractor".into(),
                    language: None,
                }),
            },
        );
        adapter.generate(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.prompt, "target prompt");
    }

    #[test]
    fn generate_falls_back_to_first_text_when_no_prompt_slot() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = LlamaCppGenerateAdapter::new(Box::new(backend));
        let req = GenerateRequest {
            context: vec![NamedValue {
                name: "system".into(),
                value: Value::Text(Text {
                    content: "you are helpful".into(),
                    language: None,
                }),
            }],
            output: "text".into(),
            model: None,
            options: InvocationOptions::default(),
        };
        adapter.generate(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.prompt, "you are helpful");
    }

    #[test]
    fn generate_reads_generation_options() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = LlamaCppGenerateAdapter::new(Box::new(backend));
        let mut req = prompt_req("test");
        req.options = req
            .options
            .with_param("temperature", serde_json::Value::from(0.7))
            .with_param("top-p", serde_json::Value::from(0.9))
            .with_param("top-k", serde_json::Value::from(40))
            .with_param("max-tokens", serde_json::Value::from(128))
            .with_param("seed", serde_json::Value::from(42));
        req.options = req.options.with_param(
            "stop",
            serde_json::Value::Array(vec![
                serde_json::Value::String("\n\n".into()),
                serde_json::Value::String("END".into()),
            ]),
        );
        adapter.generate(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.temperature, Some(0.7_f32));
        assert_eq!(call.options.top_p, Some(0.9_f32));
        assert_eq!(call.options.top_k, Some(40));
        assert_eq!(call.options.max_tokens, Some(128));
        assert_eq!(call.options.seed, Some(42));
        assert_eq!(call.options.stop, vec!["\n\n".to_string(), "END".to_string()]);
    }

    #[test]
    fn generate_rejects_non_text_output_modality() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let mut req = prompt_req("test");
        req.output = "image".into();
        let err = adapter.generate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_rejects_missing_text_prompt() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let req = GenerateRequest {
            context: vec![NamedValue {
                name: "image".into(),
                value: Value::Image(Image {
                    data: Buffer::from_vec(vec![0u8; 12]),
                    format: PixelFormat::Rgb8,
                    width: 2,
                    height: 2,
                    channels: 3,
                    color_space: ColorSpace::SRgb,
                }),
            }],
            output: "text".into(),
            model: None,
            options: InvocationOptions::default(),
        };
        let err = adapter.generate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_rejects_bad_temperature_type() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let mut req = prompt_req("test");
        req.options = req
            .options
            .with_param("temperature", serde_json::Value::String("hot".into()));
        let err = adapter.generate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_rejects_bad_max_tokens_type() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let mut req = prompt_req("test");
        req.options = req
            .options
            .with_param("max-tokens", serde_json::Value::from(-1));
        let err = adapter.generate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_rejects_bad_stop_list_type() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let mut req = prompt_req("test");
        req.options = req
            .options
            .with_param("stop", serde_json::Value::from(1));
        let err = adapter.generate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl GenerateBackend for FailingBackend {
            fn run(
                &self,
                _prompt: String,
                _options: BackendOptions,
            ) -> core::result::Result<String, String> {
                Err("simulated failure".into())
            }
        }
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FailingBackend));
        let err = adapter.generate(prompt_req("hi")).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated failure"), "got {msg}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let err = adapter
            .classify(ClassifyRequest {
                input: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }

    #[test]
    fn generate_stream_yields_partial_then_final() {
        use cognition_capability_api::stream::OutputEvent;
        let adapter =
            LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("hello stream")));
        let mut stream = adapter.generate_stream(prompt_req("say hi")).unwrap();
        let e1 = stream.next().unwrap().unwrap();
        match e1 {
            OutputEvent::Partial(j) => assert_eq!(j["text"], serde_json::Value::from("hello stream")),
            other => panic!("expected Partial, got {other:?}"),
        }
        let e2 = stream.next().unwrap().unwrap();
        match e2 {
            OutputEvent::Final(named) => {
                let entries = named.as_slice();
                assert_eq!(entries.len(), 1);
                match &entries[0].value {
                    Value::Text(t) => assert_eq!(t.content, "hello stream"),
                    other => panic!("got {other:?}"),
                }
            }
            other => panic!("expected Final, got {other:?}"),
        }
        assert!(stream.next().is_none());
    }

    #[test]
    fn generate_stream_rejects_non_text_output() {
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FixedBackend::responding("x")));
        let mut req = prompt_req("hi");
        req.output = "image".into();
        match adapter.generate_stream(req) {
            Err(CapabilityError::InputMismatch(_)) => {}
            Err(other) => panic!("expected InputMismatch, got {other:?}"),
            Ok(_) => panic!("expected error, got a stream"),
        }
    }

    #[test]
    fn generate_stream_propagates_backend_error() {
        struct FailingBackend;
        impl GenerateBackend for FailingBackend {
            fn run(
                &self,
                _prompt: String,
                _options: BackendOptions,
            ) -> core::result::Result<String, String> {
                Err("boom".into())
            }
        }
        let adapter = LlamaCppGenerateAdapter::new(Box::new(FailingBackend));
        match adapter.generate_stream(prompt_req("hi")) {
            Err(CapabilityError::Runtime(_)) => {}
            Err(other) => panic!("expected Runtime, got {other:?}"),
            Ok(_) => panic!("expected error, got a stream"),
        }
    }
}
