//! §45 Rust API facade — fluent builder over the component
//! SPI.
//!
//! # Shape
//!
//! The spec's example:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use cognition_llm::{
//! #     Cognition, MockEngine, StaticResolver, Registry,
//! # };
//! # let cognition = Cognition::from_registry(Registry::new(
//! #     Arc::new(MockEngine::new()),
//! #     Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
//! # ));
//! let model = cognition
//!     .model("tg:model/mock/echo")
//!     .load()
//!     .expect("model must load");
//!
//! let mut generation = model
//!     .chat()
//!     .user("Explain CQL.")
//!     .generate()
//!     .expect("generation must start");
//!
//! while let Some(event) = generation.next().expect("stream") {
//!     if let cognition_llm::GenerationEvent::Finish(_) = event { break; }
//! }
//! ```
//!
//! For the one-shot case:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use cognition_llm::{Cognition, MockEngine, StaticResolver, Registry};
//! # let cognition = Cognition::from_registry(Registry::new(
//! #     Arc::new(MockEngine::new()),
//! #     Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
//! # ));
//! let answer = cognition
//!     .model("tg:model/mock/echo")
//!     .load()
//!     .expect("load")
//!     .chat_once("Explain CQL.")
//!     .expect("answer");
//! ```
//!
//! Both routes map onto the same underlying SPI —
//! [`Registry::load`] + [`Session::generate`] + [`Generation::next`].
//!
//! # Sync, not async
//!
//! The spec sketches `.await`; the underlying engine SPI is
//! sync. The facade stays sync so it composes with the whole
//! engine stack as-is. An async wrapper is a follow-on that
//! sits on top of this facade; blocking `spawn_blocking` at
//! that layer keeps the sync core small.

use std::sync::Arc;

use crate::engine::{EngineModel, Generation, Session};
use crate::error::{EngineError, GenerationError};
use crate::kv_key::KvKey;
use crate::types::Content;
use crate::prefix_cache::PrefixCache;
use crate::resolver::Registry;
use crate::session_cache;
use crate::speculative::{speculative_generate, SpeculationStats};
use crate::types::{
    GenerationEvent, GenerationOptions, LoadOptions, Message, ModelRef, Role,
    SessionOptions, SpeculativeConfig,
};

/// Top-level entry point — owns a [`Registry`] (engine +
/// resolver) plus default `LoadOptions` / `GenerationOptions`
/// the facade uses when the caller doesn't override.
///
/// A single application typically constructs one `Cognition`
/// at startup and passes it (via `Arc`) into the pieces that
/// need model access.
#[derive(Clone, Debug)]
pub struct Cognition {
    registry: Registry,
    default_load: LoadOptions,
    default_generation: GenerationOptions,
    default_session: SessionOptions,
}

impl Cognition {
    /// Wrap an already-constructed [`Registry`].
    pub fn from_registry(registry: Registry) -> Self {
        Self {
            registry,
            default_load: LoadOptions::default(),
            default_generation: GenerationOptions::default(),
            default_session: SessionOptions::default(),
        }
    }

    /// Set the default [`GenerationOptions`] every chat that
    /// doesn't pin its own inherits.
    pub fn with_default_generation(mut self, options: GenerationOptions) -> Self {
        self.default_generation = options;
        self
    }

    pub fn with_default_load(mut self, options: LoadOptions) -> Self {
        self.default_load = options;
        self
    }

    pub fn with_default_session(mut self, options: SessionOptions) -> Self {
        self.default_session = options;
        self
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Begin a load — returns a [`ModelBuilder`] that can be
    /// customized before `.load()` materializes the model.
    pub fn model(&self, tri: impl Into<String>) -> ModelBuilder<'_> {
        ModelBuilder {
            cognition: self,
            model_ref: ModelRef { tri: tri.into() },
            load: self.default_load.clone(),
        }
    }
}

/// Load-stage builder — set load-time options before the
/// actual `.load()` call.
pub struct ModelBuilder<'a> {
    cognition: &'a Cognition,
    model_ref: ModelRef,
    load: LoadOptions,
}

impl<'a> ModelBuilder<'a> {
    pub fn with_load_options(mut self, options: LoadOptions) -> Self {
        self.load = options;
        self
    }

    /// Actually materialize the model. Returns a
    /// [`LoadedModel`] the caller uses to start chats.
    pub fn load(self) -> Result<LoadedModel, EngineError> {
        let model = self.cognition.registry.load(&self.model_ref, &self.load)?;
        Ok(LoadedModel {
            model,
            session_defaults: self.cognition.default_session.clone(),
            generation_defaults: self.cognition.default_generation.clone(),
        })
    }
}

/// A loaded model, ready to start chats. Holds an owned
/// [`EngineModel`] so the caller can hand it around freely.
pub struct LoadedModel {
    model: Box<dyn EngineModel>,
    session_defaults: SessionOptions,
    generation_defaults: GenerationOptions,
}

impl std::fmt::Debug for LoadedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedModel").finish_non_exhaustive()
    }
}

impl LoadedModel {
    /// Access the underlying [`EngineModel`] for cases the
    /// facade doesn't cover.
    pub fn engine_model(&self) -> &dyn EngineModel {
        self.model.as_ref()
    }

