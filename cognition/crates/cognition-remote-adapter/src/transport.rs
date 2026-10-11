//! The Transport seam — every real remote endpoint (OpenAI,
//! vLLM, Cognition-native) implements this trait; the adapter
//! shell handles trait plumbing + normalization.

use cognition_llm::{
    EmbedOptions, Embedding, EngineError, GenerationError, GenerationEvent, GenerationOptions,
    Message,
};

/// A stream of generation events a transport hands back —
/// pull-based (matches Session::generate's Generation trait).
/// The default `Transport::generate_stream` impl wraps a
/// batch `Vec<GenerationEvent>` as this iterator so every
/// transport gets per-event streaming for free even if its
/// underlying protocol is batch.
pub type EventStream =
    Box<dyn Iterator<Item = Result<GenerationEvent, GenerationError>> + Send>;

/// A remote endpoint that accepts a generation request and
/// returns a completed set of events.
///
/// Phase 1 signature: batch-shaped. Real endpoints stream, but
/// the current cognition_llm SPI's pull-based
/// `Generation::next()` reads from a materialized event queue —
/// the adapter drains that queue into the caller. A follow-on
/// adds `generate_stream` for backends that can hand back a
/// channel/async iterator.
///
/// Handles are owned by the transport (a `remote-request-id` on
/// most APIs); the adapter doesn't need to see them.
pub trait Transport: Send + Sync + std::fmt::Debug {
    /// Human-readable id for logs + engine.id namespace.
    /// `"openai"`, `"vllm"`, `"cognition-native"`, ...
    fn id(&self) -> &str;

    /// Transport version string (protocol + implementation).
    fn version(&self) -> &str;

    /// Model TRIs / names this transport is willing to handle.
    /// Empty = "any model" (the transport figures out routing).
    fn advertised_models(&self) -> Vec<String> {
        Vec::new()
    }

