//! Second in-tree implementer of [`Cognition::embed`] — a
//! `llama.cpp`-backed sibling to
//! `cognition-capability-adapter-embed-composed`.
//!
//! # Shape
//!
//! Same adapter shell + trait as the composed crate.  Consumers
//! construct a [`LlamaCppEmbedAdapter`] from a GGUF path (loads
//! the model once), a caller-declared [`EmbeddingSpace`], and
//! optional embed knobs, then call
//! [`Cognition::embed`](cognition_capability_api::Cognition::embed).
//!
//! ```no_run
//! use std::path::PathBuf;
//! use cognition_capability_adapter_embed_llama_cpp::{LlamaCppEmbedAdapter, LlamaCppEmbedConfig};
//! use cognition_capability_api::prelude::*;
//!
//! # #[cfg(feature = "llama-cpp")]
//! # {
//! let space = EmbeddingSpace {
//!     model: "teg:model/nomic/nomic-embed-text-v1.5-gguf".into(),
//!     revision: "sha256:…".into(),
//!     dimension: 768,
//!     normalization: Normalization::L2,
//! };
//! let adapter = LlamaCppEmbedAdapter::from_gguf_path(
//!     PathBuf::from("/path/to/model.gguf"),
//!     space,
//!     LlamaCppEmbedConfig::default().normalize(true),
//! )?;
//! # }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Task-prefix convention
//!
//! llama.cpp does not know about "document" / "query" task
//! prefixes — those are a nomic / e5 / instructor-family
//! convention where the caller prepends a short marker string to
//! the text before tokenization.  The [`LlamaCppEmbedBackend`]
//! implements the standard nomic-style prefixes; callers whose
//! model expects a different convention plug their own
//! [`EmbedBackend`] via [`LlamaCppEmbedAdapter::new`].
//!
//! # Matryoshka truncation
//!
//! Native llama.cpp emits fixed-width vectors.  When the request
//! specifies `target-dimension`, the adapter truncates the tail
//! of the vector and — if the declared space is L2-normalized —
//! re-normalizes.  This is post-hoc, not model-native matryoshka,
//! but matches the shape callers get from the composed adapter.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::EmbedRequest,
    result::{Embedding, EmbeddingSpace},
    value::{Buffer, Tensor, Value},
    CapabilityError, Cognition, Result,
};
#[cfg(feature = "llama-cpp")]
use cognition_capability_api::result::Normalization;

/// Task-prefix hint understood by the underlying embedder — the
/// four values every nomic / e5 / instructor-style text embedder
/// currently declares.  Local duplicate of the enum the composed
/// sibling crate carries; the two adapters intentionally don't
/// share a "core" crate yet (see this crate's Cargo.toml
/// description).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbedTask {
    /// Corpus / document side of an asymmetric retrieval pair.
    Document,
    /// Query side of an asymmetric retrieval pair.
    Query,
    /// Vector optimised for downstream classification.
    Classification,
    /// Vector optimised for unsupervised clustering.
    Clustering,
}

/// Nomic-style task-prefix strings.  Used by
/// [`LlamaCppEmbedBackend`] to prepend a task marker before
/// tokenization.  Consumers whose model wants a different
/// convention override via a custom [`EmbedBackend`] impl.
pub fn nomic_task_prefix(task: EmbedTask) -> &'static str {
    match task {
        EmbedTask::Document => "search_document: ",
        EmbedTask::Query => "search_query: ",
        EmbedTask::Classification => "classification: ",
        EmbedTask::Clustering => "clustering: ",
    }
}

/// The concrete embedding substrate behind
/// [`LlamaCppEmbedAdapter`].  Extracted as a trait so unit tests
/// can drive the type-marshalling path without producing a GGUF
/// file on disk.
pub trait EmbedBackend: Send + Sync {
    /// Run the embedding.  Returns the raw f32 vector — the
    /// adapter wraps this in an [`Embedding`] with the declared
    /// [`EmbeddingSpace`], truncating / re-normalizing per
    /// `target_dim` where the adapter says so.
    fn run(
        &self,
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String>;
}

/// Adapter that implements [`Cognition::embed`] via a pluggable
/// [`EmbedBackend`].
pub struct LlamaCppEmbedAdapter {
    backend: Box<dyn EmbedBackend>,
    space: EmbeddingSpace,
}

impl LlamaCppEmbedAdapter {
    /// Construct the adapter from a caller-supplied backend + the
    /// [`EmbeddingSpace`] this adapter emits into.  Every
    /// returned [`Embedding`] carries this space verbatim.
    pub fn new(backend: Box<dyn EmbedBackend>, space: EmbeddingSpace) -> Self {
        Self { backend, space }
    }

