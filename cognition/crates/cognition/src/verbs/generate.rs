//! `generate` — text generation (chat / completion).  A.2.4
//! target — wired to [`cognition_llm::Cognition`].
//!
//! The caller supplies a pre-built [`cognition_llm::Cognition`]
//! (engine + resolver already plugged in) via
//! [`GenerateBuilder::with_runtime`]; the verb only encodes the
//! turn-taking and option pass-through.
//!
//! Sync inside — the LLM engine SPI is sync — but async on the
//! surface, so callers can await without blocking their runtime;
//! the sync core runs on [`tokio::task::spawn_blocking`].

use crate::error::CognitionError;
use cognition_llm::{
    Cognition, ChatBuilder, GenerationEvent, GenerationOptions, LoadedModel, Message, Role,
};
use futures_core::Stream;
use std::pin::Pin;
use std::sync::Arc;
use tokio_stream::wrappers::UnboundedReceiverStream;

/// Pinned-box token stream returned by
/// [`ChatSession::user_stream`].  Each item is one text piece as
/// it comes off the underlying engine (either a
/// `GenerationEvent::Text` chunk or a UTF-8-decodable
/// `GenerationEvent::Token` piece).  The stream ends when the
/// generation emits `GenerationEvent::Finish` or terminates.
pub type TokenStream =
    Pin<Box<dyn Stream<Item = Result<String, CognitionError>> + Send>>;

/// Pinned-box structured event stream returned by
/// [`ChatSession::user_events`].  Yields every
/// [`GenerationEvent`] the underlying engine emits — text
/// pieces, tokens, tool-call fragments, tool-call terminals,
/// usage, and the final `Finish`.  This is the surface
/// consumers who need tool-call visibility route through:
/// OpenAI-style `/v1/chat/completions` streaming with function
/// calls, agent loops, realtime bridges.
///
/// Consumers who only need concatenated text use
/// [`ChatSession::user`] (buffered) or
/// [`ChatSession::user_stream`] (text-only stream).
pub type EventStream =
    Pin<Box<dyn Stream<Item = Result<GenerationEvent, CognitionError>> + Send>>;

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(cog: Arc<cognition_llm::Cognition>) -> Result<(), cognition::CognitionError> {
/// let mut chat = cognition::generate()
///     .runtime(cog)
///     .model("tg:model/mock/echo")
///     .system("You are a helpful assistant.")
///     .max_tokens(256)
///     .session()
///     .await?;
/// let reply = chat.user("what is the capital of France?").await?;
/// # let _ = reply;
/// # Ok(())
/// # }
/// ```
pub fn generate() -> GenerateBuilder {
    GenerateBuilder::default()
}

/// Builder for the generate verb.
#[derive(Debug, Default, Clone)]
pub struct GenerateBuilder {
    runtime: Option<Arc<Cognition>>,
    model: Option<String>,
    system: Option<String>,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    seed: Option<u64>,
}

impl GenerateBuilder {
    /// The [`Cognition`] runtime to delegate through.  Owns the
    /// engine + resolver.  Required.
    pub fn runtime(mut self, cog: Arc<Cognition>) -> Self {
        self.runtime = Some(cog);
        self
    }

    /// The generation model name / TRI.  Passed through to
    /// [`cognition_llm::Cognition::model`].  Required.
    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model = Some(name.into());
        self
    }

    /// System prompt applied at session open.  Optional.
    pub fn system(mut self, prompt: impl Into<String>) -> Self {
        self.system = Some(prompt.into());
        self
    }

    /// Maximum tokens per response.  Default: engine-side default.
    pub fn max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = Some(n);
        self
    }

    /// Sampling temperature.
    pub fn temperature(mut self, t: f32) -> Self {
        self.temperature = Some(t);
        self
    }

    /// Top-p (nucleus) sampling threshold.  Note: not yet
    /// threaded through cognition-llm's [`GenerationOptions`];
    /// stored for a forward-compatible surface.
    pub fn top_p(mut self, p: f32) -> Self {
        self.top_p = Some(p);
        self
    }

    /// RNG seed for reproducible sampling.
    pub fn seed(mut self, s: u64) -> Self {
        self.seed = Some(s);
        self
    }

    /// Open a stateful [`ChatSession`].
    ///
    /// Loads the model through the supplied [`Cognition`]
    /// runtime.  The system prompt (if any) is remembered on the
    /// session and prepended to every turn's message list.
    pub async fn session(self) -> Result<ChatSession, CognitionError> {
        let runtime = self
            .runtime
            .ok_or(CognitionError::MissingField { field: "runtime" })?;
        let model_name = self.model.ok_or(CognitionError::MissingField { field: "model" })?;

        // Build the base generation options once.
        let mut options = GenerationOptions::default();
        if let Some(n) = self.max_tokens {
            options.max_output_tokens = Some(n);
        }
        if let Some(t) = self.temperature {
            options.temperature = Some(t);
        }
        if let Some(s) = self.seed {
            options.seed = Some(s);
        }

        // History seeded with the optional system turn.
        let mut history = Vec::new();
        if let Some(sys) = self.system {
            history.push(Message::text(Role::System, sys));
        }

        // .load() is sync — hop to a blocking thread so we don't
        // stall the caller's async runtime.
        let model_ref = model_name.clone();
        let cog_for_load = runtime.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            cog_for_load.model(model_ref).load()
        })
        .await
        .map_err(|e| CognitionError::Custom(format!("load task panicked: {e}")))?
        .map_err(|e| CognitionError::ModelNotFound {
            name: model_name,
            reason: e.to_string(),
        })?;

        Ok(ChatSession {
            model: Arc::new(loaded),
            history,
            options,
        })
    }
}

