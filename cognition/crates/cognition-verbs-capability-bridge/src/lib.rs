//! Bridge from Track A verb backends to the
//! [`cognition_capability_api::Cognition`] trait.
//!
//! # First step of Track A retirement
//!
//! Track A verbs (`cognition::embed()`, `cognition::classify()`, ...)
//! each take a caller-supplied backend implementing a per-verb
//! trait.  The capability-API adapter crates each implement
//! [`cognition_capability_api::Cognition`] — a different, richer
//! trait.
//!
//! [`CognitionEmbedder`] wraps any `Cognition` impl and adapts it
//! to Track A's `Embedder` trait.  Concrete migration path:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use cognition_verbs_capability_bridge::CognitionEmbedder;
//! # async fn run(adapter: Arc<dyn cognition_capability_api::Cognition + Send + Sync>) {
//! let bridge = Arc::new(CognitionEmbedder::new(adapter));
//! let _ = cognition::embed()
//!     .backend(bridge)
//!     // .text(...)
//!     // .model("teg:model/...")
//!     // .run().await
//!     ;
//! # }
//! ```
//!
//! Adapters shipped as of 2026-09-26:
//! `cognition-capability-adapter-embed-composed`,
//! `cognition-capability-adapter-embed-llama-cpp`, and any
//! future third-party `Cognition` impl.  All plug into
//! [`CognitionEmbedder`] identically.
//!
//! # Behavior
//!
//! * Track A's `Embedder::embed(&Text, model, normalize)` is
//!   flattened into a
//!   [`cognition_capability_api::request::EmbedRequest`] with
//!   `input = Value::Text`, `model = Some(model)`, and (when
//!   `normalize` is true) an `options.parameters["normalize"]`
//!   flag the underlying adapter may consume.  The bridge does
//!   NOT enforce normalization itself — that stays a property
//!   of the adapter's declared [`cognition_capability_api::result::EmbeddingSpace`].
//! * The returned `Embedding.vector: Tensor` is decoded as
//!   little-endian f32 back into Track A's `values: Vec<f32>`,
//!   with the tensor dtype checked (rejects non-f32 outputs).
//! * The `Embedding.space.model` field is copied into Track A's
//!   `Embedding.model` so downstream cosine-comparison callers
//!   still see the model coordinate.  Track A callers who
//!   compare embeddings by exact model string continue to work.
//!
//! # Not covered by this first crate
//!
//! * Full CapabilityResolver dispatch — the shipped `Registry`
//!   holds `ModelDescriptor`s but no `dyn Cognition` mapping.
//!   Wrapping a single caller-supplied adapter is the pattern
//!   this crate ships; resolver-driven dispatch is a follow-on
//!   that needs a Registry-→-implementer map first.
//! * Bridges for `Classifier`, `Detector`, and the generation
//!   verb — same shape as `CognitionEmbedder`, added when the
//!   corresponding Cognition adapter crates get callers.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::sync::Arc;

use async_trait::async_trait;
use cognition::{Embedder, HandTracker, ImageClassifier, LandmarkStream, ObjectDetector};
use cognition::error::CognitionError;
use cognition_audio::{
    SpeechRecognizer, TranscriptionOptions, TranscriptionResponse,
};
use cognition_capability_api::{
    invoke::InvocationOptions,
    request::{ClassifyRequest, DetectRequest, EmbedRequest, TrackRequest, TransformRequest},
    result::Region,
    value::{
        Audio as CapAudio, Buffer, Image as CapImage, PixelFormat as CapPixelFormat,
        Text as CapText, Value,
    },
    Cognition,
};
use cognition_text_types::{Embedding as TrackAEmbedding, Text as TrackAText};
use cognition_vision::{
    BoundingBox as TrackABoundingBox, Classification as TrackAClassification,
    ClassificationList as TrackAClassificationList, Detection as TrackADetection,
    DetectionList as TrackADetectionList, Image as TrackAImage, Landmark as TrackALandmark,
    LandmarkList as TrackALandmarkList, PixelFormat as TrackAPixelFormat,
};

/// Wraps any `Arc<dyn Cognition + Send + Sync>` as a Track A
/// [`Embedder`].
#[derive(Clone)]
pub struct CognitionEmbedder {
    inner: Arc<dyn Cognition + Send + Sync>,
}

impl CognitionEmbedder {
    /// Wrap a `Cognition` implementer as a Track A `Embedder`.
    pub fn new(inner: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for CognitionEmbedder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionEmbedder")
            .field("inner", &"<dyn Cognition>")
            .finish()
    }
}

impl Embedder for CognitionEmbedder {
    fn embed(
        &self,
        text: &TrackAText,
        model: &str,
        normalize: bool,
    ) -> core::result::Result<TrackAEmbedding, String> {
        let mut options = InvocationOptions::default();
        if normalize {
            options
                .parameters
                .insert("normalize".to_string(), serde_json::Value::Bool(true));
        }
        let request = EmbedRequest {
            input: Value::Text(CapText {
                content: text.content.clone(),
                language: if text.language.is_empty() {
                    None
                } else {
                    Some(text.language.clone())
                },
            }),
            model: Some(model.to_string()),
            options,
            space: None,
        };
        let embedding = self.inner.embed(request).map_err(|e| e.to_string())?;

        if embedding.vector.dtype != "f32" {
            return Err(format!(
                "CognitionEmbedder: adapter returned vector with dtype {:?}; \
                 Track A Embedding.values requires f32",
                embedding.vector.dtype
            ));
        }
        let bytes = embedding
            .vector
            .data
            .as_bytes()
            .ok_or_else(|| "CognitionEmbedder: adapter returned an External buffer".to_string())?;
        if bytes.len() % 4 != 0 {
            return Err(format!(
                "CognitionEmbedder: vector byte length {} is not a multiple of 4 (f32)",
                bytes.len()
            ));
        }
        let mut values = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.chunks_exact(4) {
            values.push(f32::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3],
            ]));
        }
        Ok(TrackAEmbedding {
            values,
            model: embedding.space.model,
        })
    }
}

// ── Image conversion (Track A → capability-api) ───────────

/// Convert a Track A `cognition_vision::Image` into a
/// `cognition_capability_api::value::Image`.  All Track A pixel
/// formats have direct capability-api equivalents.
fn to_cap_image(image: &TrackAImage) -> CapImage {
    // Track A's PixelFormat is #[non_exhaustive]; a `_` arm keeps
    // us building when new formats land upstream (they'll fall
    // through as Rgb8 by convention — the safest default for a
    // 3-channel row-major buffer).
    let format = match image.format {
        TrackAPixelFormat::Rgb8 => CapPixelFormat::Rgb8,
        TrackAPixelFormat::Rgba8 => CapPixelFormat::Rgba8,
        TrackAPixelFormat::Bgr8 => CapPixelFormat::Bgr8,
        TrackAPixelFormat::Gray8 => CapPixelFormat::Gray8,
        TrackAPixelFormat::Gray16 => CapPixelFormat::Gray16,
        _ => CapPixelFormat::Rgb8,
    };
    let channels = match image.format {
        TrackAPixelFormat::Rgb8 | TrackAPixelFormat::Bgr8 => 3,
        TrackAPixelFormat::Rgba8 => 4,
        TrackAPixelFormat::Gray8 | TrackAPixelFormat::Gray16 => 1,
        _ => 3,
    };
    CapImage {
        data: Buffer::from_vec(image.data.clone()),
        format,
        width: image.width,
        height: image.height,
        channels,
        color_space: cognition_capability_api::value::ColorSpace::SRgb,
    }
}

// ── ImageClassifier bridge ────────────────────────────────

/// Wraps any `Arc<dyn Cognition + Send + Sync>` as a Track A
/// [`ImageClassifier`].
#[derive(Clone)]
pub struct CognitionImageClassifier {
    inner: Arc<dyn Cognition + Send + Sync>,
}

impl CognitionImageClassifier {
    /// Wrap a `Cognition` implementer as a Track A
    /// `ImageClassifier`.
    pub fn new(inner: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for CognitionImageClassifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionImageClassifier")
            .field("inner", &"<dyn Cognition>")
            .finish()
    }
}

impl ImageClassifier for CognitionImageClassifier {
    fn classify(
        &self,
        image: &TrackAImage,
        model: &str,
        top_k: u32,
        score_threshold: f32,
    ) -> core::result::Result<TrackAClassificationList, String> {
        let mut options = InvocationOptions::default();
        if top_k > 0 {
            options
                .parameters
                .insert("top-k".into(), serde_json::Value::from(top_k));
        }
        if score_threshold > 0.0 {
            options.parameters.insert(
                "score-threshold".into(),
                serde_json::Value::from(score_threshold as f64),
            );
        }
        let request = ClassifyRequest {
            input: Value::Image(to_cap_image(image)),
            model: Some(model.to_string()),
            options,
        };
        let result = self.inner.classify(request).map_err(|e| e.to_string())?;
        let classifications = result
            .predictions
            .into_iter()
            .filter(|p| p.score >= score_threshold)
            .enumerate()
            .map(|(idx, p)| TrackAClassification {
                class_id: idx as u32,
                label: p.label,
                score: p.score,
            })
            .collect();
        Ok(TrackAClassificationList { classifications })
    }
}