    /// Start a new chat — returns a [`ChatBuilder`] the caller
    /// pushes messages onto before `.generate()`.
    pub fn chat(&self) -> ChatBuilder<'_> {
        ChatBuilder {
            model: self,
            messages: Vec::new(),
            options: self.generation_defaults.clone(),
            session_options: self.session_defaults.clone(),
            cache: None,
            cache_key: None,
            cache_seq_id: None,
            speculative: None,
        }
    }

    /// One-shot chat convenience — sends a single user message
    /// and returns the concatenated response text.
    ///
    /// Every intermediate event is drained internally; token
    /// pieces + Text events are concatenated. For streaming
    /// use `.chat().user(...).generate()` and pull events.
    pub fn chat_once(&self, prompt: impl Into<String>) -> Result<String, GenerationError> {
        let mut gen = self.chat().user(prompt).generate()?;
        let mut out = String::new();
        while let Some(ev) = gen.next()? {
            match ev {
                GenerationEvent::Text(t) => out.push_str(&t.text),
                GenerationEvent::Token(t) => {
                    if let Ok(s) = std::str::from_utf8(&t.piece) {
                        out.push_str(s);
                    }
                }
                GenerationEvent::Finish(_) => break,
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Chat-build stage — accumulate messages + tune options
/// before `.generate()`.
pub struct ChatBuilder<'a> {
    model: &'a LoadedModel,
    messages: Vec<Message>,
    options: GenerationOptions,
    session_options: SessionOptions,
    // §36 KV persistence — optional. When set, `.generate()`
    // warm-loads from the cache before decode and persists the
    // post-decode session state on a successful finish. Miss +
    // persist failures are non-fatal.
    //
    // `cache_seq_id` = None picks the single-seq path
    // (`try_warm_from_cache` / `persist_to_cache`). `Some(id)`
    // picks the multi-seq path
    // (`try_warm_from_cache_seq` / `persist_to_cache_seq`) for
    // branching conversations that persist per sequence id.
    cache: Option<Arc<dyn PrefixCache>>,
    cache_key: Option<KvKey>,
    cache_seq_id: Option<i32>,
    // §34 speculative decoding — optional. When set, `.generate()`
    // opens a session on the drafter model too, routes both
    // sessions through `speculative_generate`, and packages the
    // resulting event stream as a Generation. Backend-agnostic —
    // any pair of LlmEngine sessions works.
    speculative: Option<SpeculativeSetup<'a>>,
}

struct SpeculativeSetup<'a> {
    drafter: &'a LoadedModel,
    config: SpeculativeConfig,
}

impl<'a> ChatBuilder<'a> {
    pub fn system(mut self, text: impl Into<String>) -> Self {
        self.messages.push(Message::text(Role::System, text));
        self
    }

    pub fn user(mut self, text: impl Into<String>) -> Self {
        self.messages.push(Message::text(Role::User, text));
        self
    }

    pub fn assistant(mut self, text: impl Into<String>) -> Self {
        self.messages.push(Message::text(Role::Assistant, text));
        self
    }

    pub fn tool(mut self, text: impl Into<String>) -> Self {
        self.messages.push(Message::text(Role::Tool, text));
        self
    }

    /// Add a raw message — for multimodal content or roles
    /// not covered by the string-based helpers.
    pub fn message(mut self, msg: Message) -> Self {
        self.messages.push(msg);
        self
    }

    pub fn with_options(mut self, options: GenerationOptions) -> Self {
        self.options = options;
        self
    }

    pub fn with_session_options(mut self, options: SessionOptions) -> Self {
        self.session_options = options;
        self
    }

    pub fn max_tokens(mut self, n: u32) -> Self {
        self.options.max_output_tokens = Some(n);
        self
    }

    pub fn temperature(mut self, t: f32) -> Self {
        self.options.temperature = Some(t);
        self
    }

    pub fn seed(mut self, s: u64) -> Self {
        self.options.seed = Some(s);
        self
    }

    /// §36 KV persistence — wire this chat through a shared
    /// [`PrefixCache`] keyed by `key`.
    ///
    /// `.generate()` will warm-load the session from the cache
    /// (exact-match on `key`) before decoding, then persist the
    /// post-decode KV state back into the cache when the
    /// generation finishes via a persistable outcome (`Stop` /
    /// `Length` / `ToolCall` / `ContentFilter`; see
    /// [`session_cache::is_persistable_finish`]). Warm-load and
    /// persist failures are non-fatal — the generation runs
    /// regardless.
    ///
    /// The returned [`Generation`] owns the persist trigger; the
    /// snapshot fires from `.next()` on the terminal event, not
    /// from `Drop`. Callers who cancel or drop mid-stream skip
    /// the persist (correct behavior — partial KV state should
    /// not poison the cache).
    pub fn with_cache(mut self, cache: Arc<dyn PrefixCache>, key: KvKey) -> Self {
        self.cache = Some(cache);
        self.cache_key = Some(key);
        self.cache_seq_id = None;
        self
    }

    /// Multi-seq sibling of [`Self::with_cache`] — routes the
    /// warm-load through [`session_cache::try_warm_from_cache_seq`]
    /// and the post-decode persist through
    /// [`session_cache::persist_to_cache_seq`], both scoped to
    /// `seq_id`.
    ///
    /// Intended for branching-conversation flows: distinct
    /// branches share one session but occupy different sequence
    /// ids. Each branch stores + retrieves its KV state under a
    /// distinct `(key, seq_id)` pair.
    ///
    /// `seq_id == 0` is equivalent to [`Self::with_cache`] on
    /// backends whose `snapshot_seq(0)` / `restore_seq(0)`
    /// delegate to the single-seq methods (the trait default).
    pub fn with_cache_seq(
        mut self,
        cache: Arc<dyn PrefixCache>,
        key: KvKey,
        seq_id: i32,
    ) -> Self {
        self.cache = Some(cache);
        self.cache_key = Some(key);
        self.cache_seq_id = Some(seq_id);
        self
    }

    /// §34 speculative decoding — wire this chat through a
    /// drafter model. `.generate()` opens sessions on both the
    /// target (this builder's `LoadedModel`) and the drafter,
    /// runs [`speculative_generate`] against them, and packages
    /// the accepted-token stream as a [`Generation`].
    ///
    /// The drafter is any [`LoadedModel`] the caller has already
    /// loaded — typically a smaller sibling of the target
    /// (e.g. Qwen3-0.5B drafting Qwen3-4B). Acceptance stats
    /// surface via [`SpeculationStats`] on the returned
    /// [`SpeculativeGeneration`]; call [`stats()`](
    /// SpeculativeGeneration::stats) after the terminal `Finish`
    /// event to read them.
    ///
    /// Not compatible with [`Self::with_cache`] in this cut —
    /// the speculative driver drains both sessions to
    /// completion internally + doesn't hand back a raw
    /// [`Session`] whose post-decode KV can be persisted. Combining
    /// the two is a follow-on that would need the driver to
    /// expose the target's terminal session state.
    pub fn with_speculative(
        mut self,
        drafter: &'a LoadedModel,
        config: SpeculativeConfig,
    ) -> Self {
        self.speculative = Some(SpeculativeSetup { drafter, config });
        self
    }

    /// Start the generation. Opens a fresh session against
    /// the loaded model, hands the accumulated messages +
    /// options in, returns the boxed [`Generation`].
    ///
    /// When [`Self::with_cache`] was called, warm-load runs
    /// before generate and a persist wrapper fires on successful
    /// finish (see [`Self::with_cache`]).
    pub fn generate(self) -> Result<Box<dyn Generation>, GenerationError> {
        // Speculative path — takes precedence over the caching
        // path (they're mutually exclusive; the caching path's
        // KV-persist semantics don't compose with a materialized
        // driver output).
        if let Some(spec) = &self.speculative {
            if self.cache.is_some() {
                return Err(GenerationError::EngineFailure(
                    "ChatBuilder::with_speculative + with_cache are mutually \
                     exclusive in this cut — speculative_generate materializes \
                     both sessions internally and the target's terminal KV is \
                     not exposed for persistence".into(),
                ));
            }
            let mut target: Box<dyn Session> = self
                .model
                .engine_model()
                .create_session(&self.session_options)
                .map_err(|e| GenerationError::EngineFailure(e.to_string()))?;
            let mut drafter: Box<dyn Session> = spec
                .drafter
                .engine_model()
                .create_session(&self.session_options)
                .map_err(|e| GenerationError::EngineFailure(e.to_string()))?;
            // Extract the last-user-text as the prompt the driver
            // sees. `speculative_generate` operates below the
            // chat-template layer and takes a bare prompt string;
            // ChatBuilder's message accumulation collapses to that
            // string via the last user turn's Text content.
            let prompt = last_user_text(&self.messages).unwrap_or_default();
            let run = speculative_generate(
                target.as_mut(),
                drafter.as_mut(),
                &prompt,
                &self.options,
                &spec.config,
            )?;
            return Ok(Box::new(SpeculativeGeneration {
                _target: target,
                _drafter: drafter,
                events: run.events.into_iter(),
                stats: run.stats,
                finish_seen: false,
            }));
        }

        let mut session: Box<dyn Session> = self
            .model
            .engine_model()
            .create_session(&self.session_options)
            .map_err(|e| GenerationError::EngineFailure(e.to_string()))?;

        // Cache-warm before generate. A cache-miss (Ok(false))
        // or an outright error both fall through to a cold
        // decode — the caller wanted the response, not the
        // cache hit.
        if let (Some(cache), Some(key)) = (self.cache.as_ref(), self.cache_key.as_ref()) {
            let _ = match self.cache_seq_id {
                Some(seq_id) => session_cache::try_warm_from_cache_seq(
                    session.as_mut(), cache.as_ref(), key, seq_id,
                ),
                None => session_cache::try_warm_from_cache(
                    session.as_mut(), cache.as_ref(), key,
                ),
            };
        }

        let gen = session.generate(&self.messages, &self.options)?;

        // With cache: wrap in a variant that snapshots + inserts
        // on the terminal Finish event. Without: the plain
        // session-owning wrapper.
        if let (Some(cache), Some(key)) = (self.cache, self.cache_key) {
            Ok(Box::new(CachingSessionOwnedGeneration {
                session,
                inner: gen,
                cache,
                key: Some(key),
                seq_id: self.cache_seq_id,
            }))
        } else {
            Ok(Box::new(SessionOwnedGeneration {
                _session: session,
                inner: gen,
            }))
        }
    }
}

/// Fish out the last user turn's text content — mirrors the
/// helper in `mock.rs` but replicated here to keep facade
/// dep-graph flat.
fn last_user_text(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        if msg.role != Role::User {
            continue;
        }
        for content in msg.content.iter().rev() {
            if let Content::Text(t) = content {
                return Some(t.clone());
            }
        }
    }
    None
}

