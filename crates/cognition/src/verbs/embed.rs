//! `embed` — text embeddings.  A.2.3 target — wired to a
//! caller-supplied [`Embedder`] backend.
//!
//! # Delegation shape
//!
//! Unlike `generate` (which delegates to `cognition_llm`) and
//! `transcribe` (which delegates to
//! `cognition_audio::SpeechRecognizer`), the embedding lanes
//! in-tree today (`embed-e5-component`, `embed-component`,
//! `gliner-component`) are wasm components hosted through
//! wasmtime — there is no native Rust embedding trait to
//! delegate through.  So this verb defines its own [`Embedder`]
//! trait; the caller plugs an implementation that drives their
//! chosen lane.
//!
//! Callers with a wasmtime-hosted embedding lane wrap the
//! host in an `Embedder` impl.  Callers with a native
//! embedding library (e.g. `rust-bert`, `candle-transformers`)
//! wrap that.  Both compose the same way against
//! `cognition::embed()`.

use crate::error::CognitionError;
use async_trait::async_trait;
use cognition_text_types::{Embedding, Text};
use std::sync::Arc;

/// Embedding backend.  Implementers wire in e5 / nomic / gliner
/// / a cloud embedding service / etc.  Sync — the surface
/// dispatches on [`tokio::task::spawn_blocking`] so blocking
/// implementers don't stall the caller's runtime.
pub trait Embedder: Send + Sync + std::fmt::Debug {
    /// Produce an [`Embedding`] for `text` under `model`.  The
    /// returned embedding's `model` field should identify the
    /// underlying model in whatever form the backend prefers
    /// (a name, a SHA-256 digest, a TRI, etc.).
    ///
    /// `normalize == true` requests an L2-normalized vector;
    /// backends that always normalize can ignore the flag.
    fn embed(&self, text: &Text, model: &str, normalize: bool) -> Result<Embedding, String>;
}

/// Async convenience wrapper for callers whose backend is
/// already async — implement this instead of [`Embedder`] and
/// the verb will `.await` your call directly rather than going
/// through `spawn_blocking`.
#[async_trait]
pub trait AsyncEmbedder: Send + Sync + std::fmt::Debug {
    async fn embed(
        &self,
        text: &Text,
        model: &str,
        normalize: bool,
    ) -> Result<Embedding, String>;
}

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(e: Arc<dyn cognition::Embedder>) -> Result<(), cognition::CognitionError> {
/// # let t: cognition_text_types::Text = todo!();
/// let v = cognition::embed()
///     .backend(e)
///     .text(t)
///     .model("e5-small")
///     .run()
///     .await?;
/// # let _ = v;
/// # Ok(())
/// # }
/// ```
pub fn embed() -> EmbedBuilder {
    EmbedBuilder::default()
}

/// Builder for the embed verb.
#[derive(Default, Clone)]
pub struct EmbedBuilder {
    backend: Option<EmbedBackend>,
    text: Option<Text>,
    model: Option<String>,
    normalize: Option<bool>,
}

/// Internal backend enum — either sync (dispatched via
/// spawn_blocking) or async (awaited directly).
#[derive(Clone)]
enum EmbedBackend {
    Sync(Arc<dyn Embedder>),
    Async(Arc<dyn AsyncEmbedder>),
}

impl std::fmt::Debug for EmbedBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sync(_) => f.write_str("Sync(<Embedder>)"),
            Self::Async(_) => f.write_str("Async(<AsyncEmbedder>)"),
        }
    }
}

impl std::fmt::Debug for EmbedBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbedBuilder")
            .field("backend", &self.backend)
            .field("has_text", &self.text.is_some())
            .field("model", &self.model)
            .field("normalize", &self.normalize)
            .finish_non_exhaustive()
    }
}

impl EmbedBuilder {
    /// Sync backend.  Required (unless [`Self::async_backend`]
    /// was called instead).
    pub fn backend(mut self, backend: Arc<dyn Embedder>) -> Self {
        self.backend = Some(EmbedBackend::Sync(backend));
        self
    }

    /// Async backend.  Required (unless [`Self::backend`] was
    /// called instead).
    pub fn async_backend(mut self, backend: Arc<dyn AsyncEmbedder>) -> Self {
        self.backend = Some(EmbedBackend::Async(backend));
        self
    }