// ── ObjectDetector bridge ────────────────────────────────

/// Wraps any `Arc<dyn Cognition + Send + Sync>` as a Track A
/// [`ObjectDetector`].
#[derive(Clone)]
pub struct CognitionObjectDetector {
    inner: Arc<dyn Cognition + Send + Sync>,
}

impl CognitionObjectDetector {
    /// Wrap a `Cognition` implementer as a Track A
    /// `ObjectDetector`.
    pub fn new(inner: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for CognitionObjectDetector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionObjectDetector")
            .field("inner", &"<dyn Cognition>")
            .finish()
    }
}

impl ObjectDetector for CognitionObjectDetector {
    fn detect(
        &self,
        image: &TrackAImage,
        model: &str,
        score_threshold: f32,
        max_detections: u32,
    ) -> core::result::Result<TrackADetectionList, String> {
        let mut options = InvocationOptions::default();
        if score_threshold > 0.0 {
            options
                .parameters
                .insert("threshold".into(), serde_json::Value::from(score_threshold as f64));
        }
        if max_detections > 0 {
            options
                .parameters
                .insert("max-detections".into(), serde_json::Value::from(max_detections));
        }
        let request = DetectRequest {
            input: Value::Image(to_cap_image(image)),
            model: Some(model.to_string()),
            options,
        };
        let result = self.inner.detect(request).map_err(|e| e.to_string())?;
        let detections = result
            .objects
            .into_iter()
            .filter(|d| d.score >= score_threshold)
            .enumerate()
            .filter_map(|(idx, d)| match d.region {
                Region::Box2D(b) => Some(TrackADetection {
                    bbox: TrackABoundingBox {
                        x: b.x,
                        y: b.y,
                        width: b.width,
                        height: b.height,
                        confidence: d.score,
                    },
                    class_id: idx as u32,
                    label: d.label,
                    score: d.score,
                }),
                // Skip non-Box2D regions — Track A's DetectionList
                // only carries axis-aligned 2D boxes.  Callers
                // wanting NER / keypoints / time ranges use the
                // Cognition API directly.
                _ => None,
            })
            .collect();
        Ok(TrackADetectionList { detections })
    }
}

// ── Generate / chat bridge ──────────────────────────────

/// Configuration passed to [`CognitionChatSession::builder`].
#[derive(Debug, Clone, Default)]
pub struct ChatOptions {
    /// Hard cap on tokens per turn.  `None` uses the adapter's
    /// default.
    pub max_tokens: Option<u32>,
    /// Sampling temperature.
    pub temperature: Option<f32>,
    /// Top-p nucleus sampling threshold.
    pub top_p: Option<f32>,
    /// Deterministic seed.
    pub seed: Option<u64>,
    /// Optional stop-sequence strings.
    pub stop: Vec<String>,
}

/// Chat-role tag used when formatting the conversation history
/// into the prompt string handed to the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    /// System-instruction turn (prepended once at construction).
    System,
    /// User turn.
    User,
    /// Assistant turn.
    Assistant,
}

impl ChatRole {
    fn tag(self) -> &'static str {
        match self {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
        }
    }
}

/// Track A `ChatSession`-shaped facade over a `dyn Cognition +
/// Send + Sync`.
///
/// Bridges Track A's stateful chat verb
/// (`cognition::generate().session()` → `ChatSession`) to the
/// capability API's one-shot `Cognition::generate` by keeping the
/// conversation history on the bridge side and rebuilding the
/// full prompt string each turn.
///
/// # Prompt format
///
/// A conservative role-tagged text template — one line per turn:
///
/// ```text
/// [system] {system-prompt}
/// [user] {turn 1 user}
/// [assistant] {turn 1 reply}
/// [user] {turn 2 user}
/// [assistant]
/// ```
///
/// The trailing `[assistant]` prefix signals the model to
/// continue as the assistant.  Real chat models with their own
/// chat template (Llama-3, Mistral-Instruct, ChatML) will
/// perform better when the CALLER hands in an adapter that
/// applies the model-specific template — this bridge stays
/// engine-agnostic.  Callers plug their own [`ChatFormatter`]
/// via [`ChatBuilder::formatter`] to override.
pub struct CognitionChatSession {
    inner: Arc<dyn Cognition + Send + Sync>,
    model: String,
    system: Option<String>,
    history: Vec<(ChatRole, String)>,
    options: ChatOptions,
    formatter: Box<dyn ChatFormatter + Send + Sync>,
}

/// Formats the conversation history into a single prompt string.
pub trait ChatFormatter {
    /// Build the prompt string.  `system` is the system prompt
    /// (empty when unset); `turns` is the ordered (role, text)
    /// history including the just-appended user message.  The
    /// returned string is handed verbatim to
    /// `Cognition::generate` as the "prompt" slot content.
    fn format(&self, system: &str, turns: &[(ChatRole, String)]) -> String;
}

/// Default role-tagged formatter (see the module docs).  A
/// conservative fallback for models without a specific chat
/// template.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultChatFormatter;

impl ChatFormatter for DefaultChatFormatter {
    fn format(&self, system: &str, turns: &[(ChatRole, String)]) -> String {
        let mut out = String::new();
        if !system.is_empty() {
            out.push_str("[");
            out.push_str(ChatRole::System.tag());
            out.push_str("] ");
            out.push_str(system);
            out.push('\n');
        }
        for (role, text) in turns {
            out.push_str("[");
            out.push_str(role.tag());
            out.push_str("] ");
            out.push_str(text);
            out.push('\n');
        }
        // Signal to the model that the next turn is the assistant.
        out.push_str("[");
        out.push_str(ChatRole::Assistant.tag());
        out.push_str("] ");
        out
    }
}

/// Builder for [`CognitionChatSession`].
pub struct ChatBuilder {
    inner: Arc<dyn Cognition + Send + Sync>,
    model: String,
    system: Option<String>,
    options: ChatOptions,
    formatter: Box<dyn ChatFormatter + Send + Sync>,
}

impl std::fmt::Debug for ChatBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatBuilder")
            .field("model", &self.model)
            .field("system", &self.system)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl ChatBuilder {
    /// Set the system prompt.
    #[must_use]
    pub fn system(mut self, prompt: impl Into<String>) -> Self {
        self.system = Some(prompt.into());
        self
    }

    /// Set the sampling / capping options in one go.
    #[must_use]
    pub fn options(mut self, options: ChatOptions) -> Self {
        self.options = options;
        self
    }

    /// Plug a caller-supplied [`ChatFormatter`] — useful for
    /// wiring in a Llama-3 / Mistral / ChatML-specific template.
    #[must_use]
    pub fn formatter(mut self, formatter: Box<dyn ChatFormatter + Send + Sync>) -> Self {
        self.formatter = formatter;
        self
    }

    /// Build the session.
    pub fn build(self) -> CognitionChatSession {
        CognitionChatSession {
            inner: self.inner,
            model: self.model,
            system: self.system,
            history: Vec::new(),
            options: self.options,
            formatter: self.formatter,
        }
    }
}

impl CognitionChatSession {
    /// Start a new chat session against a Cognition adapter.
    pub fn builder(
        inner: Arc<dyn Cognition + Send + Sync>,
        model: impl Into<String>,
    ) -> ChatBuilder {
        ChatBuilder {
            inner,
            model: model.into(),
            system: None,
            options: ChatOptions::default(),
            formatter: Box::new(DefaultChatFormatter),
        }
    }

