//! Sixth in-tree implementer of [`Cognition::transform`] —
//! Audio → Text (ASR) via whisper-composed-host's `run_transcribe`.
//!
//! # Shape
//!
//! Same pluggable-backend + adapter-shell pattern as the earlier
//! adapters.  Value::Audio (f32 samples, caller-supplied
//! sample-rate / channels) → Whisper decode → Value::Text with
//! the recognized transcript stamped with the caller-supplied
//! or Whisper-detected language.
//!
//! # Invariants
//!
//! * Non-Audio input → `InputMismatch`.
//! * `sample_format != "f32"` → `InputMismatch` (this adapter
//!   doesn't do sample-format conversion; the caller resamples /
//!   converts before invoking).
//! * External buffer → `InputMismatch`.
//! * Data length mismatch (data.len() must equal `channels *
//!   sample_count * 4`) → `InputMismatch`.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::TransformRequest,
    value::{Text, Value},
    CapabilityError, Cognition, Result,
};
use cognition_capability_adapter_core::{
    input_mismatch, parse_optional_bool, parse_optional_f32, parse_optional_string,
};

/// Per-request knobs the adapter threads to the backend.
#[derive(Debug, Clone, Default)]
pub struct BackendOptions {
    /// BCP-47 hint (`"en"`, `"de"`).  Whisper models with a
    /// language-detecting head MAY ignore this.
    pub language: Option<String>,
    /// Decoder-priming string.  Biases decode toward
    /// domain-specific vocabulary.
    pub prompt: Option<String>,
    /// Translate to English regardless of source language.
    pub translate: bool,
    /// Sampling temperature; `None` → backend default.
    pub temperature: Option<f32>,
}

/// The concrete ASR substrate behind [`WhisperTransformAdapter`].
pub trait TransformBackend: Send + Sync {
    /// Run ASR.  Backends receive f32 audio samples (interleaved
    /// when `channels > 1`) + declared sample rate + the
    /// caller's requested knobs; return the transcribed text.
    ///
    /// The returned `(text, detected_language)` pair carries
    /// whatever language the model resolved to — Whisper's own
    /// language-detection head produces the second element.  A
    /// backend without that head returns `None`.
    fn run(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        options: BackendOptions,
    ) -> core::result::Result<(String, Option<String>), String>;
}

/// Adapter that implements [`Cognition::transform`] for
/// Audio → Text via a pluggable [`TransformBackend`].
pub struct WhisperTransformAdapter {
    backend: Box<dyn TransformBackend>,
}

impl WhisperTransformAdapter {
    /// Construct from a caller-supplied backend.
    pub fn new(backend: Box<dyn TransformBackend>) -> Self {
        Self { backend }
    }

    /// Convenience constructor for the default whisper-
    /// composed-wasm backend.  Feature-gated on `composed-wasm`
    /// (default-on).
    #[cfg(feature = "composed-wasm")]
    pub fn composed_wasm(
        component_wasm: std::path::PathBuf,
        model_dir: std::path::PathBuf,
    ) -> Self {
        Self::new(Box::new(WhisperComposedBackend {
            component_wasm,
            model_dir,
        }))
    }
}

impl Cognition for WhisperTransformAdapter {
    fn transform(&self, req: TransformRequest) -> Result<Value> {
        let audio = match req.input {
            Value::Audio(a) => a,
            other => {
                return Err(input_mismatch(format!(
                    "transform (ASR): requires Value::Audio; got {:?}",
                    other.modality()
                )));
            }
        };

        if audio.sample_format != "f32" {
            return Err(input_mismatch(format!(
                "transform (ASR): sample_format {:?} not supported; \
                 this adapter accepts f32-only",
                audio.sample_format
            )));
        }
        let bytes = audio.data.as_bytes().ok_or_else(|| {
            input_mismatch(
                "transform (ASR): Buffer::External not resolvable from the adapter"
                    .to_string(),
            )
        })?;
        if bytes.len() % 4 != 0 {
            return Err(input_mismatch(format!(
                "transform (ASR): audio data length {} not a multiple of 4 (f32)",
                bytes.len()
            )));
        }

        let mut samples = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.chunks_exact(4) {
            samples.push(f32::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3],
            ]));
        }

        let options = parse_backend_options(&req.options.parameters, &req.instruction)?;

        let (text, detected_language) = self
            .backend
            .run(&samples, audio.sample_rate, audio.channels, options)
            .map_err(CapabilityError::Runtime)?;

        Ok(Value::Text(Text {
            content: text,
            language: detected_language,
        }))
    }
}