/// A stateful chat session.
///
/// Turn history accumulates across `.user()` calls so subsequent
/// turns see prior context.  Under the hood each `.user()`
/// opens a fresh [`cognition_llm::Session`], hands the whole
/// history in, drains to `Finish`, and appends the assistant
/// reply to the history for the next turn.
pub struct ChatSession {
    model: Arc<LoadedModel>,
    history: Vec<Message>,
    options: GenerationOptions,
}

impl std::fmt::Debug for ChatSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatSession")
            .field("history_len", &self.history.len())
            .finish_non_exhaustive()
    }
}

impl ChatSession {
    /// Send the next user turn and await the concatenated
    /// assistant reply.  Blocks until the generation reaches
    /// its terminal `Finish` event, then commits the reply to
    /// session history.  See [`ChatSession::user_stream`] for
    /// the token-stream variant.
    pub async fn user(&mut self, prompt: impl Into<String>) -> Result<String, CognitionError> {
        self.history.push(Message::text(Role::User, prompt.into()));

        let messages = self.history.clone();
        let options = self.options.clone();
        let model = self.model.clone();

        let reply = tokio::task::spawn_blocking(move || -> Result<String, CognitionError> {
            let builder: ChatBuilder<'_> = model.chat().with_options(options);
            let builder = messages.into_iter().fold(builder, push_message);
            let mut gen = builder
                .generate()
                .map_err(|e| CognitionError::Custom(e.to_string()))?;
            let mut out = String::new();
            loop {
                let ev = gen.next().map_err(|e| CognitionError::Custom(e.to_string()))?;
                match ev {
                    Some(GenerationEvent::Text(t)) => out.push_str(&t.text),
                    Some(GenerationEvent::Token(tk)) => {
                        if let Ok(s) = std::str::from_utf8(&tk.piece) {
                            out.push_str(s);
                        }
                    }
                    Some(GenerationEvent::Finish(_)) => break,
                    Some(_) => {}
                    None => break,
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| CognitionError::Custom(format!("generate task panicked: {e}")))??;

        self.history.push(Message::text(Role::Assistant, reply.clone()));
        Ok(reply)
    }

    /// Send the next user turn and return a stream of text
    /// pieces as they come off the engine.
    ///
    /// Each yielded item is one UTF-8 text piece — a
    /// `GenerationEvent::Text` chunk, or a UTF-8-decodable
    /// piece of a `GenerationEvent::Token` event (raw non-UTF-8
    /// token bytes are dropped, matching [`Self::user`]).  The
    /// stream ends when generation reaches its terminal
    /// `Finish` event; a `GenerationError` mid-stream surfaces
    /// as an `Err(_)` item and the stream ends.
    ///
    /// History semantics: the user prompt is pushed onto
    /// `history` synchronously (so subsequent chat turns see
    /// it), but the assistant reply is NOT committed
    /// automatically — partial streams shouldn't corrupt
    /// context.  Callers who want the reply on history call
    /// [`Self::commit_assistant`] with the accumulated text
    /// after the stream drains.
    ///
    /// SSE-style consumers (openai-server's verb handler,
    /// browser realtime bridges) pipe this stream directly onto
    /// their wire chunks.
    pub fn user_stream(&mut self, prompt: impl Into<String>) -> TokenStream {
        self.history.push(Message::text(Role::User, prompt.into()));

        let messages = self.history.clone();
        let options = self.options.clone();
        let model = self.model.clone();

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<String, CognitionError>>();

        tokio::task::spawn_blocking(move || {
            let builder: ChatBuilder<'_> = model.chat().with_options(options);
            let builder = messages.into_iter().fold(builder, push_message);
            let mut gen = match builder.generate() {
                Ok(g) => g,
                Err(e) => {
                    let _ = tx.send(Err(CognitionError::Custom(e.to_string())));
                    return;
                }
            };
            loop {
                match gen.next() {
                    Ok(Some(GenerationEvent::Text(t))) => {
                        if tx.send(Ok(t.text)).is_err() {
                            break;
                        }
                    }
                    Ok(Some(GenerationEvent::Token(tk))) => {
                        if let Ok(s) = std::str::from_utf8(&tk.piece) {
                            if tx.send(Ok(s.to_string())).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Some(GenerationEvent::Finish(_))) => break,
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(CognitionError::Custom(e.to_string())));
                        break;
                    }
                }
            }
        });

        Box::pin(UnboundedReceiverStream::new(rx))
    }

    /// Send the next user turn and return a stream of structured
    /// [`GenerationEvent`]s as they come off the engine.
    ///
    /// This is the tool-call-aware sibling of
    /// [`Self::user_stream`].  Where `user_stream` collapses
    /// every event down to text pieces, `user_events` surfaces
    /// the full underlying stream — text, token, tool-call
    /// fragments, tool-call terminals, usage, finish.
    ///
    /// SSE-style consumers (openai-server's verb handler with
    /// tool-call support, realtime bridges) subscribe to this
    /// and demultiplex per event kind.
    ///
    /// History semantics: identical to [`Self::user_stream`] —
    /// the user prompt is pushed onto `history` synchronously,
    /// the assistant reply is NOT committed automatically.
    /// After draining, callers assemble the reply from Text /
    /// Token events (matching `user_stream`) or the tool-call
    /// arguments (per their own tool-call routing convention)
    /// and call [`Self::commit_assistant`] with the final text.
    pub fn user_events(&mut self, prompt: impl Into<String>) -> EventStream {
        self.history.push(Message::text(Role::User, prompt.into()));

        let messages = self.history.clone();
        let options = self.options.clone();
        let model = self.model.clone();

        let (tx, rx) =
            tokio::sync::mpsc::unbounded_channel::<Result<GenerationEvent, CognitionError>>();

        tokio::task::spawn_blocking(move || {
            let builder: ChatBuilder<'_> = model.chat().with_options(options);
            let builder = messages.into_iter().fold(builder, push_message);
            let mut gen = match builder.generate() {
                Ok(g) => g,
                Err(e) => {
                    let _ = tx.send(Err(CognitionError::Custom(e.to_string())));
                    return;
                }
            };
            loop {
                match gen.next() {
                    Ok(Some(ev)) => {
                        let is_finish = matches!(ev, GenerationEvent::Finish(_));
                        if tx.send(Ok(ev)).is_err() {
                            break;
                        }
                        if is_finish {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(CognitionError::Custom(e.to_string())));
                        break;
                    }
                }
            }
        });

        Box::pin(UnboundedReceiverStream::new(rx))
    }

    /// Commit an assistant reply to session history.  Called
    /// after draining a [`Self::user_stream`] to preserve the
    /// reply for subsequent turns.  Idempotent: multiple calls
    /// append multiple assistant turns (rarely what a caller
    /// wants — pass the fully-accumulated reply once).
    pub fn commit_assistant(&mut self, reply: impl Into<String>) {
        self.history.push(Message::text(Role::Assistant, reply.into()));
    }

    /// Read-only accessor for the current message history.
    /// Useful for callers that want to snapshot the session
    /// for persistence, diagnostics, or replay.
    pub fn history(&self) -> &[Message] {
        &self.history
    }
}

/// Fold helper — [`ChatBuilder`] takes messages via role-named
/// methods; we replay one at a time.
fn push_message(builder: ChatBuilder<'_>, msg: Message) -> ChatBuilder<'_> {
    builder.message(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::{MockEngine, Registry, StaticResolver};

    fn mock_runtime() -> Arc<Cognition> {
        Arc::new(Cognition::from_registry(Registry::new(
            Arc::new(MockEngine::new()),
            Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
        )))
    }

    #[tokio::test]
    async fn missing_runtime_surfaces_missing_field() {
        let err = generate().model("tg:model/mock/x").session().await.unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "runtime" }));
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let err = generate()
            .runtime(mock_runtime())
            .session()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "model" }));
    }

    #[tokio::test]
    async fn single_turn_returns_mock_echo() {
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(4)
            .session()
            .await
            .unwrap();
        let reply = chat.user("hello world foo bar").await.unwrap();
        // MockEngine echoes the tokenized user turn.
        assert!(reply.contains("hello"));
        assert!(reply.contains("bar"));
    }

    #[tokio::test]
    async fn multi_turn_appends_history() {
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .system("be helpful")
            .max_tokens(2)
            .session()
            .await
            .unwrap();
        let _r1 = chat.user("one two three").await.unwrap();
        let _r2 = chat.user("four five six").await.unwrap();
        // system + user1 + asst1 + user2 + asst2 = 5 messages.
        assert_eq!(chat.history.len(), 5);
        assert_eq!(chat.history[0].role, Role::System);
        assert_eq!(chat.history[1].role, Role::User);
        assert_eq!(chat.history[2].role, Role::Assistant);
        assert_eq!(chat.history[3].role, Role::User);
        assert_eq!(chat.history[4].role, Role::Assistant);
    }

    #[tokio::test]
    async fn max_tokens_caps_reply() {
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(1)
            .session()
            .await
            .unwrap();
        let reply = chat.user("alpha beta gamma delta").await.unwrap();
        // MockEngine emits one token per whitespace-split piece; cap of 1 → 1 word.
        assert_eq!(reply.split_whitespace().count(), 1);
    }

    #[tokio::test]
    async fn user_stream_yields_pieces_matching_user_reply() {
        use futures_util::StreamExt;
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(3)
            .session()
            .await
            .unwrap();
        let mut stream = chat.user_stream("one two three four five");
        let mut assembled = String::new();
        let mut piece_count = 0;
        while let Some(item) = stream.next().await {
            let piece = item.unwrap();
            piece_count += 1;
            assembled.push_str(&piece);
        }
        // MockEngine emits one Text event per token; cap of 3 → 3 pieces.
        assert_eq!(piece_count, 3);
        assert!(assembled.contains("one"));
        assert!(assembled.contains("two"));
        assert!(assembled.contains("three"));
    }

    #[tokio::test]
    async fn user_stream_pushes_user_but_not_assistant_to_history() {
        use futures_util::StreamExt;
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(2)
            .session()
            .await
            .unwrap();
        assert!(chat.history().is_empty());
        let mut s = chat.user_stream("hello world");
        while s.next().await.is_some() {}
        drop(s);
        // History: user turn present; assistant turn is NOT
        // auto-committed on stream (partial streams shouldn't
        // corrupt history).
        assert_eq!(chat.history().len(), 1);
        assert_eq!(chat.history()[0].role, Role::User);
    }

    #[tokio::test]
    async fn user_events_yields_text_events_and_terminal_finish() {
        use cognition_llm::GenerationEvent;
        use futures_util::StreamExt;
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(2)
            .session()
            .await
            .unwrap();
        let mut stream = chat.user_events("alpha beta gamma");
        let mut text_events = 0;
        let mut saw_finish = false;
        while let Some(item) = stream.next().await {
            match item.unwrap() {
                GenerationEvent::Text(_) => text_events += 1,
                GenerationEvent::Token(_) => text_events += 1,
                GenerationEvent::Finish(_) => {
                    saw_finish = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(text_events >= 1, "expected at least one text event");
        assert!(saw_finish, "expected a terminal Finish event");
    }

    #[tokio::test]
    async fn user_events_pushes_user_but_not_assistant_to_history() {
        use futures_util::StreamExt;
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(2)
            .session()
            .await
            .unwrap();
        assert!(chat.history().is_empty());
        let mut s = chat.user_events("hello world");
        while s.next().await.is_some() {}
        drop(s);
        assert_eq!(chat.history().len(), 1);
        assert_eq!(chat.history()[0].role, Role::User);
    }

    #[tokio::test]
    async fn commit_assistant_appends_reply_to_history() {
        use futures_util::StreamExt;
        let mut chat = generate()
            .runtime(mock_runtime())
            .model("tg:model/mock/echo@sha256:0")
            .max_tokens(2)
            .session()
            .await
            .unwrap();
        let mut assembled = String::new();
        {
            let mut s = chat.user_stream("hello world");
            while let Some(item) = s.next().await {
                assembled.push_str(&item.unwrap());
            }
        }
        chat.commit_assistant(assembled.clone());
        assert_eq!(chat.history().len(), 2);
        assert_eq!(chat.history()[0].role, Role::User);
        assert_eq!(chat.history()[1].role, Role::Assistant);
    }
}