/// Generation wrapper produced by
/// [`ChatBuilder::with_speculative`]. Holds both sessions alive
/// for the drain window and exposes
/// [`SpeculationStats`] via [`Self::stats`] once the terminal
/// `Finish` event has been observed.
pub struct SpeculativeGeneration {
    _target: Box<dyn Session>,
    _drafter: Box<dyn Session>,
    events: std::vec::IntoIter<GenerationEvent>,
    stats: SpeculationStats,
    finish_seen: bool,
}

impl std::fmt::Debug for SpeculativeGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeculativeGeneration")
            .field("stats", &self.stats)
            .field("finish_seen", &self.finish_seen)
            .finish_non_exhaustive()
    }
}

impl SpeculativeGeneration {
    /// Acceptance stats from the underlying
    /// [`speculative_generate`] run. Available immediately —
    /// the driver materializes both sessions before this wrapper
    /// hands out events — but the intended read point is AFTER
    /// draining to the terminal `Finish`.
    pub fn stats(&self) -> SpeculationStats {
        self.stats
    }
}

impl Generation for SpeculativeGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if let Some(ev) = self.events.next() {
            if matches!(ev, GenerationEvent::Finish(_)) {
                self.finish_seen = true;
            }
            Ok(Some(ev))
        } else {
            Ok(None)
        }
    }
    fn cancel(&mut self) {
        // Speculative driver already materialized both streams;
        // dropping remaining events is the extent of "cancel"
        // we can offer here.
        self.events = Vec::new().into_iter();
    }
}

