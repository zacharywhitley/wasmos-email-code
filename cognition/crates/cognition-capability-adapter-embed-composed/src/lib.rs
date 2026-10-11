//! First in-tree implementer of the [`Cognition`] trait: an
//! adapter that dispatches [`EmbedRequest`] through the shipped
//! composed-wasm embedder pipeline
//! ([`embed_component_wasmos_linked::run_embed`]) and returns an
//! [`Embedding`] stamped with a declared [`EmbeddingSpace`].
//!
//! The trait's default `embed` impl returns
//! [`CapabilityError::NoMatch`]; this crate is the smallest
//! working proof that the capability API can route to a real
//! runtime engine, and it sets the pattern for the remaining
//! adapters (embed × llama.cpp, detect × ORT, segment × ORT,
//! classify × wasi-nn, ...).
//!
//! # Shape
//!
//! ```no_run
//! use std::path::PathBuf;
//! use cognition_capability_adapter_embed_composed::ComposedEmbedAdapter;
//! use cognition_capability_api::prelude::*;
//!
//! let space = EmbeddingSpace {
//!     model: "teg:model/nomic/nomic-embed-text-v1.5".into(),
//!     revision: "sha256:…".into(),
//!     dimension: 768,
//!     normalization: Normalization::L2,
//! };
//! let adapter = ComposedEmbedAdapter::composed_wasm(
//!     PathBuf::from("target/wasm32-wasip1/release/embed.composed.wasm"),
//!     PathBuf::from("/path/to/nomic-embed-text-v1.5"),
//!     space,
//! );
//! let out: Embedding = adapter.embed(EmbedRequest {
//!     input: Value::Text(Text { content: "hello".into(), language: None }),
//!     model: None,
//!     options: InvocationOptions::default(),
//!     space: None,
//! })?;
//! # Ok::<(), CapabilityError>(())
//! ```
//!
//! # Invariants enforced
//!
//! * Non-[`Value::Text`] input → [`CapabilityError::InputMismatch`].
//! * `EmbedRequest.space` set but incompatible with the adapter's
//!   declared space → [`CapabilityError::Invariant`] (spec §9).
//! * Runtime returns a vector whose length doesn't match the
//!   declared `dimension` → [`CapabilityError::Invariant`] — the
//!   [`EmbeddingSpace`] is load-bearing and we refuse to stamp a
//!   mismatched space onto a returned vector.
//!
//! # Options parameters read
//!
//! * `"task"` — string, one of `"document" | "query" |
//!   "classification" | "clustering"`.  Default `"document"`.
//! * `"target-dimension"` — u32, matryoshka truncation dim.
//!   Default: full-width vector.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::EmbedRequest,
    result::{Embedding, EmbeddingSpace},
    value::{Buffer, Tensor, Value},
    CapabilityError, Cognition, Result,
};

/// Task-prefix hint understood by the underlying embedder — the
/// four values every nomic / e5 / instructor-style text embedder
/// currently declares.  Mirrors the WIT `embed-task` variant the
/// composed embedder guest exposes.
///
/// Adapters MAY accept additional task strings via
/// [`crate::CapabilityError::InputMismatch`] fallthrough; the four
/// documented here are the ones the shipped
/// `embed.composed.wasm` guest actually consumes.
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

/// The concrete embedding substrate behind
/// [`ComposedEmbedAdapter`].  Extracted as a trait so unit tests
/// can drive the adapter's type-marshalling path without producing
/// a composed wasm + model bundle on disk.
pub trait EmbedBackend: Send + Sync {
    /// Run the embedding.  Returns the raw f32 vector — the
    /// adapter wraps this in an [`Embedding`] with the declared
    /// [`EmbeddingSpace`].
    fn run(
        &self,
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String>;
}

/// Default backend — dispatches through the shipped
/// [`embed_component_wasmos_linked::run_embed`] path (composed
/// wasm + wasmos-runtime + ORT under wasmos-host-primitives).
///
/// Feature-gated on `composed-wasm` (default-on).  Turn the
/// feature off to depend on this crate without pulling the ORT +
/// wasmtime dep chain — useful when composing a custom
/// [`EmbedBackend`].
#[cfg(feature = "composed-wasm")]
pub struct ComposedWasmBackend {
    /// Path to `embed.composed.wasm` (or equivalent) — the
    /// composed embedder produced by `scripts/compose.sh`.
    pub component_wasm: std::path::PathBuf,
    /// Directory the composed component preopens read-only at
    /// `/models`.  Layout: `<model_dir>/<bundle-name>/{model.onnx,
    /// tokenizer.json}`; the embedder guest names its own bundle
    /// subdir.
    pub model_dir: std::path::PathBuf,
}

#[cfg(feature = "composed-wasm")]
impl EmbedBackend for ComposedWasmBackend {
    fn run(
        &self,
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String> {
        let inner_task = match task {
            EmbedTask::Document => embed_component_wasmos_linked::EmbedTask::Document,
            EmbedTask::Query => embed_component_wasmos_linked::EmbedTask::Query,
            EmbedTask::Classification => embed_component_wasmos_linked::EmbedTask::Classification,
            EmbedTask::Clustering => embed_component_wasmos_linked::EmbedTask::Clustering,
        };
        let req = embed_component_wasmos_linked::EmbedRequest {
            component_wasm: self.component_wasm.clone(),
            model_dir: self.model_dir.clone(),
            text,
            task: inner_task,
            target_dim,
        };
        embed_component_wasmos_linked::run_embed(&req)
            .map(|r| r.vector)
            .map_err(|e| format!("{e:#}"))
    }
}

/// Adapter that implements [`Cognition::embed`] via a pluggable
/// [`EmbedBackend`].
pub struct ComposedEmbedAdapter {
    backend: Box<dyn EmbedBackend>,
    space: EmbeddingSpace,
}

impl ComposedEmbedAdapter {
    /// Construct the adapter from a caller-supplied backend + the
    /// [`EmbeddingSpace`] this adapter emits into.  Every returned
    /// [`Embedding`] carries this space verbatim.
    pub fn new(backend: Box<dyn EmbedBackend>, space: EmbeddingSpace) -> Self {
        Self { backend, space }
    }