    /// Convenience constructor for the default llama.cpp backend.
    /// Loads the GGUF file at `gguf_path` once and reuses the
    /// handle across every subsequent [`Cognition::embed`] call.
    /// Feature-gated on `llama-cpp` (default-on).
    #[cfg(feature = "llama-cpp")]
    pub fn from_gguf_path(
        gguf_path: std::path::PathBuf,
        space: EmbeddingSpace,
        config: LlamaCppEmbedConfig,
    ) -> core::result::Result<Self, String> {
        let backend = LlamaCppEmbedBackend::from_gguf_path(gguf_path, config)?;
        Ok(Self::new(Box::new(backend), space))
    }

    /// The [`EmbeddingSpace`] this adapter stamps onto every
    /// returned [`Embedding`].
    pub fn space(&self) -> &EmbeddingSpace {
        &self.space
    }
}

impl Cognition for LlamaCppEmbedAdapter {
    fn embed(&self, req: EmbedRequest) -> Result<Embedding> {
        let text = match req.input {
            Value::Text(t) => t.content,
            other => {
                return Err(CapabilityError::InputMismatch(format!(
                    "embed requires Value::Text; got {:?}",
                    other.modality()
                )));
            }
        };

        if let Some(requested) = &req.space {
            if !requested.is_compatible(&self.space) {
                return Err(CapabilityError::Invariant(format!(
                    "requested EmbeddingSpace {{ model: {:?}, revision: {:?}, dim: {}, norm: {:?} }} \
                     incompatible with adapter's declared space {{ model: {:?}, revision: {:?}, \
                     dim: {}, norm: {:?} }}",
                    requested.model, requested.revision, requested.dimension, requested.normalization,
                    self.space.model, self.space.revision, self.space.dimension, self.space.normalization,
                )));
            }
        }

        let task = parse_task_param(&req.options.parameters)?;
        let target_dim = parse_target_dim_param(&req.options.parameters)?;

        let vector = self
            .backend
            .run(text, task, target_dim)
            .map_err(CapabilityError::Runtime)?;

        let declared_dim = target_dim.unwrap_or(self.space.dimension);
        if vector.len() as u32 != declared_dim {
            return Err(CapabilityError::Invariant(format!(
                "backend returned {} floats, expected {} \
                 (space.dimension={}, target-dim={:?}) — refusing to stamp mismatched space",
                vector.len(),
                declared_dim,
                self.space.dimension,
                target_dim
            )));
        }

        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for f in &vector {
            bytes.extend_from_slice(&f.to_le_bytes());
        }

        Ok(Embedding {
            vector: Tensor {
                data: Buffer::from_vec(bytes),
                dtype: "f32".into(),
                shape: vec![vector.len() as u64],
            },
            space: self.space.clone(),
        })
    }
}

fn parse_task_param(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<EmbedTask> {
    use cognition_capability_adapter_core::parse_task_str;
    parse_task_str(
        params,
        "task",
        "embed task",
        &[
            ("document", EmbedTask::Document),
            ("query", EmbedTask::Query),
            ("classification", EmbedTask::Classification),
            ("clustering", EmbedTask::Clustering),
        ],
    )
    .map(|opt| opt.unwrap_or(EmbedTask::Document))
}

fn parse_target_dim_param(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<u32>> {
    cognition_capability_adapter_core::parse_optional_u32(params, "target-dimension")
}

// ── llama.cpp-backed EmbedBackend ─────────────────────────────

/// Config knobs for the default llama.cpp backend.
#[cfg(feature = "llama-cpp")]
#[derive(Debug, Clone)]
pub struct LlamaCppEmbedConfig {
    /// llama.cpp pooling strategy — mean / max / cls.  Defaults
    /// to mean (matches most sentence-transformer /
    /// nomic-embed-family checkpoints).
    pub pooling: cognition_llm::PoolingKind,
    /// L2-normalize before returning.  Defaults to true so cosine
    /// similarity is a plain dot product downstream.
    pub normalize: bool,
    /// Cap on tokenized input length (post-tokenize).  None means
    /// llama.cpp uses the model's context window.
    pub max_input_tokens: Option<u32>,
    /// Prepend the nomic-style task prefix
    /// (`"search_document: "` / `"search_query: "`, etc.) before
    /// tokenization.  Defaults to true; turn off for models that
    /// don't want the marker.
    pub prepend_task_prefix: bool,
}

#[cfg(feature = "llama-cpp")]
impl Default for LlamaCppEmbedConfig {
    fn default() -> Self {
        Self {
            pooling: cognition_llm::PoolingKind::Mean,
            normalize: true,
            max_input_tokens: None,
            prepend_task_prefix: true,
        }
    }
}

#[cfg(feature = "llama-cpp")]
impl LlamaCppEmbedConfig {
    /// Builder-style setter for `normalize`.
    #[must_use]
    pub fn normalize(mut self, on: bool) -> Self {
        self.normalize = on;
        self
    }

    /// Builder-style setter for `pooling`.
    #[must_use]
    pub fn pooling(mut self, pooling: cognition_llm::PoolingKind) -> Self {
        self.pooling = pooling;
        self
    }

    /// Builder-style setter for `max_input_tokens`.
    #[must_use]
    pub fn max_input_tokens(mut self, cap: Option<u32>) -> Self {
        self.max_input_tokens = cap;
        self
    }

    /// Builder-style setter for `prepend_task_prefix`.
    #[must_use]
    pub fn prepend_task_prefix(mut self, on: bool) -> Self {
        self.prepend_task_prefix = on;
        self
    }
}

/// Default backend — dispatches through
/// [`cognition_ggml_adapter::LlamaCppBackend`].  Loads the GGUF
/// file once at construction; each [`EmbedBackend::run`] call
/// reuses the model handle and creates a fresh llama.cpp embed
/// context (llama.cpp's embed path is stateless w.r.t. session).
///
/// Feature-gated on `llama-cpp` (default-on).
#[cfg(feature = "llama-cpp")]
pub struct LlamaCppEmbedBackend {
    backend: cognition_ggml_adapter::LlamaCppBackend,
    model: cognition_ggml_adapter::LlamaCppModelHandle,
    config: LlamaCppEmbedConfig,
}

#[cfg(feature = "llama-cpp")]
impl LlamaCppEmbedBackend {
    /// Load a GGUF file from disk.  Expensive — reads + parses
    /// the whole file + hands it to llama.cpp for weight loading.
    /// Reuse the returned backend across many
    /// [`EmbedBackend::run`] calls.
    pub fn from_gguf_path(
        gguf_path: std::path::PathBuf,
        config: LlamaCppEmbedConfig,
    ) -> core::result::Result<Self, String> {
        use cognition_ggml_adapter::{gguf::GgufHeader, Backend};
        use cognition_llm::LoadOptions;

        let bytes = std::fs::read(&gguf_path)
            .map_err(|e| format!("read {}: {e}", gguf_path.display()))?;
        let header = GgufHeader::parse(&bytes).map_err(|e| format!("gguf header parse: {e}"))?;
        let backend = cognition_ggml_adapter::LlamaCppBackend::new()
            .map_err(|e| format!("llama.cpp backend init: {e}"))?;
        let model = backend
            .load(&header, &bytes, &LoadOptions::default())
            .map_err(|e| format!("llama.cpp model load: {e}"))?;
        Ok(Self {
            backend,
            model,
            config,
        })
    }
}

#[cfg(feature = "llama-cpp")]
impl EmbedBackend for LlamaCppEmbedBackend {
    fn run(
        &self,
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String> {
        use cognition_ggml_adapter::Backend;
        use cognition_llm::EmbedOptions;

        let prompt = if self.config.prepend_task_prefix {
            format!("{}{}", nomic_task_prefix(task), text)
        } else {
            text
        };
        let opts = EmbedOptions {
            pooling: self.config.pooling,
            normalize: self.config.normalize,
            max_input_tokens: self.config.max_input_tokens,
        };
        let emb = self
            .backend
            .embed(&self.model, &prompt, &opts)
            .map_err(|e| format!("llama.cpp embed: {e}"))?;

        let mut v = emb.vector;
        if let Some(dim) = target_dim {
            let dim = dim as usize;
            if v.len() < dim {
                return Err(format!(
                    "target-dimension {dim} exceeds native embed width {}",
                    v.len()
                ));
            }
            v.truncate(dim);
            if self.config.normalize {
                let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
                for x in v.iter_mut() {
                    *x /= norm;
                }
            }
        }
        Ok(v)
    }
}

/// Reasonable default when the adapter's declared space uses
/// L2 normalization and no other quirks — pairs with the
/// `Normalization::L2` case of the space.  Helper only; not
/// required for construction.
#[cfg(feature = "llama-cpp")]
pub fn default_config_for_space(space: &EmbeddingSpace) -> LlamaCppEmbedConfig {
    LlamaCppEmbedConfig::default().normalize(matches!(space.normalization, Normalization::L2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        result::Normalization,
        value::{Audio, Text},
    };

    type CallLog =
        std::sync::Arc<std::sync::Mutex<Option<(String, EmbedTask, Option<u32>)>>>;

    struct FixedVectorBackend {
        vector: Vec<f32>,
        last_call: CallLog,
    }

    impl FixedVectorBackend {
        fn new(vector: Vec<f32>) -> (Self, CallLog) {
            let log: CallLog = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    vector,
                    last_call: log.clone(),
                },
                log,
            )
        }

        fn just(vector: Vec<f32>) -> Self {
            Self::new(vector).0
        }
    }

    impl EmbedBackend for FixedVectorBackend {
        fn run(
            &self,
            text: String,
            task: EmbedTask,
            target_dim: Option<u32>,
        ) -> core::result::Result<Vec<f32>, String> {
            *self.last_call.lock().unwrap() = Some((text, task, target_dim));
            Ok(self.vector.clone())
        }
    }

    fn space_768_l2() -> EmbeddingSpace {
        EmbeddingSpace {
            model: "teg:model/nomic/nomic-embed-text-v1.5-gguf".into(),
            revision: "sha256:aa".into(),
            dimension: 768,
            normalization: Normalization::L2,
        }
    }

    fn text_req(s: &str) -> EmbedRequest {
        EmbedRequest {
            input: Value::Text(Text {
                content: s.into(),
                language: None,
            }),
            model: None,
            options: InvocationOptions::default(),
            space: None,
        }
    }

    #[test]
    fn embed_returns_embedding_stamped_with_declared_space() {
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );

        let out = adapter.embed(text_req("hello world")).unwrap();

        assert_eq!(out.space, space_768_l2());
        assert_eq!(out.vector.shape, vec![768]);
        assert_eq!(out.vector.dtype, "f32");
        assert_eq!(out.vector.data.len(), Some(768 * 4));
    }

    #[test]
    fn embed_default_task_is_document() {
        let (backend, log) = FixedVectorBackend::new(vec![0.0; 768]);
        let adapter = LlamaCppEmbedAdapter::new(Box::new(backend), space_768_l2());
        adapter.embed(text_req("x")).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.1, EmbedTask::Document);
        assert_eq!(call.2, None);
    }

    #[test]
    fn embed_reads_task_from_options_parameters() {
        let (backend, log) = FixedVectorBackend::new(vec![0.0; 768]);
        let adapter = LlamaCppEmbedAdapter::new(Box::new(backend), space_768_l2());
        let mut req = text_req("q");
        req.options = req
            .options
            .with_param("task", serde_json::Value::String("query".into()));
        adapter.embed(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.1, EmbedTask::Query);
    }

    #[test]
    fn embed_reads_target_dimension_from_options_parameters() {
        let (backend, log) = FixedVectorBackend::new(vec![0.0; 256]);
        let adapter = LlamaCppEmbedAdapter::new(Box::new(backend), space_768_l2());
        let mut req = text_req("x");
        req.options = req
            .options
            .with_param("target-dimension", serde_json::Value::from(256));
        let out = adapter.embed(req).unwrap();
        assert_eq!(out.vector.shape, vec![256]);
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.2, Some(256));
    }