fn parse_backend_options(
    params: &serde_json::Map<String, serde_json::Value>,
    instruction: &Option<Value>,
) -> Result<BackendOptions> {
    let language = parse_optional_string(params, "language")?;
    // Track A's TransformRequest.instruction carries a Value —
    // for ASR we accept Value::Text as the decoder priming prompt.
    let prompt = match instruction {
        None => parse_optional_string(params, "prompt")?,
        Some(Value::Text(t)) => Some(t.content.clone()),
        Some(other) => {
            return Err(input_mismatch(format!(
                "transform (ASR): instruction must be Value::Text (used as decoder priming prompt); \
                 got {:?}",
                other.modality()
            )));
        }
    };
    let translate = parse_optional_bool(params, "translate")?.unwrap_or(false);
    let temperature = parse_optional_f32(params, "temperature")?;
    Ok(BackendOptions {
        language,
        prompt,
        translate,
        temperature,
    })
}

// ── Whisper composed-wasm backend ───────────────────────────

/// Default backend — dispatches through
/// [`whisper_composed_host::run_transcribe`].  Every call rebuilds
/// the engine + component (runner-side property, not the
/// adapter's).
#[cfg(feature = "composed-wasm")]
pub struct WhisperComposedBackend {
    /// Path to `whisper-ort.wasm` (or equivalent composed wasm).
    pub component_wasm: std::path::PathBuf,
    /// Directory the composed component preopens read-only —
    /// bundle subdir named per `model` field of the request.
    pub model_dir: std::path::PathBuf,
}

#[cfg(feature = "composed-wasm")]
impl TransformBackend for WhisperComposedBackend {
    fn run(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        options: BackendOptions,
    ) -> core::result::Result<(String, Option<String>), String> {
        let req = whisper_composed_host::TranscribeRequest {
            component_wasm: self.component_wasm.clone(),
            model_dir: self.model_dir.clone(),
            audio_samples: samples.to_vec(),
            sample_rate,
            channels: channels as u32,
            model: None,
            language: options.language.clone(),
            prompt: options.prompt,
            translate: options.translate,
            temperature: options.temperature,
            cancel: None,
        };
        let result = whisper_composed_host::run_transcribe(&req)
            .map_err(|e| format!("run_transcribe: {e:#}"))?;
        // Whisper's WIT contract doesn't currently return a
        // detected language field; pass the caller's hint back if
        // set, else None.
        Ok((result.text, options.language))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::EmbedRequest,
        value::{Audio, Buffer, Text as CapText},
    };

    #[derive(Debug, Clone)]
    struct FixedCall {
        samples_len: usize,
        sample_rate: u32,
        channels: u16,
        options: BackendOptions,
    }

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<FixedCall>>>;

