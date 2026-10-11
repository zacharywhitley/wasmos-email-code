//! The `cognition` crate — Track A verb surface.
//!
//! SQL-like intent → outcome API for using AI models in
//! WasmOS.  The developer states WHAT they want; the
//! framework's compat engine + adapter registry + component
//! registry act as the query planner and figure out HOW.
//!
//! ```no_run
//! use cognition::{classify, embed, generate};
//!
//! # async fn run() -> Result<(), cognition::CognitionError> {
//! # let img: cognition_vision::Image = todo!();
//! # let text: cognition_text_types::Text = todo!();
//! # let prompt: &str = todo!();
//! // Request/response
//! let hits = classify().image(img).model("vit-base").top_k(5).run().await?;
//! let emb  = embed().text(text).model("e5-small").run().await?;
//!
//! // Session (chat)
//! let mut chat = generate().model("llama-8b").system("You are helpful.").session().await?;
//! let r1 = chat.user(prompt).await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Six verbs
//!
//! | Verb                   | Mode           | Family | Trait                                                       |
//! |:-----------------------|:---------------|:-------|:------------------------------------------------------------|
//! | [`classify`]           | request/resp   | Vision | [`ImageClassifier`]                                          |
//! | [`detect`]             | request/resp   | Vision | [`ObjectDetector`]                                           |
//! | [`embed`]              | request/resp   | Text   | [`Embedder`]                                                 |
//! | [`generate`]           | session        | Text   | [`cognition_llm::Cognition`](../cognition_llm/)              |
//! | [`transcribe`]         | request/resp   | Audio  | [`cognition_audio::SpeechRecognizer`](../cognition_audio/)   |
//! | [`track_hands`]        | stream         | Vision | [`HandTracker`]                                              |
//!
//! Every verb takes an `Arc<dyn <Trait>>` at
//! `.backend(...)` / `.recognizer(...)` / `.runtime(...)`.
//! The trait shape is the substrate seam: swap the backend,
//! nothing above the verb surface changes.
//!
//! ## Real backends today
//!
//! Every unblocked verb has an executable reference wiring
//! a real backend behind the trait — see
//! `crates/cognition/examples/README.md` for the full
//! matrix + runnable invocations.  Highlights:
//!
//! - **`transcribe()`** — `transcribe_whisper_cpp.rs` (GGUF
//!   via C++ whisper.cpp) or `transcribe_whisper_ort.rs`
//!   (ONNX via ORT).
//! - **`detect()`** — `detect_wasmos_linked.rs` drives
//!   `detect.composed.wasm` (YOLO) through
//!   `wasmos_runtime_api::Runtime`.
//! - **`embed()`** — `embed_wasmos_linked.rs` drives
//!   `embed.composed.wasm` (e5 / nomic / gliner).
//! - **`classify()`** — `classify_vit_ort.rs` drives the
//!   ORT-backed ViT guest via `cognition-vit-runner`.
//! - **`generate()`** — `generate_mock.rs` (in-process
//!   `MockEngine`) or `generate_openrouter.rs` (network-
//!   backed `OpenRouterEngine` calling
//!   `https://openrouter.ai/api/v1/chat/completions`).
//!
//! Diff `transcribe_whisper_cpp.rs` against
//! `transcribe_whisper_ort.rs` — or `generate_mock.rs`
//! against `generate_openrouter.rs` — to see the substrate
//! model in action.  Setup blocks differ; everything from
//! the `.recognizer(...)` / `.session()` line onward is
//! byte-identical.
//!
//! ## `track_hands()` — blocked upstream
//!
//! [`track_hands`] ships at the trait level, and every §18
//! wasm component (palm-detect, landmarks-model, nms, roi-
//! extract, resize-normalize, landmarks-decode, coord-map,
//! tracker) exists in the workspace.  A concrete driver
//! composing them end-to-end is blocked on two upstream
//! items: (a) wasmos-compose's slice-2b regression on
//! wasi:nn-heavy type graphs (diagnosis in
//! `crates/openai-remote-llm-runtime-component/SLICE-2B-DIAGNOSIS.md`),
//! and (b) MediaPipe TFLite weights staged under
//! `cognition-models/hand-landmark/`.  See
//! `docs/b3-concrete-driver-design.md` for the full
//! wire-through recipe.
//!
//! ## Substrate framing
//!
//! Cognition is an execution substrate for computational
//! models in the same way WasmOS is an execution substrate
//! for wasm components.  The developer states intent — a
//! verb call — and the framework's adapter registry +
//! backend trait routes the request through whichever
//! engine is plugged in.  The design test:
//!
//! > **If adding a new runtime engine requires
//! > application-level changes, the abstraction has leaked.**
//!
//! See `docs/framework-roadmap.md` for the fuller framing
//! and the current-state map.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod error;
pub mod resolver;
pub mod verbs;

pub use error::CognitionError;
pub use resolver::{
    AlwaysMissingResolver, CompositeResolver, LocalPathResolver, MapResolver, ModelResolver,
    ResolvedModel,
};
pub use verbs::{
    classify::{classify, AsyncImageClassifier, ClassifyBuilder, ImageClassifier},
    detect::{detect, AsyncObjectDetector, DetectBuilder, ObjectDetector},
    embed::{embed, AsyncEmbedder, EmbedBuilder, Embedder},
    generate::{generate, ChatSession, EventStream, GenerateBuilder, TokenStream},
    track_hands::{track_hands, HandTracker, LandmarkStream, TrackHandsBuilder},
    transcribe::{transcribe, TranscribeBuilder},
};