/// Wraps a `Generation` + its parent `Session` so the session
/// stays alive for the generation's whole life. The facade
/// hides the session from the caller — this wrapper is what
/// keeps it from being dropped early.
struct SessionOwnedGeneration {
    _session: Box<dyn Session>,
    inner: Box<dyn Generation>,
}

impl std::fmt::Debug for SessionOwnedGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionOwnedGeneration").finish_non_exhaustive()
    }
}

impl Generation for SessionOwnedGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        self.inner.next()
    }
    fn cancel(&mut self) {
        self.inner.cancel();
    }
}

/// Sibling of [`SessionOwnedGeneration`] that additionally
/// persists the session's post-decode KV state into a shared
/// [`PrefixCache`] on the terminal Finish event.
///
/// Fires from `next()` on the persistable finish, not from Drop.
/// A caller who cancels or drops mid-stream skips the persist —
/// partial KV state is unsafe to reuse and would poison the
/// cache for subsequent lookups.
///
/// Persist failures (snapshot returns `UnsupportedTask`, cache
/// insert throws) are logged in debug builds and swallowed —
/// the caller still gets the decoded events; cache miss on
/// write is not a decode error.
struct CachingSessionOwnedGeneration {
    session: Box<dyn Session>,
    inner: Box<dyn Generation>,
    cache: Arc<dyn PrefixCache>,
    // Some until persisted; taken on the terminal Finish event.
    key: Option<KvKey>,
    // Some → route persist through `persist_to_cache_seq`
    // scoped to this sequence id. None → single-seq default via
    // `persist_to_cache`.
    seq_id: Option<i32>,
}

impl std::fmt::Debug for CachingSessionOwnedGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachingSessionOwnedGeneration")
            .field("persisted", &self.key.is_none())
            .finish_non_exhaustive()
    }
}