    /// Send the next user turn, receive the assistant reply
    /// (blocking generate).  Blocks the calling thread — Track A
    /// callers who need async should invoke this from a
    /// spawn_blocking task on their own side.
    pub fn user(
        &mut self,
        prompt: impl Into<String>,
    ) -> core::result::Result<String, String> {
        let prompt: String = prompt.into();
        self.history.push((ChatRole::User, prompt));

        let formatted = self
            .formatter
            .format(self.system.as_deref().unwrap_or(""), &self.history);

        let mut invocation = InvocationOptions::default();
        let params = &mut invocation.parameters;
        if let Some(n) = self.options.max_tokens {
            params.insert("max-tokens".into(), serde_json::Value::from(n));
        }
        if let Some(t) = self.options.temperature {
            params.insert("temperature".into(), serde_json::Value::from(t as f64));
        }
        if let Some(p) = self.options.top_p {
            params.insert("top-p".into(), serde_json::Value::from(p as f64));
        }
        if let Some(s) = self.options.seed {
            params.insert("seed".into(), serde_json::Value::from(s));
        }
        if !self.options.stop.is_empty() {
            params.insert(
                "stop".into(),
                serde_json::Value::Array(
                    self.options
                        .stop
                        .iter()
                        .map(|s| serde_json::Value::String(s.clone()))
                        .collect(),
                ),
            );
        }

        let request = cognition_capability_api::request::GenerateRequest {
            context: vec![cognition_capability_api::invoke::NamedValue {
                name: "prompt".into(),
                value: Value::Text(CapText {
                    content: formatted,
                    language: None,
                }),
            }],
            output: "text".into(),
            model: Some(self.model.clone()),
            options: invocation,
        };
        let reply = self
            .inner
            .generate(request)
            .map_err(|e| e.to_string())?;
        let text = match reply {
            Value::Text(t) => t.content,
            other => {
                return Err(format!(
                    "CognitionChatSession: adapter returned non-Text value ({:?})",
                    other.modality()
                ));
            }
        };
        self.history.push((ChatRole::Assistant, text.clone()));
        Ok(text)
    }

    /// Clear the conversation history — call between scenes /
    /// tests / conversations.  Preserves the system prompt.
    pub fn reset(&mut self) {
        self.history.clear();
    }

    /// The current turn count (user + assistant turns).
    pub fn history_len(&self) -> usize {
        self.history.len()
    }
}

impl std::fmt::Debug for CognitionChatSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionChatSession")
            .field("model", &self.model)
            .field("history_len", &self.history.len())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

// ── HandTracker bridge ──────────────────────────────────

/// Wraps any `Arc<dyn Cognition + Send + Sync>` (which
/// implements the `track()` method returning a `TrackSession`)
/// as a Track A [`HandTracker`].  Bridges the two shape
/// mismatches:
///
/// * Track A takes a batch of frames + returns a stream of
///   `LandmarkList`s.  This bridge collects frames upfront,
///   drives them through the `TrackSession` sequentially, and
///   returns a buffered stream — one `LandmarkList` per input
///   frame.
/// * Cognition's `TrackResult.tracks` is a
///   `Vec<DetectedObject>`; each object's `region` may be
///   `Region::Keypoints(Vec<Keypoint>)` (the natural shape for
///   hand landmarks).  The bridge takes the highest-score
///   object's keypoints per frame, converts to Track A's
///   `Landmark` shape (adding `visibility` from the object's
///   score), and emits a `LandmarkList`.  Frames with no
///   Keypoints-shaped region emit an empty `LandmarkList`.
///
/// Multi-hand output isn't fanned out — Track A's
/// `LandmarkStream` yields one `LandmarkList` per stream item,
/// and this bridge emits one per input frame regardless of
/// `max_hands`.  Callers wanting multi-hand fan-out use the
/// Cognition trait directly.
#[derive(Clone)]
pub struct CognitionHandTracker {
    inner: Arc<dyn Cognition + Send + Sync>,
}

impl CognitionHandTracker {
    /// Wrap a Cognition implementer as a Track A `HandTracker`.
    pub fn new(inner: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for CognitionHandTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionHandTracker")
            .field("inner", &"<dyn Cognition>")
            .finish()
    }
}

#[async_trait]
impl HandTracker for CognitionHandTracker {
    async fn track(
        &self,
        frames: Vec<TrackAImage>,
        model: &str,
        max_hands: u32,
        min_detection_score: f32,
    ) -> core::result::Result<LandmarkStream, String> {
        let model = if model.is_empty() { None } else { Some(model) };
        let mut session = self
            .inner
            .track(model)
            .map_err(|e| e.to_string())?;

        let mut results: Vec<core::result::Result<TrackALandmarkList, CognitionError>> =
            Vec::with_capacity(frames.len());
        for frame in frames {
            let mut options = InvocationOptions::default();
            if max_hands > 0 {
                options
                    .parameters
                    .insert("max-hands".into(), serde_json::Value::from(max_hands));
            }
            if min_detection_score > 0.0 {
                options.parameters.insert(
                    "min-detection-score".into(),
                    serde_json::Value::from(min_detection_score as f64),
                );
            }
            let req = TrackRequest {
                frame: Value::Image(to_cap_image(&frame)),
                options,
            };
            let out = match session.push(req) {
                Ok(result) => {
                    // Pick the highest-score DetectedObject whose
                    // region is Keypoints — that's the hand.
                    // Fallback: empty landmark list.
                    let picked = result
                        .tracks
                        .iter()
                        .filter(|o| matches!(o.region, Region::Keypoints(_)))
                        .max_by(|a, b| {
                            a.score
                                .partial_cmp(&b.score)
                                .unwrap_or(core::cmp::Ordering::Equal)
                        });
                    let list = match picked {
                        Some(obj) => match &obj.region {
                            Region::Keypoints(keypoints) => TrackALandmarkList {
                                landmarks: keypoints
                                    .iter()
                                    .map(|k| TrackALandmark {
                                        x: k.x,
                                        y: k.y,
                                        z: 0.0,
                                        visibility: k
                                            .visibility
                                            .map(|v| v as f32 / 2.0)
                                            .unwrap_or(obj.score),
                                    })
                                    .collect(),
                            },
                            _ => TrackALandmarkList::default(),
                        },
                        None => TrackALandmarkList::default(),
                    };
                    Ok(list)
                }
                Err(e) => Err(CognitionError::Custom(e.to_string())),
            };
            results.push(out);
        }

        // Reset the session before dropping so any per-video
        // state is cleaned up on the Cognition impl's side.
        session.reset();

        Ok(Box::pin(futures_util::stream::iter(results)))
    }
}

// ── SpeechRecognizer bridge ─────────────────────────────

/// Wraps any `Arc<dyn Cognition + Send + Sync>` as a Track A
/// [`SpeechRecognizer`].  Track A's transcribe verb passes
/// WAV-encoded bytes to the recognizer; the bridge decodes those
/// bytes to raw f32 samples, wraps them in a
/// [`TransformRequest`] with `Value::Audio`, and dispatches
/// through `Cognition::transform`.
///
/// # Supported WAV shapes
///
/// * 16-bit signed integer PCM (audio format 1, bits 16) —
///   converted to `f32` by dividing by `i16::MAX`.  This is what
///   [`cognition_audio::WavEncoder`] emits, so end-to-end
///   round-trip through the bridge works out of the box.
/// * 32-bit IEEE float LE (audio format 3, bits 32) — passed
///   through directly.
///
/// Non-WAV containers (mp3 / opus / flac / webm) surface an
/// error identifying the shape — callers with those formats
/// transcode to WAV or 16-kHz PCM via
/// `cognition-ffmpeg-encoder` before calling.
#[derive(Clone)]
pub struct CognitionSpeechRecognizer {
    inner: Arc<dyn Cognition + Send + Sync>,
}

impl CognitionSpeechRecognizer {
    /// Wrap a Cognition implementer as a Track A
    /// `SpeechRecognizer`.
    pub fn new(inner: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for CognitionSpeechRecognizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CognitionSpeechRecognizer")
            .field("inner", &"<dyn Cognition>")
            .finish()
    }
}

impl SpeechRecognizer for CognitionSpeechRecognizer {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> core::result::Result<TranscriptionResponse, String> {
        let decoded = decode_wav_to_f32(audio)?;

        let mut params = serde_json::Map::new();
        if let Some(lang) = &options.language {
            params.insert("language".into(), serde_json::Value::String(lang.clone()));
        }
        if let Some(prompt) = &options.prompt {
            params.insert("prompt".into(), serde_json::Value::String(prompt.clone()));
        }
        if let Some(temp) = options.temperature {
            params.insert(
                "temperature".into(),
                serde_json::Value::from(temp as f64),
            );
        }
        if options.translate {
            params.insert("translate".into(), serde_json::Value::Bool(true));
        }

        let mut invocation = InvocationOptions::default();
        invocation.parameters = params;

        // Pack samples as f32-LE bytes for the Value::Audio buffer.
        let mut sample_bytes = Vec::with_capacity(decoded.samples.len() * 4);
        for s in &decoded.samples {
            sample_bytes.extend_from_slice(&s.to_le_bytes());
        }

        let request = TransformRequest {
            input: Value::Audio(CapAudio {
                data: Buffer::from_vec(sample_bytes),
                sample_rate: decoded.sample_rate,
                channels: decoded.channels,
                sample_format: "f32".into(),
            }),
            instruction: None,
            model: if options.model.is_empty() {
                None
            } else {
                Some(options.model.clone())
            },
            options: invocation,
        };
        let value = self
            .inner
            .transform(request)
            .map_err(|e| e.to_string())?;
        let text = match value {
            Value::Text(t) => t.content,
            other => {
                return Err(format!(
                    "CognitionSpeechRecognizer: adapter returned non-Text value ({:?}); \
                     transform (ASR) must produce text",
                    other.modality()
                ));
            }
        };
        Ok(TranscriptionResponse { text })
    }
}