    #[test]
    fn embed_rejects_non_text_input() {
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("unused");
        req.input = Value::Audio(Audio {
            data: Buffer::from_vec(vec![]),
            sample_rate: 16_000,
            channels: 1,
            sample_format: "f32".into(),
        });
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn embed_rejects_mismatched_requested_space() {
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("hello");
        req.space = Some(EmbeddingSpace {
            revision: "sha256:bb".into(),
            ..space_768_l2()
        });
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_rejects_backend_dim_mismatch() {
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 512])),
            space_768_l2(),
        );
        let err = adapter.embed(text_req("hi")).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl EmbedBackend for FailingBackend {
            fn run(
                &self,
                _text: String,
                _task: EmbedTask,
                _target_dim: Option<u32>,
            ) -> core::result::Result<Vec<f32>, String> {
                Err("simulated failure".into())
            }
        }
        let adapter =
            LlamaCppEmbedAdapter::new(Box::new(FailingBackend), space_768_l2());
        let err = adapter.embed(text_req("x")).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated failure"), "got {msg:?}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn embed_rejects_bad_task_string() {
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("x");
        req.options = req
            .options
            .with_param("task", serde_json::Value::String("not-a-task".into()));
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn nomic_task_prefix_maps_the_four_arms() {
        // Documents the prefix convention llama.cpp callers get
        // when `prepend_task_prefix: true` is set.  Pin the exact
        // strings so a downstream nomic-embed / e5 consumer can
        // rely on them.
        assert_eq!(nomic_task_prefix(EmbedTask::Document), "search_document: ");
        assert_eq!(nomic_task_prefix(EmbedTask::Query), "search_query: ");
        assert_eq!(
            nomic_task_prefix(EmbedTask::Classification),
            "classification: "
        );
        assert_eq!(nomic_task_prefix(EmbedTask::Clustering), "clustering: ");
    }

    #[test]
    fn other_operations_still_return_no_match() {
        use cognition_capability_api::request::ClassifyRequest;
        let adapter = LlamaCppEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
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
}
