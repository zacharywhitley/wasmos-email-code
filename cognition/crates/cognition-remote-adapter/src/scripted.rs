//! `ScriptedTransport` — deterministic mock transport that
//! returns pre-scripted responses. Exists so the adapter shape
//! can be validated end-to-end without networking or a real
//! model.
//!
//! Same role NoopBackend plays for cognition-ggml-adapter:
//! prove the wiring, defer real integration to a follow-on.

use std::sync::Mutex;

use cognition_llm::{
    EmbedOptions, Embedding, EngineError, FinishReason, GenerationError, GenerationEvent,
    GenerationOptions, Message, TextEvent, UsageEvent,
};

use crate::transport::Transport;

/// A pre-scripted response: text emitted per event + how many
/// input/output tokens the transport reports back.
#[derive(Clone, Debug)]
pub struct ScriptedResponse {
    /// Text chunks emitted in order. Each becomes a
    /// `GenerationEvent::Text`.
    pub text_chunks: Vec<String>,
    /// Reported input tokens (usage-event).
    pub input_tokens: u64,
    /// Reported output tokens (usage-event).
    pub output_tokens: u64,
    /// Finish reason at end of stream.
    pub finish: FinishReason,
}

impl Default for ScriptedResponse {
    fn default() -> Self {
        Self {
            text_chunks: vec!["scripted-response".into()],
            input_tokens: 1,
            output_tokens: 1,
            finish: FinishReason::Stop,
        }
    }
}

/// A pre-scripted embedding response.
#[derive(Clone, Debug)]
pub struct ScriptedEmbedding {
    /// The vector the transport returns. Length equals
    /// [`ScriptedEmbedding::dimensions`]; if empty, defaults to
    /// a `[0.0; dimensions]` vector.
    pub vector: Vec<f32>,
    pub dimensions: u32,
    pub input_tokens: u64,
}

impl Default for ScriptedEmbedding {
    fn default() -> Self {
        Self {
            vector: Vec::new(),
            dimensions: 4,
            input_tokens: 0,
        }
    }
}

/// A transport that returns responses from an in-memory queue.
///
/// Push responses via [`ScriptedTransport::enqueue`]; each
/// `generate` call pops the front. When empty, falls back to
/// `ScriptedResponse::default()` so tests don't need to prime
/// every possible call.
#[derive(Debug)]
pub struct ScriptedTransport {
    id: String,
    queue: Mutex<Vec<ScriptedResponse>>,
    embed_queue: Mutex<Vec<ScriptedEmbedding>>,
    embeddings_enabled: bool,
}

impl Default for ScriptedTransport {
    fn default() -> Self {
        Self::new("scripted")
    }
}

impl ScriptedTransport {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            queue: Mutex::new(Vec::new()),
            embed_queue: Mutex::new(Vec::new()),
            embeddings_enabled: false,
        }
    }

    /// Push a scripted response to the back of the queue.
    pub fn enqueue(&self, response: ScriptedResponse) {
        self.queue.lock().expect("scripted queue poisoned").push(response);
    }

    /// Advertise embedding support. When false (default), `embed`
    /// returns `EngineError::UnsupportedTask` — matches the trait
    /// default so tests can distinguish transports that opted in.
    pub fn with_embeddings_enabled(mut self, enabled: bool) -> Self {
        self.embeddings_enabled = enabled;
        self
    }

    /// Push a scripted embedding response.
    pub fn enqueue_embedding(&self, embedding: ScriptedEmbedding) {
        self.embed_queue
            .lock()
            .expect("scripted embed queue poisoned")
            .push(embedding);
    }
}

impl Transport for ScriptedTransport {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        "0.1.0"
    }

    fn generate(
        &self,
        _model: &str,
        _messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        let mut resp = self
            .queue
            .lock()
            .expect("scripted queue poisoned")
            .pop()
            .unwrap_or_default();

        // Honor max_output_tokens by capping the emitted chunks.
        if let Some(cap) = options.max_output_tokens {
            resp.text_chunks.truncate(cap as usize);
            resp.output_tokens = resp.output_tokens.min(cap as u64);
        }

        let mut events: Vec<GenerationEvent> = Vec::with_capacity(resp.text_chunks.len() + 2);
        for text in resp.text_chunks {
            events.push(GenerationEvent::Text(TextEvent { text }));
        }
        events.push(GenerationEvent::Usage(UsageEvent {
            input_tokens: resp.input_tokens,
            output_tokens: resp.output_tokens,
        }));
        events.push(GenerationEvent::Finish(resp.finish));
        Ok(events)
    }

    fn supports_embeddings(&self) -> bool {
        self.embeddings_enabled
    }

    fn embed(
        &self,
        _model: &str,
        _input: &str,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        if !self.embeddings_enabled {
            return Err(EngineError::UnsupportedTask(
                "scripted transport: embeddings disabled — call with_embeddings_enabled(true)".into(),
            ));
        }
        let scripted = self
            .embed_queue
            .lock()
            .expect("scripted embed queue poisoned")
            .pop()
            .unwrap_or_default();
        let dims = scripted.dimensions.max(1);
        let mut vector = if scripted.vector.is_empty() {
            vec![0.0; dims as usize]
        } else {
            let mut v = scripted.vector;
            v.resize(dims as usize, 0.0);
            v
        };
        if options.normalize && !vector.is_empty() {
            let norm: f32 = vector.iter().map(|&v| v * v).sum::<f32>().sqrt();
            if norm > 0.0 {
                for v in &mut vector {
                    *v /= norm;
                }
            }
        }
        Ok(Embedding {
            vector,
            dimensions: dims,
            input_tokens: scripted.input_tokens,
        })
    }
}