impl Generation for CachingSessionOwnedGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        let evt = self.inner.next()?;
        if let Some(GenerationEvent::Finish(reason)) = &evt {
            if session_cache::is_persistable_finish(*reason) {
                if let Some(key) = self.key.take() {
                    // Best-effort — a snapshot error just leaves
                    // the cache unpopulated for this key. The
                    // caller's decoded output is not affected.
                    let persist_result = match self.seq_id {
                        Some(seq_id) => session_cache::persist_to_cache_seq(
                            self.session.as_ref(),
                            self.cache.as_ref(),
                            key,
                            seq_id,
                        ),
                        None => session_cache::persist_to_cache(
                            self.session.as_ref(),
                            self.cache.as_ref(),
                            key,
                        ),
                    };
                    if let Err(e) = persist_result {
                        #[cfg(debug_assertions)]
                        eprintln!("CachingSessionOwnedGeneration: persist failed: {e}");
                        let _ = e;
                    }
                }
            }
        }
        Ok(evt)
    }
    fn cancel(&mut self) {
        // Drop the key so the persist path is a no-op if
        // cancel is followed by a stray Finish event drain.
        self.key = None;
        self.inner.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FinishReason;
    use crate::{MockEngine, Registry, StaticResolver};
    use std::sync::Arc;

    fn cognition() -> Cognition {
        Cognition::from_registry(Registry::new(
            Arc::new(MockEngine::new()),
            Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
        ))
    }

    #[test]
    fn with_speculative_runs_two_sessions_and_streams_accepted_tokens() {
        // Two independently-loaded MockEngine models act as
        // target + drafter. Both emit identical text streams for
        // the same prompt (mock is deterministic), so the
        // speculative driver should accept every proposed token.
        let c = cognition();
        let target = c.model("tg:model/mock/target@sha256:0").load().unwrap();
        let drafter = c.model("tg:model/mock/drafter@sha256:0").load().unwrap();
        let cfg = SpeculativeConfig {
            n_max: 3,
            ..SpeculativeConfig::default()
        };
        let mut gen = target
            .chat()
            .user("one two three four")
            .max_tokens(4)
            .with_speculative(&drafter, cfg)
            .generate()
            .unwrap();
        // Drain to Finish.
        let mut event_count = 0;
        let mut saw_finish = false;
        while let Some(ev) = gen.next().unwrap() {
            event_count += 1;
            if matches!(ev, GenerationEvent::Finish(_)) {
                saw_finish = true;
                break;
            }
        }
        assert!(saw_finish, "speculative generation must reach Finish");
        assert!(event_count > 1);
    }

    #[test]
    fn with_speculative_and_with_cache_are_mutually_exclusive() {
        use crate::kv_key::KvKey;
        use crate::prefix_cache::InMemoryPrefixCache;
        let c = cognition();
        let target = c.model("tg:model/mock/target@sha256:0").load().unwrap();
        let drafter = c.model("tg:model/mock/drafter@sha256:0").load().unwrap();
        let cache: Arc<dyn crate::prefix_cache::PrefixCache> =
            Arc::new(InMemoryPrefixCache::new(4));
        let key = KvKey {
            model_digest: "sha256:mock".into(),
            tokenizer_digest: "sha256:mock-tok".into(),
            engine_semver: "mock/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![1, 2, 3],
            model_options: Vec::new(),
        };
        let err = target
            .chat()
            .user("prompt")
            .with_speculative(&drafter, SpeculativeConfig::default())
            .with_cache(cache, key)
            .generate()
            .unwrap_err();
        match err {
            GenerationError::EngineFailure(msg) => {
                assert!(msg.contains("mutually exclusive"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn one_shot_chat_returns_concatenated_text() {
        let c = cognition();
        let model = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let text = model.chat_once("hello world").unwrap();
        assert!(text.contains("hello"));
        assert!(text.contains("world"));
    }

    #[test]
    fn multi_turn_chat_accumulates_messages() {
        let c = cognition();
        let model = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let mut gen = model
            .chat()
            .system("be helpful")
            .user("hello world foo")
            .max_tokens(3)
            .generate()
            .unwrap();
        let mut text_pieces = Vec::new();
        while let Some(ev) = gen.next().unwrap() {
            match ev {
                GenerationEvent::Text(t) => text_pieces.push(t.text),
                GenerationEvent::Finish(_) => break,
                _ => {}
            }
        }
        // Mock cares only about the last user text: "hello world foo".
        assert_eq!(text_pieces, vec!["hello", "world", "foo"]);
    }

    #[test]
    fn with_cache_streams_events_normally_even_on_mock_no_snapshot() {
        // MockEngine's Session doesn't implement snapshot/restore
        // — the with_cache wrapper's warm-load + persist both err
        // internally. The wrapper must swallow those and still
        // deliver the generation stream verbatim to the caller.
        use crate::kv_key::KvKey;
        use crate::prefix_cache::InMemoryPrefixCache;
        let c = cognition();
        let model = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let cache: Arc<dyn crate::prefix_cache::PrefixCache> =
            Arc::new(InMemoryPrefixCache::new(4));
        let key = KvKey {
            model_digest: "sha256:mock".into(),
            tokenizer_digest: "sha256:mock-tok".into(),
            engine_semver: "mock/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![1, 2, 3],
            model_options: Vec::new(),
        };
        let mut gen = model
            .chat()
            .with_cache(cache.clone(), key)
            .user("one two three")
            .generate()
            .unwrap();
        let mut text_pieces = Vec::new();
        while let Some(ev) = gen.next().unwrap() {
            match ev {
                GenerationEvent::Text(t) => text_pieces.push(t.text),
                GenerationEvent::Finish(_) => break,
                _ => {}
            }
        }
        assert_eq!(text_pieces, vec!["one", "two", "three"]);
        // Cache stayed empty — mock's snapshot returns UnsupportedTask,
        // so persist swallowed the error and left the cache alone.
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn with_cache_persists_on_stop_when_engine_supports_snapshot() {
        // Custom engine + session that ACTUALLY implement snapshot
        // so we can prove the wrapper's persist fires on Finish.
        use crate::engine::{EngineModel, LlmEngine, Session};
        use crate::error::EngineError;
        use crate::kv_key::KvKey;
        use crate::prefix_cache::{InMemoryPrefixCache, PrefixCache};
        use crate::types::{
            DeviceKind, EngineFeature, EngineInfo, ExecutionRequirements, GenerationOptions,
            LoadOptions, MemoryInfo, ModelRef, SessionOptions, SessionStats, SupportDetail,
            SupportResult, TextEvent, TokenizerRef,
        };

        #[derive(Debug, Default)]
        struct PersistEngine;
        impl LlmEngine for PersistEngine {
            fn inspect(&self) -> EngineInfo {
                EngineInfo {
                    id: "test.persist".into(),
                    version: "0.1".into(),
                    formats: vec![],
                    architectures: vec![],
                    features: vec![EngineFeature::KvCache],
                    devices: vec![],
                }
            }
            fn supports(&self, _r: &ModelRef, _e: &ExecutionRequirements) -> SupportResult {
                SupportResult::Supported(SupportDetail {
                    score: 100,
                    device: DeviceKind::Cpu,
                    estimated_memory: None,
                    features: vec![],
                })
            }
            fn load(&self, _a: &[u8], _o: &LoadOptions) -> Result<Box<dyn EngineModel>, EngineError> {
                Ok(Box::new(PersistModel))
            }
        }
        #[derive(Debug)]
        struct PersistModel;
        impl EngineModel for PersistModel {
            fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
                Ok(Box::new(PersistSession { payload: b"kv-snapshot-payload".to_vec() }))
            }
            fn memory_usage(&self) -> MemoryInfo { MemoryInfo::default() }
            fn tokenizer_ref(&self) -> TokenizerRef { TokenizerRef { tri: String::new() } }
        }
        #[derive(Debug)]
        struct PersistSession { payload: Vec<u8> }
        impl Session for PersistSession {
            fn generate(
                &mut self,
                _m: &[Message],
                _o: &GenerationOptions,
            ) -> Result<Box<dyn Generation>, GenerationError> {
                // Single Text + Finish(Stop) — enough to exercise
                // the persistable-finish branch.
                #[derive(Debug)]
                struct SmallGen { queue: std::collections::VecDeque<GenerationEvent> }
                impl Generation for SmallGen {
                    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
                        Ok(self.queue.pop_front())
                    }
                    fn cancel(&mut self) { self.queue.clear(); }
                }
                let mut q = std::collections::VecDeque::new();
                q.push_back(GenerationEvent::Text(TextEvent { text: "ok".into() }));
                q.push_back(GenerationEvent::Finish(FinishReason::Stop));
                Ok(Box::new(SmallGen { queue: q }))
            }
            fn reset(&mut self) {}
            fn stats(&self) -> SessionStats { SessionStats::default() }
            fn snapshot(&self) -> Result<Vec<u8>, EngineError> { Ok(self.payload.clone()) }
        }

        // Custom StaticResolver: reuse the existing one; PersistEngine
        // just needs a load-eligible artifact.
        let c = Cognition::from_registry(Registry::new(
            Arc::new(PersistEngine),
            Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
        ));
        let model = c.model("tg:model/persist/x@sha256:0").load().unwrap();
        let cache: Arc<dyn PrefixCache> = Arc::new(InMemoryPrefixCache::new(4));
        let key = KvKey {
            model_digest: "sha256:persist".into(),
            tokenizer_digest: "sha256:persist-tok".into(),
            engine_semver: "test.persist/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![7],
            model_options: Vec::new(),
        };
        let mut gen = model
            .chat()
            .with_cache(cache.clone(), key.clone())
            .user("prompt")
            .generate()
            .unwrap();
        while let Some(ev) = gen.next().unwrap() {
            if matches!(ev, GenerationEvent::Finish(_)) { break; }
        }
        // Drain terminator so the caching wrapper's persist ran.
        drop(gen);
        let entry = cache.exact(&key).expect("Stop finish MUST persist");
        assert_eq!(entry.state, b"kv-snapshot-payload");
    }

    #[test]
    fn with_cache_seq_routes_persist_through_snapshot_seq() {
        // Custom engine + session that record the seq_id
        // snapshot_seq is called with. Verifies the ChatBuilder's
        // with_cache_seq path threads the seq_id all the way
        // through the persist call.
        use crate::engine::{EngineModel, LlmEngine, Session};
        use crate::error::EngineError;
        use crate::kv_key::KvKey;
        use crate::prefix_cache::{InMemoryPrefixCache, PrefixCache};
        use crate::types::{
            DeviceKind, EngineFeature, EngineInfo, ExecutionRequirements, GenerationOptions,
            LoadOptions, MemoryInfo, ModelRef, SessionOptions, SessionStats, SupportDetail,
            SupportResult, TextEvent, TokenizerRef,
        };
        use std::sync::Mutex;

        // Shared state accessible from the session's snapshot_seq
        // implementation so the test can assert on it.
        static LAST_SEQ: Mutex<Option<i32>> = Mutex::new(None);

        #[derive(Debug, Default)]
        struct SeqEngine;
        impl LlmEngine for SeqEngine {
            fn inspect(&self) -> EngineInfo {
                EngineInfo {
                    id: "test.seq".into(), version: "0.1".into(),
                    formats: vec![], architectures: vec![],
                    features: vec![EngineFeature::KvCache], devices: vec![],
                }
            }
            fn supports(&self, _r: &ModelRef, _e: &ExecutionRequirements) -> SupportResult {
                SupportResult::Supported(SupportDetail {
                    score: 100, device: DeviceKind::Cpu,
                    estimated_memory: None, features: vec![],
                })
            }
            fn load(&self, _a: &[u8], _o: &LoadOptions) -> Result<Box<dyn EngineModel>, EngineError> {
                Ok(Box::new(SeqModel))
            }
        }
        #[derive(Debug)]
        struct SeqModel;
        impl EngineModel for SeqModel {
            fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
                Ok(Box::new(SeqSession))
            }
            fn memory_usage(&self) -> MemoryInfo { MemoryInfo::default() }
            fn tokenizer_ref(&self) -> TokenizerRef { TokenizerRef { tri: String::new() } }
        }
        #[derive(Debug)]
        struct SeqSession;
        impl Session for SeqSession {
            fn generate(
                &mut self, _m: &[Message], _o: &GenerationOptions,
            ) -> Result<Box<dyn Generation>, GenerationError> {
                #[derive(Debug)]
                struct G { queue: std::collections::VecDeque<GenerationEvent> }
                impl Generation for G {
                    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
                        Ok(self.queue.pop_front())
                    }
                    fn cancel(&mut self) { self.queue.clear(); }
                }
                let mut q = std::collections::VecDeque::new();
                q.push_back(GenerationEvent::Text(TextEvent { text: "x".into() }));
                q.push_back(GenerationEvent::Finish(FinishReason::Stop));
                Ok(Box::new(G { queue: q }))
            }
            fn reset(&mut self) {}
            fn stats(&self) -> SessionStats { SessionStats::default() }
            fn snapshot_seq(&self, seq_id: i32) -> Result<Vec<u8>, EngineError> {
                *LAST_SEQ.lock().unwrap() = Some(seq_id);
                Ok(format!("seq-{seq_id}-payload").into_bytes())
            }
        }

        let c = Cognition::from_registry(Registry::new(
            Arc::new(SeqEngine),
            Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
        ));
        let model = c.model("tg:model/seq/x@sha256:0").load().unwrap();
        let cache: Arc<dyn PrefixCache> = Arc::new(InMemoryPrefixCache::new(4));
        let key = KvKey {
            model_digest: "sha256:seq".into(),
            tokenizer_digest: "sha256:seq-tok".into(),
            engine_semver: "test.seq/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![1],
            model_options: Vec::new(),
        };
        let mut gen = model
            .chat()
            .with_cache_seq(cache.clone(), key.clone(), 5)
            .user("prompt")
            .generate()
            .unwrap();
        while let Some(ev) = gen.next().unwrap() {
            if matches!(ev, GenerationEvent::Finish(_)) { break; }
        }
        drop(gen);
        assert_eq!(
            *LAST_SEQ.lock().unwrap(),
            Some(5),
            "with_cache_seq must route persist through snapshot_seq(seq_id)",
        );
        let entry = cache.exact(&key).expect("Stop finish MUST persist");
        assert_eq!(entry.state, b"seq-5-payload");
    }

    #[test]
    fn with_cache_cancel_skips_persist_even_if_inner_finishes_stop() {
        // Prove CachingSessionOwnedGeneration::cancel drops the
        // cached key, so a subsequent Finish(Stop) drain-through
        // (paranoid case where underlying reports Stop after
        // cancel) does NOT persist to the cache.
        use crate::engine::{EngineModel, LlmEngine, Session};
        use crate::error::EngineError;
        use crate::kv_key::KvKey;
        use crate::prefix_cache::{InMemoryPrefixCache, PrefixCache};
        use crate::types::{
            DeviceKind, EngineFeature, EngineInfo, ExecutionRequirements, GenerationOptions,
            LoadOptions, MemoryInfo, ModelRef, SessionOptions, SessionStats, SupportDetail,
            SupportResult, TextEvent, TokenizerRef,
        };

        #[derive(Debug, Default)]
        struct StopAfterCancelEngine;
        impl LlmEngine for StopAfterCancelEngine {
            fn inspect(&self) -> EngineInfo {
                EngineInfo {
                    id: "test.cancel".into(), version: "0.1".into(),
                    formats: vec![], architectures: vec![],
                    features: vec![EngineFeature::KvCache], devices: vec![],
                }
            }
            fn supports(&self, _r: &ModelRef, _e: &ExecutionRequirements) -> SupportResult {
                SupportResult::Supported(SupportDetail {
                    score: 100, device: DeviceKind::Cpu,
                    estimated_memory: None, features: vec![],
                })
            }
            fn load(&self, _a: &[u8], _o: &LoadOptions) -> Result<Box<dyn EngineModel>, EngineError> {
                Ok(Box::new(StopAfterCancelModel))
            }
        }
        #[derive(Debug)]
        struct StopAfterCancelModel;
        impl EngineModel for StopAfterCancelModel {
            fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
                Ok(Box::new(StopAfterCancelSession))
            }
            fn memory_usage(&self) -> MemoryInfo { MemoryInfo::default() }
            fn tokenizer_ref(&self) -> TokenizerRef { TokenizerRef { tri: String::new() } }
        }
        #[derive(Debug)]
        struct StopAfterCancelSession;
        impl Session for StopAfterCancelSession {
            fn generate(
                &mut self, _m: &[Message], _o: &GenerationOptions,
            ) -> Result<Box<dyn Generation>, GenerationError> {
                // Emits Text → (cancel flips a flag internally) →
                // Finish(Stop) on the next next(). Contrived so the
                // wrapper's key-clearing path is definitively
                // exercised even if the caller cancels between
                // events and the inner still emits a persistable
                // finish.
                #[derive(Debug)]
                struct G { queue: std::collections::VecDeque<GenerationEvent> }
                impl Generation for G {
                    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
                        Ok(self.queue.pop_front())
                    }
                    fn cancel(&mut self) {
                        // Deliberately does NOT clear queue —
                        // leaves the persistable Finish in place so
                        // the wrapper's own key-drop is the only
                        // thing preventing persist.
                    }
                }
                let mut q = std::collections::VecDeque::new();
                q.push_back(GenerationEvent::Text(TextEvent { text: "partial".into() }));
                q.push_back(GenerationEvent::Finish(FinishReason::Stop));
                Ok(Box::new(G { queue: q }))
            }
            fn reset(&mut self) {}
            fn stats(&self) -> SessionStats { SessionStats::default() }
            fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
                Ok(b"post-cancel-snapshot-that-should-not-be-cached".to_vec())
            }
        }

        let c = Cognition::from_registry(Registry::new(
            Arc::new(StopAfterCancelEngine),
            Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
        ));
        let model = c.model("tg:model/cancel/x@sha256:0").load().unwrap();
        let cache: Arc<dyn PrefixCache> = Arc::new(InMemoryPrefixCache::new(4));
        let key = KvKey {
            model_digest: "sha256:cancel".into(),
            tokenizer_digest: "sha256:cancel-tok".into(),
            engine_semver: "test.cancel/0.1".into(),
            precision: "fp16".into(),
            token_sequence: vec![1],
            model_options: Vec::new(),
        };
        let mut gen = model
            .chat()
            .with_cache(cache.clone(), key.clone())
            .user("prompt")
            .generate()
            .unwrap();

        // Pull Text, cancel, then drain the remaining Finish(Stop).
        let first = gen.next().unwrap();
        assert!(matches!(first, Some(GenerationEvent::Text(_))));
        gen.cancel();
        while let Some(ev) = gen.next().unwrap() {
            if matches!(ev, GenerationEvent::Finish(_)) { break; }
        }
        drop(gen);
        assert!(
            cache.exact(&key).is_none(),
            "cancel must skip persist even if inner emits Finish(Stop) afterward",
        );
    }

    #[test]
    fn max_tokens_on_builder_caps_output() {
        let c = cognition();
        let model = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let mut gen = model
            .chat()
            .user("one two three four five six")
            .max_tokens(2)
            .generate()
            .unwrap();
        let mut count = 0;
        while let Some(ev) = gen.next().unwrap() {
            if let GenerationEvent::Text(_) = ev {
                count += 1;
            }
            if let GenerationEvent::Finish(_) = ev {
                break;
            }
        }
        assert_eq!(count, 2);
    }

    #[test]
    fn cognition_defaults_flow_through_to_generation() {
        let c = cognition().with_default_generation(GenerationOptions {
            max_output_tokens: Some(1),
            ..GenerationOptions::default()
        });
        let model = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let mut gen = model.chat().user("a b c d").generate().unwrap();
        let mut count = 0;
        while let Some(ev) = gen.next().unwrap() {
            if let GenerationEvent::Text(_) = ev {
                count += 1;
            }
            if let GenerationEvent::Finish(_) = ev {
                break;
            }
        }
        assert_eq!(count, 1, "cognition-level default must apply");
    }

    #[test]
    fn missing_model_surfaces_load_error() {
        // MapResolver with no entries — resolve fails.
        let c = Cognition::from_registry(Registry::new(
            Arc::new(MockEngine::new()),
            Arc::new(crate::MapResolver::new()),
        ));
        let err = c.model("tg:model/nope@sha256:0").load().unwrap_err();
        assert!(matches!(err, EngineError::ArtifactNotFound(_)));
    }

    #[test]
    fn one_shot_and_streaming_produce_same_text() {
        let c = cognition();
        let model_a = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let model_b = c.model("tg:model/mock/x@sha256:0").load().unwrap();
        let one_shot = model_a.chat_once("hello world").unwrap();
        let streamed = {
            let mut gen = model_b.chat().user("hello world").generate().unwrap();
            let mut s = String::new();
            while let Some(ev) = gen.next().unwrap() {
                match ev {
                    GenerationEvent::Text(t) => s.push_str(&t.text),
                    GenerationEvent::Finish(_) => break,
                    _ => {}
                }
            }
            s
        };
        assert_eq!(one_shot, streamed);
    }
}