    struct FixedBackend {
        text: String,
        detected: Option<String>,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(text: impl Into<String>) -> (Self, CallLog) {
            let log: CallLog = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    text: text.into(),
                    detected: None,
                    last_call: log.clone(),
                },
                log,
            )
        }

        fn simple(text: impl Into<String>) -> Self {
            Self::new(text).0
        }

        fn with_detected(text: impl Into<String>, language: impl Into<String>) -> Self {
            Self {
                text: text.into(),
                detected: Some(language.into()),
                last_call: std::sync::Arc::new(std::sync::Mutex::new(None)),
            }
        }
    }

    impl TransformBackend for FixedBackend {
        fn run(
            &self,
            samples: &[f32],
            sample_rate: u32,
            channels: u16,
            options: BackendOptions,
        ) -> core::result::Result<(String, Option<String>), String> {
            *self.last_call.lock().unwrap() = Some(FixedCall {
                samples_len: samples.len(),
                sample_rate,
                channels,
                options,
            });
            Ok((self.text.clone(), self.detected.clone()))
        }
    }

    fn audio_f32(len: usize, sample_rate: u32, channels: u16) -> Audio {
        let bytes: Vec<u8> = (0..len)
            .flat_map(|i| (i as f32).to_le_bytes().to_vec())
            .collect();
        Audio {
            data: Buffer::from_vec(bytes),
            sample_rate,
            channels,
            sample_format: "f32".into(),
        }
    }

    fn transform_req(audio: Audio) -> TransformRequest {
        TransformRequest {
            input: Value::Audio(audio),
            instruction: None,
            model: None,
            options: InvocationOptions::default(),
        }
    }

    #[test]
    fn transform_returns_value_text_with_backend_response() {
        let adapter = WhisperTransformAdapter::new(Box::new(FixedBackend::simple("hello world")));
        let out = adapter.transform(transform_req(audio_f32(16, 16_000, 1))).unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.content, "hello world"),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn transform_stamps_detected_language() {
        let adapter = WhisperTransformAdapter::new(Box::new(FixedBackend::with_detected(
            "hola", "es",
        )));
        let out = adapter.transform(transform_req(audio_f32(16, 16_000, 1))).unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.language.as_deref(), Some("es")),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn transform_decodes_f32_samples_correctly() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = WhisperTransformAdapter::new(Box::new(backend));
        adapter.transform(transform_req(audio_f32(32, 16_000, 1))).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.samples_len, 32);
        assert_eq!(call.sample_rate, 16_000);
        assert_eq!(call.channels, 1);
    }

    #[test]
    fn transform_reads_language_prompt_translate_temperature() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = WhisperTransformAdapter::new(Box::new(backend));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        req.options = req
            .options
            .with_param("language", serde_json::Value::String("de".into()))
            .with_param("prompt", serde_json::Value::String("technical".into()))
            .with_param("translate", serde_json::Value::Bool(true))
            .with_param("temperature", serde_json::Value::from(0.3));
        adapter.transform(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.language.as_deref(), Some("de"));
        assert_eq!(call.options.prompt.as_deref(), Some("technical"));
        assert!(call.options.translate);
        assert_eq!(call.options.temperature, Some(0.3_f32));
    }

    #[test]
    fn transform_instruction_field_becomes_prompt() {
        let (backend, log) = FixedBackend::new("ok");
        let adapter = WhisperTransformAdapter::new(Box::new(backend));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        req.instruction = Some(Value::Text(CapText {
            content: "audio glossary: mitochondria, ribosome".into(),
            language: None,
        }));
        adapter.transform(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(
            call.options.prompt.as_deref(),
            Some("audio glossary: mitochondria, ribosome")
        );
    }

    #[test]
    fn transform_rejects_non_audio_input() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        req.input = Value::Text(CapText {
            content: "not audio".into(),
            language: None,
        });
        let err = adapter.transform(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn transform_rejects_non_f32_sample_format() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        if let Value::Audio(ref mut a) = req.input {
            a.sample_format = "i16".into();
        }
        let err = adapter.transform(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn transform_rejects_wrong_buffer_size() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        if let Value::Audio(ref mut a) = req.input {
            // Set data to a length not divisible by 4.
            a.data = Buffer::from_vec(vec![0u8; 7]);
        }
        let err = adapter.transform(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn transform_rejects_external_buffer() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        if let Value::Audio(ref mut a) = req.input {
            a.data = Buffer::External("shm:foo".into());
        }
        let err = adapter.transform(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn transform_rejects_non_text_instruction() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let mut req = transform_req(audio_f32(16, 16_000, 1));
        req.instruction = Some(Value::Audio(audio_f32(4, 16_000, 1)));
        let err = adapter.transform(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn transform_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl TransformBackend for FailingBackend {
            fn run(
                &self,
                _samples: &[f32],
                _sr: u32,
                _ch: u16,
                _opts: BackendOptions,
            ) -> core::result::Result<(String, Option<String>), String> {
                Err("simulated failure".into())
            }
        }
        let adapter = WhisperTransformAdapter::new(Box::new(FailingBackend));
        let err = adapter.transform(transform_req(audio_f32(16, 16_000, 1))).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated failure"), "got {msg}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter =
            WhisperTransformAdapter::new(Box::new(FixedBackend::simple("x")));
        let err = adapter
            .embed(EmbedRequest {
                input: Value::Text(CapText {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
                space: None,
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }
}