/// A decoded WAV: raw f32 samples + declared sample rate and
/// channel count.
struct DecodedWav {
    samples: Vec<f32>,
    sample_rate: u32,
    channels: u16,
}

/// Small hand-rolled WAV decoder — sufficient for the two
/// shapes the bridge accepts (16-bit PCM, 32-bit IEEE float LE).
/// Errors quote the offending byte position so callers can
/// diagnose truncated / non-WAV payloads.
fn decode_wav_to_f32(bytes: &[u8]) -> core::result::Result<DecodedWav, String> {
    if bytes.len() < 44 {
        return Err(format!(
            "WAV: expected at least 44 header bytes, got {}",
            bytes.len()
        ));
    }
    if &bytes[0..4] != b"RIFF" {
        return Err(format!(
            "WAV: expected 'RIFF' magic at byte 0, got {:?}",
            &bytes[0..4]
        ));
    }
    if &bytes[8..12] != b"WAVE" {
        return Err(format!(
            "WAV: expected 'WAVE' at byte 8, got {:?}",
            &bytes[8..12]
        ));
    }

    // Walk chunks starting at byte 12 looking for 'fmt ' and
    // 'data'.  Skip anything else (LIST info, JUNK, …).
    let mut cursor = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // (audio_format, channels, sample_rate, bits_per_sample)
    let mut data: Option<&[u8]> = None;
    while cursor + 8 <= bytes.len() {
        let chunk_id = &bytes[cursor..cursor + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        let body_start = cursor + 8;
        let body_end = body_start
            .checked_add(chunk_size)
            .ok_or_else(|| "WAV: chunk size overflow".to_string())?;
        if body_end > bytes.len() {
            return Err(format!(
                "WAV: chunk {} body extends past buffer ({body_end} > {})",
                String::from_utf8_lossy(chunk_id),
                bytes.len()
            ));
        }
        match chunk_id {
            b"fmt " => {
                if chunk_size < 16 {
                    return Err(format!(
                        "WAV: fmt chunk too small ({chunk_size} bytes)"
                    ));
                }
                let audio_format = u16::from_le_bytes([bytes[body_start], bytes[body_start + 1]]);
                let channels =
                    u16::from_le_bytes([bytes[body_start + 2], bytes[body_start + 3]]);
                let sample_rate = u32::from_le_bytes([
                    bytes[body_start + 4],
                    bytes[body_start + 5],
                    bytes[body_start + 6],
                    bytes[body_start + 7],
                ]);
                let bits_per_sample =
                    u16::from_le_bytes([bytes[body_start + 14], bytes[body_start + 15]]);
                fmt = Some((audio_format, channels, sample_rate, bits_per_sample));
            }
            b"data" => {
                data = Some(&bytes[body_start..body_end]);
            }
            _ => {} // skip unknown chunks
        }
        // Chunks are padded to even boundaries.
        cursor = body_end + (body_end & 1);
    }

    let (audio_format, channels, sample_rate, bits_per_sample) =
        fmt.ok_or_else(|| "WAV: missing 'fmt ' chunk".to_string())?;
    let data = data.ok_or_else(|| "WAV: missing 'data' chunk".to_string())?;

    let samples: Vec<f32> = match (audio_format, bits_per_sample) {
        (1, 16) => {
            if data.len() % 2 != 0 {
                return Err(format!(
                    "WAV: 16-bit PCM data length {} not a multiple of 2",
                    data.len()
                ));
            }
            let mut out = Vec::with_capacity(data.len() / 2);
            for chunk in data.chunks_exact(2) {
                let i = i16::from_le_bytes([chunk[0], chunk[1]]);
                out.push(i as f32 / i16::MAX as f32);
            }
            out
        }
        (3, 32) => {
            if data.len() % 4 != 0 {
                return Err(format!(
                    "WAV: 32-bit float data length {} not a multiple of 4",
                    data.len()
                ));
            }
            let mut out = Vec::with_capacity(data.len() / 4);
            for chunk in data.chunks_exact(4) {
                out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            out
        }
        (fmt, bits) => {
            return Err(format!(
                "WAV: unsupported (audio_format={fmt}, bits_per_sample={bits}); \
                 bridge supports 16-bit PCM (fmt=1, bits=16) and 32-bit float (fmt=3, bits=32)"
            ));
        }
    };

    Ok(DecodedWav {
        samples,
        sample_rate,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        request::{ClassifyRequest, DetectRequest, EmbedRequest as CapEmbedRequest, GenerateRequest},
        result::{Classification, Detection, Embedding as CapEmbedding, EmbeddingSpace, Normalization},
        value::{Buffer, Tensor},
        CapabilityError, Cognition, Result as CapResult,
    };

    /// Test-only Cognition impl that echoes a caller-supplied
    /// EmbeddingSpace + vector.  Captures the request for
    /// assertion.
    struct EchoCognition {
        vector: Vec<f32>,
        space: EmbeddingSpace,
        last_request: std::sync::Mutex<Option<CapEmbedRequest>>,
    }

    impl EchoCognition {
        fn new(vector: Vec<f32>, space: EmbeddingSpace) -> Self {
            Self {
                vector,
                space,
                last_request: std::sync::Mutex::new(None),
            }
        }
    }

    impl Cognition for EchoCognition {
        fn embed(&self, req: CapEmbedRequest) -> CapResult<CapEmbedding> {
            *self.last_request.lock().unwrap() = Some(req);
            let mut bytes = Vec::with_capacity(self.vector.len() * 4);
            for f in &self.vector {
                bytes.extend_from_slice(&f.to_le_bytes());
            }
            Ok(CapEmbedding {
                vector: Tensor {
                    data: Buffer::from_vec(bytes),
                    dtype: "f32".into(),
                    shape: vec![self.vector.len() as u64],
                },
                space: self.space.clone(),
            })
        }
    }

    fn space_768() -> EmbeddingSpace {
        EmbeddingSpace {
            model: "teg:model/test/embed-v1".into(),
            revision: "sha256:aa".into(),
            dimension: 3,
            normalization: Normalization::L2,
        }
    }

    #[test]
    fn embedder_flattens_request_and_returns_track_a_shape() {
        let echo: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoCognition::new(
            vec![1.0_f32, 2.0, 3.0],
            space_768(),
        ));
        let bridge = CognitionEmbedder::new(Arc::clone(&echo));
        let out = bridge
            .embed(
                &TrackAText {
                    content: "hello".into(),
                    language: "en".into(),
                },
                "teg:model/test/embed-v1",
                true,
            )
            .unwrap();
        assert_eq!(out.values, vec![1.0_f32, 2.0, 3.0]);
        assert_eq!(out.model, "teg:model/test/embed-v1");
    }

    #[test]
    fn embedder_omits_empty_language_field() {
        struct Capture(std::sync::Mutex<Option<CapEmbedRequest>>);
        impl Cognition for Capture {
            fn embed(&self, req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                *self.0.lock().unwrap() = Some(req);
                Ok(CapEmbedding {
                    vector: Tensor {
                        data: Buffer::from_vec(vec![0u8; 4]),
                        dtype: "f32".into(),
                        shape: vec![1],
                    },
                    space: space_768(),
                })
            }
        }
        let cap: Arc<Capture> = Arc::new(Capture(std::sync::Mutex::new(None)));
        let bridge = CognitionEmbedder::new(cap.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .embed(
                &TrackAText {
                    content: "hi".into(),
                    language: String::new(),
                },
                "m",
                false,
            )
            .unwrap();
        let req = cap.0.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Text(t) => assert_eq!(t.language, None),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn embedder_forwards_language_when_set() {
        struct Capture(std::sync::Mutex<Option<CapEmbedRequest>>);
        impl Cognition for Capture {
            fn embed(&self, req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                *self.0.lock().unwrap() = Some(req);
                Ok(CapEmbedding {
                    vector: Tensor {
                        data: Buffer::from_vec(vec![0u8; 4]),
                        dtype: "f32".into(),
                        shape: vec![1],
                    },
                    space: space_768(),
                })
            }
        }
        let cap: Arc<Capture> = Arc::new(Capture(std::sync::Mutex::new(None)));
        let bridge = CognitionEmbedder::new(cap.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .embed(
                &TrackAText {
                    content: "hola".into(),
                    language: "es".into(),
                },
                "m",
                false,
            )
            .unwrap();
        let req = cap.0.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Text(t) => assert_eq!(t.language.as_deref(), Some("es")),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn embedder_sets_normalize_parameter_when_flag_true() {
        struct Capture(std::sync::Mutex<Option<CapEmbedRequest>>);
        impl Cognition for Capture {
            fn embed(&self, req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                *self.0.lock().unwrap() = Some(req);
                Ok(CapEmbedding {
                    vector: Tensor {
                        data: Buffer::from_vec(vec![0u8; 4]),
                        dtype: "f32".into(),
                        shape: vec![1],
                    },
                    space: space_768(),
                })
            }
        }
        let cap: Arc<Capture> = Arc::new(Capture(std::sync::Mutex::new(None)));
        let bridge = CognitionEmbedder::new(cap.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "m",
                true,
            )
            .unwrap();
        let req = cap.0.lock().unwrap().clone().unwrap();
        assert_eq!(
            req.options.parameters.get("normalize"),
            Some(&serde_json::Value::Bool(true))
        );
    }

    #[test]
    fn embedder_omits_normalize_parameter_when_flag_false() {
        let echo: Arc<dyn Cognition + Send + Sync> =
            Arc::new(EchoCognition::new(vec![0.0], space_768()));
        let echo_cloned = Arc::clone(&echo);
        let bridge = CognitionEmbedder::new(echo);
        bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "m",
                false,
            )
            .unwrap();
        // Downcast for test inspection.
        let echo = Arc::downcast::<EchoCognition>(
            unsafe {
                Arc::from_raw(Arc::into_raw(echo_cloned) as *const EchoCognition)
            },
        )
        .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert!(!req.options.parameters.contains_key("normalize"));
    }

    #[test]
    fn embedder_forwards_model_name() {
        let echo: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoCognition::new(
            vec![0.0],
            space_768(),
        ));
        let echo_cloned = Arc::clone(&echo);
        let bridge = CognitionEmbedder::new(echo);
        bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "teg:model/xyz",
                false,
            )
            .unwrap();
        let echo = Arc::downcast::<EchoCognition>(
            unsafe {
                Arc::from_raw(Arc::into_raw(echo_cloned) as *const EchoCognition)
            },
        )
        .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model.as_deref(), Some("teg:model/xyz"));
    }

    #[test]
    fn embedder_rejects_non_f32_dtype() {
        struct Fp16Cognition;
        impl Cognition for Fp16Cognition {
            fn embed(&self, _req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                Ok(CapEmbedding {
                    vector: Tensor {
                        data: Buffer::from_vec(vec![0u8; 2]),
                        dtype: "f16".into(),
                        shape: vec![1],
                    },
                    space: space_768(),
                })
            }
        }
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(Fp16Cognition);
        let bridge = CognitionEmbedder::new(inner);
        let err = bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "m",
                false,
            )
            .unwrap_err();
        assert!(err.contains("f32") || err.contains("dtype"), "got {err}");
    }

    #[test]
    fn embedder_propagates_adapter_error() {
        struct Fail;
        impl Cognition for Fail {
            fn embed(&self, _req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                Err(CapabilityError::Runtime("boom".into()))
            }
        }
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(Fail);
        let bridge = CognitionEmbedder::new(inner);
        let err = bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "m",
                false,
            )
            .unwrap_err();
        assert!(err.contains("boom"), "got {err}");
    }

    #[test]
    fn embedder_rejects_external_buffer() {
        struct External;
        impl Cognition for External {
            fn embed(&self, _req: CapEmbedRequest) -> CapResult<CapEmbedding> {
                Ok(CapEmbedding {
                    vector: Tensor {
                        data: Buffer::External("gpu:1/foo".into()),
                        dtype: "f32".into(),
                        shape: vec![1],
                    },
                    space: space_768(),
                })
            }
        }
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(External);
        let bridge = CognitionEmbedder::new(inner);
        let err = bridge
            .embed(
                &TrackAText {
                    content: "x".into(),
                    language: String::new(),
                },
                "m",
                false,
            )
            .unwrap_err();
        assert!(err.contains("External"), "got {err}");
    }

    // ── Classifier bridge tests ──────────────────────

    struct EchoClassify {
        predictions: Vec<(String, f32)>,
        last_request: std::sync::Mutex<Option<ClassifyRequest>>,
    }

    impl Cognition for EchoClassify {
        fn classify(&self, req: ClassifyRequest) -> CapResult<Classification> {
            *self.last_request.lock().unwrap() = Some(req);
            Ok(Classification {
                predictions: self
                    .predictions
                    .iter()
                    .map(|(l, s)| cognition_capability_api::result::ClassPrediction {
                        label: l.clone(),
                        score: *s,
                    })
                    .collect(),
            })
        }
    }

    fn image_rgb8_track_a(w: u32, h: u32) -> TrackAImage {
        TrackAImage {
            width: w,
            height: h,
            format: TrackAPixelFormat::Rgb8,
            data: vec![0u8; (w * h * 3) as usize],
        }
    }

    #[test]
    fn classifier_bridge_returns_class_list_and_filters_by_score() {
        let echo: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoClassify {
            predictions: vec![
                ("cat".into(), 0.9),
                ("dog".into(), 0.05),
                ("bird".into(), 0.03),
            ],
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionImageClassifier::new(echo);
        let out = bridge
            .classify(&image_rgb8_track_a(64, 64), "vit-base", 5, 0.1)
            .unwrap();
        // score_threshold 0.1 drops dog + bird.
        assert_eq!(out.classifications.len(), 1);
        assert_eq!(out.classifications[0].label, "cat");
        assert_eq!(out.classifications[0].class_id, 0);
    }

    #[test]
    fn classifier_bridge_forwards_top_k_and_threshold_params() {
        let echo: Arc<EchoClassify> = Arc::new(EchoClassify {
            predictions: vec![("cat".into(), 0.9)],
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionImageClassifier::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .classify(&image_rgb8_track_a(64, 64), "vit-base", 7, 0.25)
            .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model.as_deref(), Some("vit-base"));
        assert_eq!(
            req.options.parameters.get("top-k"),
            Some(&serde_json::Value::from(7))
        );
        assert!(req
            .options
            .parameters
            .get("score-threshold")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.25).abs() < 1e-6)
            .unwrap_or(false));
    }

    #[test]
    fn classifier_bridge_propagates_adapter_error() {
        struct Fail;
        impl Cognition for Fail {
            fn classify(&self, _req: ClassifyRequest) -> CapResult<Classification> {
                Err(CapabilityError::Runtime("crash".into()))
            }
        }
        let bridge = CognitionImageClassifier::new(Arc::new(Fail));
        let err = bridge
            .classify(&image_rgb8_track_a(64, 64), "m", 5, 0.0)
            .unwrap_err();
        assert!(err.contains("crash"), "got {err}");
    }

    // ── Detector bridge tests ────────────────────────

    struct EchoDetect {
        objects: Vec<(String, f32, (f32, f32, f32, f32))>,
        last_request: std::sync::Mutex<Option<DetectRequest>>,
    }

    impl Cognition for EchoDetect {
        fn detect(&self, req: DetectRequest) -> CapResult<Detection> {
            *self.last_request.lock().unwrap() = Some(req);
            use cognition_capability_api::result::{Box2D, DetectedObject};
            Ok(Detection {
                objects: self
                    .objects
                    .iter()
                    .map(|(label, score, (x, y, w, h))| DetectedObject {
                        label: label.clone(),
                        score: *score,
                        region: Region::Box2D(Box2D {
                            x: *x,
                            y: *y,
                            width: *w,
                            height: *h,
                        }),
                        id: None,
                        is_thing: None,
                    })
                    .collect(),
            })
        }
    }

    #[test]
    fn detector_bridge_returns_detection_list_with_bbox() {
        let echo: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoDetect {
            objects: vec![("person".into(), 0.87, (100.0, 50.0, 60.0, 120.0))],
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionObjectDetector::new(echo);
        let out = bridge
            .detect(&image_rgb8_track_a(640, 480), "yolov8n", 0.4, 100)
            .unwrap();
        assert_eq!(out.detections.len(), 1);
        let d = &out.detections[0];
        assert_eq!(d.label, "person");
        assert_eq!(d.score, 0.87);
        assert_eq!(d.bbox.x, 100.0);
        assert_eq!(d.bbox.y, 50.0);
        assert_eq!(d.bbox.width, 60.0);
        assert_eq!(d.bbox.height, 120.0);
        assert_eq!(d.bbox.confidence, 0.87);
    }

    #[test]
    fn detector_bridge_filters_by_score_threshold() {
        let echo: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoDetect {
            objects: vec![
                ("cat".into(), 0.9, (0.0, 0.0, 10.0, 10.0)),
                ("dog".into(), 0.2, (10.0, 10.0, 5.0, 5.0)),
            ],
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionObjectDetector::new(echo);
        let out = bridge
            .detect(&image_rgb8_track_a(64, 64), "yolov8n", 0.5, 100)
            .unwrap();
        assert_eq!(out.detections.len(), 1);
        assert_eq!(out.detections[0].label, "cat");
    }

    #[test]
    fn detector_bridge_forwards_threshold_and_max_params() {
        let echo: Arc<EchoDetect> = Arc::new(EchoDetect {
            objects: vec![],
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionObjectDetector::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .detect(&image_rgb8_track_a(64, 64), "yolov8n", 0.4, 50)
            .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model.as_deref(), Some("yolov8n"));
        assert!(req
            .options
            .parameters
            .get("threshold")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.4).abs() < 1e-6)
            .unwrap_or(false));
        assert_eq!(
            req.options.parameters.get("max-detections"),
            Some(&serde_json::Value::from(50))
        );
    }

    #[test]
    fn detector_bridge_drops_non_box2d_regions() {
        use cognition_capability_api::result::{DetectedObject, TextSpan};
        struct SpanOnly;
        impl Cognition for SpanOnly {
            fn detect(&self, _req: DetectRequest) -> CapResult<Detection> {
                Ok(Detection {
                    objects: vec![DetectedObject {
                        label: "PERSON".into(),
                        score: 0.9,
                        region: Region::Span(TextSpan { start: 0, end: 6 }),
                        id: None,
                        is_thing: None,
                    }],
                })
            }
        }
        let bridge = CognitionObjectDetector::new(Arc::new(SpanOnly));
        let out = bridge
            .detect(&image_rgb8_track_a(64, 64), "m", 0.0, 0)
            .unwrap();
        assert!(out.detections.is_empty(), "span regions must be dropped");
    }

    #[test]
    fn detector_bridge_converts_pixel_formats() {
        struct CaptureFmt(std::sync::Mutex<Option<DetectRequest>>);
        impl Cognition for CaptureFmt {
            fn detect(&self, req: DetectRequest) -> CapResult<Detection> {
                *self.0.lock().unwrap() = Some(req);
                Ok(Detection::default())
            }
        }
        let cap: Arc<CaptureFmt> = Arc::new(CaptureFmt(std::sync::Mutex::new(None)));
        let bridge = CognitionObjectDetector::new(cap.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut img = image_rgb8_track_a(64, 64);
        img.format = TrackAPixelFormat::Rgba8;
        img.data = vec![0u8; 64 * 64 * 4];
        bridge.detect(&img, "m", 0.0, 0).unwrap();
        let req = cap.0.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Image(cap_img) => {
                assert_eq!(cap_img.format, CapPixelFormat::Rgba8);
                assert_eq!(cap_img.width, 64);
                assert_eq!(cap_img.height, 64);
                assert_eq!(cap_img.channels, 4);
            }
            other => panic!("expected Value::Image, got {other:?}"),
        }
    }

    // Ensure other Cognition ops still fall through to NoMatch
    // — proves the bridge doesn't accidentally implement them.
    #[test]
    fn other_ops_on_wrapped_cognition_still_return_no_match() {
        let echo: Arc<dyn Cognition + Send + Sync> =
            Arc::new(EchoCognition::new(vec![0.0], space_768()));
        // Not going through the bridge; assert the wrapped inner
        // Cognition doesn't accidentally get classify/detect/etc.
        let err = echo
            .classify(ClassifyRequest {
                input: Value::Text(CapText {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: Default::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
        let _ = DetectRequest {
            input: Value::Text(CapText {
                content: "x".into(),
                language: None,
            }),
            model: None,
            options: Default::default(),
        };
        let _ = GenerateRequest {
            context: vec![],
            output: "text".into(),
            model: None,
            options: Default::default(),
        };
        // Also cross-check DetectRequest / GenerateRequest don't
        // accidentally leak (compile-only assertion via the
        // pattern above; nothing to assert at run time).
        let _: Detection = Detection::default();
        let _: Classification = Classification::default();
    }

    // ── SpeechRecognizer bridge tests ─────────────────

    /// Build a minimal 16-bit PCM WAV blob from an f32 sample
    /// vector.  Mirrors `cognition_audio::WavEncoder`'s output.
    fn make_wav_16bit(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
        let byte_rate = sample_rate * channels as u32 * 2;
        let block_align = channels * 2;
        let data_len = (samples.len() * 2) as u32;
        let file_len = 36 + data_len;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&file_len.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&channels.to_le_bytes());
        w.extend_from_slice(&sample_rate.to_le_bytes());
        w.extend_from_slice(&byte_rate.to_le_bytes());
        w.extend_from_slice(&block_align.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            let i = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            w.extend_from_slice(&i.to_le_bytes());
        }
        w
    }

    fn make_wav_32bit_float(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
        let byte_rate = sample_rate * channels as u32 * 4;
        let block_align = channels * 4;
        let data_len = (samples.len() * 4) as u32;
        let file_len = 36 + data_len;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&file_len.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&3u16.to_le_bytes());
        w.extend_from_slice(&channels.to_le_bytes());
        w.extend_from_slice(&sample_rate.to_le_bytes());
        w.extend_from_slice(&byte_rate.to_le_bytes());
        w.extend_from_slice(&block_align.to_le_bytes());
        w.extend_from_slice(&32u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            w.extend_from_slice(&s.to_le_bytes());
        }
        w
    }

    fn transcription_options(model: &str) -> TranscriptionOptions {
        TranscriptionOptions {
            model: model.into(),
            filename: "test.wav".into(),
            content_type: "audio/wav".into(),
            language: None,
            prompt: None,
            response_format: None,
            temperature: None,
            translate: false,
        }
    }

    struct EchoTransform {
        text: String,
        last_request: std::sync::Mutex<Option<TransformRequest>>,
    }

    impl Cognition for EchoTransform {
        fn transform(&self, req: TransformRequest) -> CapResult<Value> {
            *self.last_request.lock().unwrap() = Some(req);
            Ok(Value::Text(CapText {
                content: self.text.clone(),
                language: None,
            }))
        }
    }

    #[test]
    fn speech_recognizer_decodes_16bit_wav_and_returns_text() {
        let echo: Arc<EchoTransform> = Arc::new(EchoTransform {
            text: "hello world".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge =
            CognitionSpeechRecognizer::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let wav = make_wav_16bit(&[0.5, -0.5, 0.25], 16_000, 1);
        let out = bridge
            .transcribe(&wav, &transcription_options("whisper-small"))
            .unwrap();
        assert_eq!(out.text, "hello world");
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Audio(a) => {
                assert_eq!(a.sample_rate, 16_000);
                assert_eq!(a.channels, 1);
                assert_eq!(a.sample_format, "f32");
                assert_eq!(a.data.len(), Some(12));
            }
            other => panic!("expected Audio, got {other:?}"),
        }
        assert_eq!(req.model.as_deref(), Some("whisper-small"));
    }

    #[test]
    fn speech_recognizer_decodes_32bit_float_wav() {
        let echo: Arc<EchoTransform> = Arc::new(EchoTransform {
            text: "ok".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge =
            CognitionSpeechRecognizer::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let wav = make_wav_32bit_float(&[0.1, 0.2, 0.3, 0.4], 48_000, 2);
        bridge.transcribe(&wav, &transcription_options("m")).unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Audio(a) => {
                assert_eq!(a.sample_rate, 48_000);
                assert_eq!(a.channels, 2);
                assert_eq!(a.data.len(), Some(16));
            }
            other => panic!("expected Audio, got {other:?}"),
        }
    }

    #[test]
    fn speech_recognizer_threads_language_prompt_temperature_translate() {
        let echo: Arc<EchoTransform> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge =
            CognitionSpeechRecognizer::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut opts = transcription_options("whisper-small");
        opts.language = Some("de".into());
        opts.prompt = Some("technical".into());
        opts.temperature = Some(0.3);
        opts.translate = true;
        let wav = make_wav_16bit(&[0.0; 8], 16_000, 1);
        bridge.transcribe(&wav, &opts).unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        let p = &req.options.parameters;
        assert_eq!(
            p.get("language"),
            Some(&serde_json::Value::String("de".into()))
        );
        assert_eq!(
            p.get("prompt"),
            Some(&serde_json::Value::String("technical".into()))
        );
        assert!(p
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.3).abs() < 1e-6)
            .unwrap_or(false));
        assert_eq!(p.get("translate"), Some(&serde_json::Value::Bool(true)));
    }

    #[test]
    fn speech_recognizer_rejects_non_wav_bytes() {
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionSpeechRecognizer::new(inner);
        let err = bridge
            .transcribe(&[0u8; 64], &transcription_options("m"))
            .unwrap_err();
        assert!(err.contains("RIFF") || err.contains("WAV"), "got {err}");
    }

    #[test]
    fn speech_recognizer_rejects_unsupported_wav_shape() {
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&36u32.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&16_000u32.to_le_bytes());
        w.extend_from_slice(&16_000u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&8u16.to_le_bytes()); // 8-bit — unsupported
        w.extend_from_slice(b"data");
        w.extend_from_slice(&0u32.to_le_bytes());
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionSpeechRecognizer::new(inner);
        let err = bridge.transcribe(&w, &transcription_options("m")).unwrap_err();
        assert!(err.contains("unsupported"), "got {err}");
    }

    #[test]
    fn speech_recognizer_rejects_short_buffer() {
        let inner: Arc<dyn Cognition + Send + Sync> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge = CognitionSpeechRecognizer::new(inner);
        let err = bridge
            .transcribe(&[1, 2, 3], &transcription_options("m"))
            .unwrap_err();
        assert!(err.contains("header") || err.contains("44"), "got {err}");
    }

    #[test]
    fn speech_recognizer_propagates_adapter_error() {
        struct Fail;
        impl Cognition for Fail {
            fn transform(&self, _req: TransformRequest) -> CapResult<Value> {
                Err(CapabilityError::Runtime("crash".into()))
            }
        }
        let bridge = CognitionSpeechRecognizer::new(Arc::new(Fail));
        let wav = make_wav_16bit(&[0.0; 4], 16_000, 1);
        let err = bridge.transcribe(&wav, &transcription_options("m")).unwrap_err();
        assert!(err.contains("crash"), "got {err}");
    }

    #[test]
    fn speech_recognizer_rejects_non_text_adapter_return() {
        struct NonText;
        impl Cognition for NonText {
            fn transform(&self, _req: TransformRequest) -> CapResult<Value> {
                Ok(Value::Audio(CapAudio {
                    data: Buffer::from_vec(vec![]),
                    sample_rate: 0,
                    channels: 1,
                    sample_format: "f32".into(),
                }))
            }
        }
        let bridge = CognitionSpeechRecognizer::new(Arc::new(NonText));
        let wav = make_wav_16bit(&[0.0; 4], 16_000, 1);
        let err = bridge.transcribe(&wav, &transcription_options("m")).unwrap_err();
        assert!(err.contains("non-Text") || err.contains("text"), "got {err}");
    }

    #[test]
    fn speech_recognizer_empty_model_omits_field() {
        let echo: Arc<EchoTransform> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge =
            CognitionSpeechRecognizer::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut opts = transcription_options("");
        opts.model.clear();
        let wav = make_wav_16bit(&[0.0; 4], 16_000, 1);
        bridge.transcribe(&wav, &opts).unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model, None);
    }

    #[test]
    fn speech_recognizer_round_trip_via_wav_encoder() {
        use cognition_audio::{AudioEncoder, WavEncoder};
        let samples: Vec<f32> = (0..16).map(|i| (i as f32) / 32.0).collect();
        let encoded = WavEncoder::new()
            .encode(&samples, 22_050, 1, "wav")
            .expect("encoder");
        let echo: Arc<EchoTransform> = Arc::new(EchoTransform {
            text: "".into(),
            last_request: std::sync::Mutex::new(None),
        });
        let bridge =
            CognitionSpeechRecognizer::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .transcribe(&encoded.bytes, &transcription_options("m"))
            .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        match req.input {
            Value::Audio(a) => {
                assert_eq!(a.sample_rate, 22_050);
                assert_eq!(a.channels, 1);
                assert_eq!(a.data.len(), Some(samples.len() * 4));
            }
            other => panic!("got {other:?}"),
        }
    }

    // ── HandTracker bridge tests ──────────────────────

    use cognition_capability_api::cognition::TrackResult;
    use cognition_capability_api::result::{DetectedObject, Keypoint};
    use futures_util::StreamExt;

    struct SessionEcho {
        // Per-frame canned tracks the session returns.  Cycles
        // through this list; empty → all pushes return no
        // tracks.
        frames: std::sync::Mutex<std::vec::IntoIter<Vec<DetectedObject>>>,
        pushes: std::sync::Mutex<Vec<TrackRequest>>,
        reset_count: std::sync::Mutex<u32>,
    }

    impl SessionEcho {
        fn new(canned: Vec<Vec<DetectedObject>>) -> Arc<Self> {
            Arc::new(Self {
                frames: std::sync::Mutex::new(canned.into_iter()),
                pushes: std::sync::Mutex::new(Vec::new()),
                reset_count: std::sync::Mutex::new(0),
            })
        }
    }

    struct SessionEchoHandle {
        inner: Arc<SessionEcho>,
    }

    impl cognition_capability_api::TrackSession for SessionEchoHandle {
        fn push(&mut self, req: TrackRequest) -> CapResult<TrackResult> {
            self.inner.pushes.lock().unwrap().push(req);
            let tracks = self
                .inner
                .frames
                .lock()
                .unwrap()
                .next()
                .unwrap_or_default();
            Ok(TrackResult { tracks })
        }

        fn reset(&mut self) {
            *self.inner.reset_count.lock().unwrap() += 1;
        }
    }

    struct HandCognition {
        session: Arc<SessionEcho>,
        last_model: std::sync::Mutex<Option<Option<String>>>,
    }

    impl Cognition for HandCognition {
        fn track(
            &self,
            model: Option<&str>,
        ) -> CapResult<Box<dyn cognition_capability_api::TrackSession + Send>> {
            *self.last_model.lock().unwrap() = Some(model.map(|s| s.to_string()));
            Ok(Box::new(SessionEchoHandle {
                inner: Arc::clone(&self.session),
            }))
        }
    }

    fn keypoint_obj(score: f32, keypoints: Vec<Keypoint>) -> DetectedObject {
        DetectedObject {
            label: "hand".into(),
            score,
            region: Region::Keypoints(keypoints),
            id: None,
            is_thing: None,
        }
    }

    fn frame(w: u32, h: u32) -> TrackAImage {
        TrackAImage {
            width: w,
            height: h,
            format: TrackAPixelFormat::Rgb8,
            data: vec![0u8; (w * h * 3) as usize],
        }
    }

    #[tokio::test]
    async fn hand_tracker_emits_one_landmark_list_per_frame() {
        let echo = SessionEcho::new(vec![
            vec![keypoint_obj(0.9, vec![Keypoint { x: 1.0, y: 2.0, visibility: None }])],
            vec![keypoint_obj(0.8, vec![Keypoint { x: 3.0, y: 4.0, visibility: None }])],
        ]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: Arc::clone(&echo),
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut stream = bridge
            .track(vec![frame(64, 64), frame(64, 64)], "hand-landmark", 2, 0.5)
            .await
            .unwrap();
        let l1 = stream.next().await.unwrap().unwrap();
        let l2 = stream.next().await.unwrap().unwrap();
        assert_eq!(l1.landmarks.len(), 1);
        assert_eq!(l1.landmarks[0].x, 1.0);
        assert_eq!(l2.landmarks[0].x, 3.0);
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn hand_tracker_forwards_model_field() {
        let echo = SessionEcho::new(vec![]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: echo,
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge
            .track(vec![frame(64, 64)], "hand-landmark-v2", 1, 0.5)
            .await
            .unwrap();
        assert_eq!(
            *hc.last_model.lock().unwrap(),
            Some(Some("hand-landmark-v2".to_string()))
        );
    }

    #[tokio::test]
    async fn hand_tracker_empty_model_becomes_none() {
        let echo = SessionEcho::new(vec![]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: echo,
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge.track(vec![frame(64, 64)], "", 1, 0.5).await.unwrap();
        assert_eq!(*hc.last_model.lock().unwrap(), Some(None));
    }

    #[tokio::test]
    async fn hand_tracker_forwards_max_hands_and_min_score_params() {
        let echo = SessionEcho::new(vec![vec![]]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: Arc::clone(&echo),
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge.track(vec![frame(64, 64)], "m", 4, 0.3).await.unwrap();
        let pushes = echo.pushes.lock().unwrap();
        let req = pushes.first().unwrap();
        assert_eq!(
            req.options.parameters.get("max-hands"),
            Some(&serde_json::Value::from(4))
        );
        assert!(req
            .options
            .parameters
            .get("min-detection-score")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.3).abs() < 1e-6)
            .unwrap_or(false));
    }

    #[tokio::test]
    async fn hand_tracker_no_keypoints_emits_empty_list() {
        // Session returns a Box2D-region object — no Keypoints
        // → bridge emits empty LandmarkList.
        let echo = SessionEcho::new(vec![vec![DetectedObject {
            label: "hand".into(),
            score: 0.9,
            region: Region::Box2D(cognition_capability_api::result::Box2D {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            }),
            id: None,
            is_thing: None,
        }]]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: echo,
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut stream = bridge
            .track(vec![frame(64, 64)], "m", 1, 0.0)
            .await
            .unwrap();
        let list = stream.next().await.unwrap().unwrap();
        assert!(list.landmarks.is_empty());
    }

    #[tokio::test]
    async fn hand_tracker_picks_highest_score_keypoints_when_multiple() {
        let echo = SessionEcho::new(vec![vec![
            keypoint_obj(0.6, vec![Keypoint { x: 1.0, y: 1.0, visibility: None }]),
            keypoint_obj(0.9, vec![Keypoint { x: 2.0, y: 2.0, visibility: None }]),
            keypoint_obj(0.3, vec![Keypoint { x: 3.0, y: 3.0, visibility: None }]),
        ]]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: echo,
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut stream = bridge
            .track(vec![frame(64, 64)], "m", 3, 0.0)
            .await
            .unwrap();
        let list = stream.next().await.unwrap().unwrap();
        // Pick was the score=0.9 object.
        assert_eq!(list.landmarks[0].x, 2.0);
    }

    #[tokio::test]
    async fn hand_tracker_resets_session_before_stream_ends() {
        let echo = SessionEcho::new(vec![vec![]]);
        let hc: Arc<HandCognition> = Arc::new(HandCognition {
            session: Arc::clone(&echo),
            last_model: std::sync::Mutex::new(None),
        });
        let bridge = CognitionHandTracker::new(hc.clone() as Arc<dyn Cognition + Send + Sync>);
        bridge.track(vec![frame(64, 64)], "m", 1, 0.0).await.unwrap();
        assert_eq!(*echo.reset_count.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn hand_tracker_adapter_error_bubbles_through() {
        struct FailTrack;
        impl Cognition for FailTrack {
            fn track(
                &self,
                _model: Option<&str>,
            ) -> CapResult<Box<dyn cognition_capability_api::TrackSession + Send>> {
                Err(CapabilityError::Runtime("no tracker".into()))
            }
        }
        let bridge = CognitionHandTracker::new(Arc::new(FailTrack));
        match bridge.track(vec![frame(64, 64)], "m", 1, 0.0).await {
            Err(msg) => assert!(msg.contains("no tracker"), "got {msg}"),
            Ok(_) => panic!("expected error"),
        }
    }

    // ── Chat session bridge tests ─────────────────────

    struct EchoGenerate {
        reply: String,
        last_prompt: std::sync::Mutex<Option<String>>,
        last_options: std::sync::Mutex<Option<InvocationOptions>>,
    }

    impl EchoGenerate {
        fn new(reply: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                reply: reply.into(),
                last_prompt: std::sync::Mutex::new(None),
                last_options: std::sync::Mutex::new(None),
            })
        }
    }

    impl Cognition for EchoGenerate {
        fn generate(
            &self,
            req: cognition_capability_api::request::GenerateRequest,
        ) -> CapResult<Value> {
            let prompt = req
                .context
                .iter()
                .find(|nv| nv.name == "prompt")
                .and_then(|nv| match &nv.value {
                    Value::Text(t) => Some(t.content.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            *self.last_prompt.lock().unwrap() = Some(prompt);
            *self.last_options.lock().unwrap() = Some(req.options);
            Ok(Value::Text(CapText {
                content: self.reply.clone(),
                language: None,
            }))
        }
    }

    #[test]
    fn chat_session_first_turn_uses_system_and_user() {
        let echo = EchoGenerate::new("hi back");
        let mut chat =
            CognitionChatSession::builder(echo.clone() as Arc<dyn Cognition + Send + Sync>, "m")
                .system("you are helpful")
                .build();
        let out = chat.user("hi").unwrap();
        assert_eq!(out, "hi back");
        let prompt = echo.last_prompt.lock().unwrap().clone().unwrap();
        assert!(prompt.contains("[system] you are helpful"), "got {prompt:?}");
        assert!(prompt.contains("[user] hi"), "got {prompt:?}");
        assert!(prompt.trim_end().ends_with("[assistant]"), "got {prompt:?}");
    }

    #[test]
    fn chat_session_accumulates_history_across_turns() {
        let echo = EchoGenerate::new("reply");
        let mut chat =
            CognitionChatSession::builder(echo.clone() as Arc<dyn Cognition + Send + Sync>, "m")
                .build();
        chat.user("first").unwrap();
        chat.user("second").unwrap();
        let prompt = echo.last_prompt.lock().unwrap().clone().unwrap();
        // The second turn's prompt must include the first turn's
        // user + assistant history.
        assert!(prompt.contains("[user] first"), "got {prompt:?}");
        assert!(prompt.contains("[assistant] reply"), "got {prompt:?}");
        assert!(prompt.contains("[user] second"), "got {prompt:?}");
        assert_eq!(chat.history_len(), 4); // 2 user + 2 assistant
    }

    #[test]
    fn chat_session_options_flow_through_to_generate() {
        let echo = EchoGenerate::new("");
        let mut chat =
            CognitionChatSession::builder(echo.clone() as Arc<dyn Cognition + Send + Sync>, "m")
                .options(ChatOptions {
                    max_tokens: Some(128),
                    temperature: Some(0.7),
                    top_p: Some(0.9),
                    seed: Some(42),
                    stop: vec!["END".into()],
                })
                .build();
        chat.user("x").unwrap();
        let opts = echo.last_options.lock().unwrap().clone().unwrap();
        assert_eq!(
            opts.parameters.get("max-tokens"),
            Some(&serde_json::Value::from(128))
        );
        assert!(opts
            .parameters
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.7).abs() < 1e-6)
            .unwrap_or(false));
        assert!(opts
            .parameters
            .get("top-p")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.9).abs() < 1e-6)
            .unwrap_or(false));
        assert_eq!(
            opts.parameters.get("seed"),
            Some(&serde_json::Value::from(42))
        );
        match opts.parameters.get("stop") {
            Some(serde_json::Value::Array(arr)) => {
                assert_eq!(arr.len(), 1);
                assert_eq!(arr[0], serde_json::Value::String("END".into()));
            }
            other => panic!("expected stop array, got {other:?}"),
        }
    }

    #[test]
    fn chat_session_reset_clears_history_but_keeps_system() {
        let echo = EchoGenerate::new("r");
        let mut chat =
            CognitionChatSession::builder(echo.clone() as Arc<dyn Cognition + Send + Sync>, "m")
                .system("keep this")
                .build();
        chat.user("first").unwrap();
        chat.user("second").unwrap();
        assert!(chat.history_len() > 0);
        chat.reset();
        assert_eq!(chat.history_len(), 0);
        chat.user("third").unwrap();
        let prompt = echo.last_prompt.lock().unwrap().clone().unwrap();
        // System survives reset — should still be in the prompt.
        assert!(prompt.contains("[system] keep this"), "got {prompt:?}");
        // First / second turns must be gone.
        assert!(!prompt.contains("first"), "got {prompt:?}");
        assert!(!prompt.contains("second"), "got {prompt:?}");
    }

    #[test]
    fn chat_session_custom_formatter_overrides_default() {
        struct MinimalFormatter;
        impl ChatFormatter for MinimalFormatter {
            fn format(&self, _system: &str, turns: &[(ChatRole, String)]) -> String {
                let user = turns
                    .iter()
                    .rev()
                    .find(|(r, _)| *r == ChatRole::User)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_default();
                format!("MINIMAL:{user}")
            }
        }
        let echo = EchoGenerate::new("");
        let mut chat =
            CognitionChatSession::builder(echo.clone() as Arc<dyn Cognition + Send + Sync>, "m")
                .formatter(Box::new(MinimalFormatter))
                .build();
        chat.user("hello").unwrap();
        let prompt = echo.last_prompt.lock().unwrap().clone().unwrap();
        assert_eq!(prompt, "MINIMAL:hello");
    }

    #[test]
    fn chat_session_adapter_error_propagates() {
        struct Fail;
        impl Cognition for Fail {
            fn generate(
                &self,
                _req: cognition_capability_api::request::GenerateRequest,
            ) -> CapResult<Value> {
                Err(CapabilityError::Runtime("crash".into()))
            }
        }
        let mut chat =
            CognitionChatSession::builder(Arc::new(Fail), "m").build();
        let err = chat.user("hi").unwrap_err();
        assert!(err.contains("crash"), "got {err}");
    }

    #[test]
    fn chat_session_non_text_adapter_return_is_rejected() {
        struct NonText;
        impl Cognition for NonText {
            fn generate(
                &self,
                _req: cognition_capability_api::request::GenerateRequest,
            ) -> CapResult<Value> {
                Ok(Value::Image(CapImage {
                    data: Buffer::from_vec(vec![]),
                    format: CapPixelFormat::Rgb8,
                    width: 0,
                    height: 0,
                    channels: 3,
                    color_space: cognition_capability_api::value::ColorSpace::SRgb,
                }))
            }
        }
        let mut chat =
            CognitionChatSession::builder(Arc::new(NonText), "m").build();
        let err = chat.user("hi").unwrap_err();
        assert!(err.contains("non-Text") || err.contains("text"), "got {err}");
    }
}