    /// The text to embed.  Required.
    pub fn text(mut self, text: Text) -> Self {
        self.text = Some(text);
        self
    }

    /// The embedding model name.  Required.
    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model = Some(name.into());
        self
    }

    /// L2-normalize the returned vector.  Default: true.
    pub fn normalize(mut self, on: bool) -> Self {
        self.normalize = Some(on);
        self
    }

    /// Execute.
    pub async fn run(self) -> Result<Embedding, CognitionError> {
        let backend = self
            .backend
            .ok_or(CognitionError::MissingField { field: "backend" })?;
        let text = self.text.ok_or(CognitionError::MissingField { field: "text" })?;
        let model = self.model.ok_or(CognitionError::MissingField { field: "model" })?;
        let normalize = self.normalize.unwrap_or(true);

        match backend {
            EmbedBackend::Sync(b) => {
                let model = model.clone();
                tokio::task::spawn_blocking(move || b.embed(&text, &model, normalize))
                    .await
                    .map_err(|e| CognitionError::Custom(format!("embed task panicked: {e}")))?
                    .map_err(CognitionError::Custom)
            }
            EmbedBackend::Async(b) => b
                .embed(&text, &model, normalize)
                .await
                .map_err(CognitionError::Custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_text() -> Text {
        Text {
            content: "hello".into(),
            language: "en".into(),
        }
    }

    #[derive(Debug)]
    struct ConstantEmbedder;
    impl Embedder for ConstantEmbedder {
        fn embed(&self, _t: &Text, model: &str, normalize: bool) -> Result<Embedding, String> {
            Ok(Embedding {
                values: if normalize {
                    vec![1.0, 0.0, 0.0]
                } else {
                    vec![7.0, 0.0, 0.0]
                },
                model: model.into(),
            })
        }
    }

    #[derive(Debug)]
    struct AsyncConstantEmbedder;
    #[async_trait]
    impl AsyncEmbedder for AsyncConstantEmbedder {
        async fn embed(
            &self,
            _t: &Text,
            model: &str,
            _normalize: bool,
        ) -> Result<Embedding, String> {
            Ok(Embedding {
                values: vec![0.5, 0.5, 0.5, 0.5],
                model: model.into(),
            })
        }
    }

    #[derive(Debug)]
    struct BoomEmbedder;
    impl Embedder for BoomEmbedder {
        fn embed(&self, _t: &Text, _m: &str, _n: bool) -> Result<Embedding, String> {
            Err("mock backend failure".into())
        }
    }

    #[tokio::test]
    async fn missing_backend_surfaces_missing_field() {
        let err = embed().text(sample_text()).model("e5").run().await.unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "backend" }));
    }

    #[tokio::test]
    async fn missing_text_surfaces_missing_field() {
        let err = embed()
            .backend(Arc::new(ConstantEmbedder))
            .model("e5")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "text" }));
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let err = embed()
            .backend(Arc::new(ConstantEmbedder))
            .text(sample_text())
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "model" }));
    }

    #[tokio::test]
    async fn sync_backend_returns_expected_embedding() {
        let e = embed()
            .backend(Arc::new(ConstantEmbedder))
            .text(sample_text())
            .model("e5")
            .run()
            .await
            .unwrap();
        assert_eq!(e.values, vec![1.0, 0.0, 0.0]);
        assert_eq!(e.model, "e5");
    }

    #[tokio::test]
    async fn normalize_flag_reaches_backend() {
        let e = embed()
            .backend(Arc::new(ConstantEmbedder))
            .text(sample_text())
            .model("e5")
            .normalize(false)
            .run()
            .await
            .unwrap();
        assert_eq!(e.values, vec![7.0, 0.0, 0.0]);
    }

    #[tokio::test]
    async fn async_backend_returns_expected_embedding() {
        let e = embed()
            .async_backend(Arc::new(AsyncConstantEmbedder))
            .text(sample_text())
            .model("e5-async")
            .run()
            .await
            .unwrap();
        assert_eq!(e.values.len(), 4);
        assert_eq!(e.model, "e5-async");
    }

    #[tokio::test]
    async fn backend_error_surfaces_as_custom() {
        let err = embed()
            .backend(Arc::new(BoomEmbedder))
            .text(sample_text())
            .model("e5")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::Custom(s) if s.contains("mock backend failure")));
    }
}