    /// Ship a generation request and materialize the response
    /// as a Cognition GenerationEvent queue. Errors normalize
    /// to `GenerationError` variants per §51 (network → engine
    /// failure, cancelled → cancelled, etc.).
    fn generate(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError>;

    /// Streaming variant — returns an iterator that yields
    /// events one at a time. The RemoteEngine's Generation
    /// resource pulls from this, so a UI observing via
    /// AgentLoop::run_with_observer sees events in real time
    /// (bounded by the transport's own delivery cadence).
    ///
    /// Default impl calls `generate()` and returns the batch
    /// as an iterator — every transport gets pull-based
    /// streaming for free, even batch-only ones. Transports
    /// with native streaming (OpenAI SSE, WebSocket protocols)
    /// override with a real iterator over the wire's chunks.
    fn generate_stream(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<EventStream, GenerationError> {
        let events = self.generate(model, messages, options)?;
        Ok(Box::new(events.into_iter().map(Ok)))
    }

    /// Verify the transport is reachable (`ping` / `health`
    /// endpoint). Default returns `Ok(())`; real transports
    /// override if they can cheaply probe.
    fn ping(&self) -> Result<(), EngineError> {
        Ok(())
    }

    /// Request server-side cancellation of an in-flight
    /// request identified by `request_id`. Optional — default
    /// is a no-op returning `Ok(())` since not every backend
    /// exposes a cancel API. Transports that DO
    /// (OpenAI's `/v1/chat/completions/{id}` DELETE, Anthropic's
    /// stop-request extension) override with a real HTTP call.
    ///
    /// The request id is transport-specific — for OpenAI it's
    /// the `id` field in the response; a client wanting to
    /// cancel needs to have grabbed it from the response stream
    /// first. RemoteGeneration currently only supports local
    /// cancel (drop the iterator + emit Finish(Cancelled));
    /// a follow-on threads request_id through so this method
    /// gets called.
    fn cancel(&self, _request_id: &str) -> Result<(), EngineError> {
        Ok(())
    }

    /// Whether this transport implements `embed`. Default is
    /// `false` — mirrors how `LlmEngine::supports` gates capability
    /// discovery. Real transports that expose `/v1/embeddings`
    /// (OpenAI-compat, vLLM, Cognition-native) override to `true`.
    fn supports_embeddings(&self) -> bool {
        false
    }

    /// Ship an embedding request to the transport's `/embeddings`
    /// (or protocol equivalent) endpoint. Default returns
    /// `EngineError::UnsupportedTask` so a transport that hasn't
    /// implemented embeddings surfaces cleanly through the
    /// RemoteEngine's LlmEngine::embed path.
    ///
    /// The two-token/prompt shape mirrors `LlmEngine::embed` and
    /// OpenAI's `input` field. Text-only — image / audio embedding
    /// input goes through [`Self::embed_multimodal`] instead.
    fn embed(
        &self,
        _model: &str,
        _input: &str,
        _options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        Err(EngineError::UnsupportedTask(format!(
            "transport `{}` does not implement embed()",
            self.id()
        )))
    }

    /// Ship a multimodal embedding request — text, image, or
    /// audio. For CLIP-family transports the image path returns
    /// a vector in the same embedding space as text so text-vs-
    /// image cosine-similarity search works.
    ///
    /// Default impl fans text input back into [`Self::embed`] for
    /// backward compatibility; other input variants surface as
    /// `EngineError::UnsupportedTask`. Transports that support
    /// multimodal embeddings (OpenAI's CLIP-family compatible
    /// endpoints, Cognition-native WebSocket) override this
    /// directly.
    fn embed_multimodal(
        &self,
        model: &str,
        input: &EmbedInput,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        match input {
            EmbedInput::Text(t) => self.embed(model, t, options),
            EmbedInput::Image { .. } => Err(EngineError::UnsupportedTask(format!(
                "transport `{}` does not implement image embeddings",
                self.id()
            ))),
            EmbedInput::Audio { .. } => Err(EngineError::UnsupportedTask(format!(
                "transport `{}` does not implement audio embeddings",
                self.id()
            ))),
        }
    }
}

/// Input to [`Transport::embed_multimodal`]. Text is the
/// common case; Image / Audio unlock CLIP + CLAP family
/// models whose output shares an embedding space across
/// modalities.
///
/// Image / Audio payloads carry inline BYTES (base64-encoded
/// under the OpenAI HTTP wire) + a `mime` hint the server uses
/// to route the decoder. Callers with a URL / remote reference
/// resolve to bytes at the caller layer — this trait deals in
/// content, not references, so transports stay stateless.
#[derive(Clone, Debug)]
pub enum EmbedInput {
    /// UTF-8 text — same as the [`Transport::embed`] path.
    Text(String),
    /// Image bytes + MIME type hint. CLIP-family models return
    /// a vector in the same space as text embeddings.
    Image {
        /// Raw image bytes (PNG, JPEG, WebP, etc.).
        bytes: Vec<u8>,
        /// MIME hint (`image/png`, `image/jpeg`, `image/webp`).
        mime: String,
    },
    /// Audio bytes + MIME type hint. CLAP-family models return
    /// a vector aligned with text embeddings.
    Audio {
        /// Raw audio bytes.
        bytes: Vec<u8>,
        /// MIME hint (`audio/wav`, `audio/mp3`, `audio/flac`).
        mime: String,
    },
}

impl EmbedInput {
    /// Wrap a UTF-8 text prompt.
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    /// Wrap image bytes + MIME type.
    pub fn image(bytes: Vec<u8>, mime: impl Into<String>) -> Self {
        Self::Image {
            bytes,
            mime: mime.into(),
        }
    }

    /// Wrap audio bytes + MIME type.
    pub fn audio(bytes: Vec<u8>, mime: impl Into<String>) -> Self {
        Self::Audio {
            bytes,
            mime: mime.into(),
        }
    }

    /// Short tag for logging / error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Image { .. } => "image",
            Self::Audio { .. } => "audio",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_input_kind_labels() {
        assert_eq!(EmbedInput::text("hi").kind(), "text");
        assert_eq!(EmbedInput::image(vec![0], "image/png").kind(), "image");
        assert_eq!(EmbedInput::audio(vec![0], "audio/wav").kind(), "audio");
    }

    #[test]
    fn embed_input_text_constructor_wraps_string() {
        match EmbedInput::text("hello") {
            EmbedInput::Text(s) => assert_eq!(s, "hello"),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn embed_input_image_constructor_wraps_bytes_and_mime() {
        let e = EmbedInput::image(vec![1, 2, 3], "image/jpeg");
        match e {
            EmbedInput::Image { bytes, mime } => {
                assert_eq!(bytes, vec![1, 2, 3]);
                assert_eq!(mime, "image/jpeg");
            }
            other => panic!("expected Image, got {other:?}"),
        }
    }
}