    /// Convenience constructor for the default composed-wasm
    /// backend.  Equivalent to
    /// `Self::new(Box::new(ComposedWasmBackend { component_wasm,
    /// model_dir }), space)`.  Feature-gated on `composed-wasm`
    /// (default-on).
    #[cfg(feature = "composed-wasm")]
    pub fn composed_wasm(
        component_wasm: std::path::PathBuf,
        model_dir: std::path::PathBuf,
        space: EmbeddingSpace,
    ) -> Self {
        Self::new(
            Box::new(ComposedWasmBackend { component_wasm, model_dir }),
            space,
        )
    }

    /// The [`EmbeddingSpace`] this adapter stamps onto every
    /// returned [`Embedding`].
    pub fn space(&self) -> &EmbeddingSpace {
        &self.space
    }
}

impl Cognition for ComposedEmbedAdapter {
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

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        result::Normalization,
        value::{Audio, Text},
    };

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<(String, EmbedTask, Option<u32>)>>>;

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
            model: "teg:model/nomic/nomic-embed-text-v1.5".into(),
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
        let adapter = ComposedEmbedAdapter::new(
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
        let adapter = ComposedEmbedAdapter::new(Box::new(backend), space_768_l2());

        adapter.embed(text_req("x")).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.1, EmbedTask::Document);
        assert_eq!(call.2, None);
    }

    #[test]
    fn embed_reads_task_from_options_parameters() {
        let (backend, log) = FixedVectorBackend::new(vec![0.0; 768]);
        let adapter = ComposedEmbedAdapter::new(Box::new(backend), space_768_l2());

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
        let adapter = ComposedEmbedAdapter::new(Box::new(backend), space_768_l2());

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
        let adapter = ComposedEmbedAdapter::new(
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
    fn embed_rejects_mismatched_requested_space_dimension() {
        let adapter = ComposedEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("hello");
        req.space = Some(EmbeddingSpace {
            dimension: 384,
            ..space_768_l2()
        });
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_rejects_mismatched_requested_space_revision() {
        let adapter = ComposedEmbedAdapter::new(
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
    fn embed_matching_requested_space_passes_through() {
        let adapter = ComposedEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("hello");
        req.space = Some(space_768_l2());
        let out = adapter.embed(req).unwrap();
        assert_eq!(out.space, space_768_l2());
    }

    #[test]
    fn embed_rejects_backend_dim_mismatch() {
        // backend returns 512 floats but the declared space is 768
        let adapter = ComposedEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 512])),
            space_768_l2(),
        );
        let err = adapter.embed(text_req("hi")).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_backend_runtime_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl EmbedBackend for FailingBackend {
            fn run(
                &self,
                _text: String,
                _task: EmbedTask,
                _target_dim: Option<u32>,
            ) -> core::result::Result<Vec<f32>, String> {
                Err("simulated backend failure".into())
            }
        }
        let adapter = ComposedEmbedAdapter::new(Box::new(FailingBackend), space_768_l2());
        let err = adapter.embed(text_req("x")).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated backend failure"), "got {msg:?}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn embed_rejects_bad_task_string() {
        let adapter = ComposedEmbedAdapter::new(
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
    fn embed_rejects_bad_target_dimension_type() {
        let adapter = ComposedEmbedAdapter::new(
            Box::new(FixedVectorBackend::just(vec![0.0; 768])),
            space_768_l2(),
        );
        let mut req = text_req("x");
        req.options = req
            .options
            .with_param("target-dimension", serde_json::Value::String("not-a-u32".into()));
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn other_operations_still_return_no_match() {
        use cognition_capability_api::request::ClassifyRequest;
        let adapter = ComposedEmbedAdapter::new(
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
