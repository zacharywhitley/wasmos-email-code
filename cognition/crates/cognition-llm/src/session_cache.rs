//! §36 KV persistence — automation atop [`Session`] +
//! [`PrefixCache`].
//!
//! # What this is
//!
//! Pairs a live [`Session`] with a [`PrefixCache`] via three
//! layers:
//!
//! * **Primitives**: [`try_warm_from_cache`],
//!   [`try_warm_longest_prefix`], [`persist_to_cache`] — one call
//!   each; caller composes them around a `session.generate()`.
//! * **Streaming facade**: [`generate_with_warm`] +
//!   [`drain_and_persist`] — warm-load, run generate (returns a
//!   streaming [`Generation`]), then drain events and persist on
//!   successful finish (see [`is_persistable_finish`] for which
//!   finishes qualify).
//! * **Batch facade**: [`generate_with_cache`] — one call that
//!   runs the whole warm → generate → drain → persist sequence
//!   and returns a [`CachedRunResult`] with the collected event
//!   stream + telemetry. For non-streaming callers.
//!
//! The primitives encapsulate the save + restore dance the module
//! docs of `prefix_cache` describe in prose:
//!
//! ```text
//! generate(prompt):
//!   key = KvKey { … }
//!   if try_warm_from_cache(session, cache, &key)?:
//!       // Session restored to the snapshotted KV state.
//!   // ... session.generate(...) ...
//!   // Once decode succeeds and you want to remember this state:
//!   persist_to_cache(session, cache, key)?;
//! ```
//!
//! # Exact-match vs prefix-match
//!
//! Two paths ship:
//!
//! * **Exact-match** ([`try_warm_from_cache`]) is engine-agnostic —
//!   any backend whose [`Session::snapshot`] / [`Session::restore`]
//!   are implemented gets session save/load out of this without
//!   further wiring.
//! * **Prefix-hit** ([`try_warm_longest_prefix`]) composes
//!   [`PrefixCache::longest_prefix`] + [`Session::restore`] +
//!   [`Session::trim_to_position`]. Backends that override the
//!   engine-specific `trim_to_position` primitive (llama.cpp:
//!   `llama_memory_seq_rm` + cursor reset) get automatic prefill-
//!   skip: a longer snapshot restores, gets trimmed to the shared
//!   prefix length, and the caller feeds only the tail tokens
//!   into the next `generate` call.
//!
//! # Failure semantics
//!
//! * `try_warm_from_cache` on a miss returns `Ok(false)` — a cold
//!   session is a legal state, not an error.
//! * `try_warm_from_cache` on a hit whose restore FAILS surfaces the
//!   [`EngineError`] verbatim; the caller may then choose to
//!   invalidate the cache entry (typically a stale-engine-version
//!   symptom).
//! * `persist_to_cache` bubbles snapshot errors verbatim so callers
//!   can distinguish "engine doesn't support snapshot"
//!   ([`EngineError::UnsupportedTask`]) from actual runtime failures.

use crate::engine::{Generation, Session};
use crate::error::{EngineError, GenerationError};
use crate::kv_key::KvKey;
use crate::prefix_cache::{PrefixCache, PrefixEntry};
use crate::types::{FinishReason, GenerationEvent, GenerationOptions, Message};

/// Attempt to warm-load `session` from an exact match in `cache`
/// for `key`. Returns `Ok(true)` if a snapshot was found and
/// restored; `Ok(false)` on cache miss.
///
/// # Errors
///
/// A cache hit whose [`Session::restore`] fails surfaces the
/// engine's [`EngineError`] verbatim — typically an engine-version
/// mismatch (stale snapshot from an older engine binary) or an
/// integrity check failure inside the engine's snapshot header.
/// Callers may respond by removing the entry from the cache; this
/// helper deliberately does NOT auto-invalidate to keep the
/// side-effect surface explicit.
pub fn try_warm_from_cache(
    session: &mut dyn Session,
    cache: &dyn PrefixCache,
    key: &KvKey,
) -> Result<bool, EngineError> {
    match cache.exact(key) {
        Some(entry) => {
            session.restore(&entry.state)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Attempt to warm-load `session` from the LONGEST cached prefix
/// of `key`'s token sequence. Returns the number of tokens the
/// warm-loaded prefix covers (`0` on miss).
///
/// The caller feeds only tokens AFTER the returned position into
/// the next [`Session::generate`] call — prefill skips those
/// already covered by the restored KV state.
///
/// Composition:
/// 1. [`PrefixCache::longest_prefix`] finds the entry sharing
///    the longest prefix (identity axes matched).
/// 2. [`Session::restore`] loads the entry's snapshot (KV state
///    for the entry's *full* token sequence).
/// 3. If the match is shorter than the entry's full length,
///    [`Session::trim_to_position`] discards KV positions beyond
///    the matched prefix and resets the cursor to that position.
///    Same-length matches skip the trim.
///
/// # Errors
///
/// A prefix hit whose [`Session::restore`] fails surfaces the
/// engine error verbatim (typically a stale-engine-version).
/// A hit whose trim step fails surfaces the trim error — the
/// session is left in a partially-restored state (KV holds the
/// entry's full token count); callers should treat this as a
/// cold session and consider invalidating the cache entry.
///
/// # Engine requirements
///
/// Backends without `trim_to_position` support (default returns
/// [`EngineError::UnsupportedTask`]) only benefit from prefix
/// hits when the query key EXACTLY matches an entry's token
/// sequence — otherwise the trim step fails and the hit is
/// effectively lost. Such backends should use
/// [`try_warm_from_cache`] instead, or upgrade `trim_to_position`.
pub fn try_warm_longest_prefix(
    session: &mut dyn Session,
    cache: &dyn PrefixCache,
    key: &KvKey,
) -> Result<usize, EngineError> {
    let Some(hit) = cache.longest_prefix(key) else { return Ok(0) };
    let entry_len = hit.entry.key.token_sequence.len();
    session.restore(&hit.entry.state)?;
    if hit.matched_tokens < entry_len {
        session.trim_to_position(hit.matched_tokens)?;
    }
    Ok(hit.matched_tokens)
}

/// Multi-seq sibling of [`try_warm_from_cache`] — restores the
/// snapshot into a specific sequence id via [`Session::restore_seq`]
/// instead of [`Session::restore`]. `seq_id == 0` is equivalent
/// to [`try_warm_from_cache`] on backends whose `restore_seq(0)`
/// delegates to `restore` (the default).
///
/// Intended for branching-conversation flows: two independent
/// branches share a session but occupy distinct sequence ids;
/// each branch persists / warms into its own `seq_id`.
pub fn try_warm_from_cache_seq(
    session: &mut dyn Session,
    cache: &dyn PrefixCache,
    key: &KvKey,
    seq_id: i32,
) -> Result<bool, EngineError> {
    match cache.exact(key) {
        Some(entry) => {
            session.restore_seq(seq_id, &entry.state)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Multi-seq sibling of [`persist_to_cache`] — snapshots the
/// specific sequence via [`Session::snapshot_seq`] instead of
/// [`Session::snapshot`]. `seq_id == 0` matches
/// [`persist_to_cache`] on the default backend.
pub fn persist_to_cache_seq(
    session: &dyn Session,
    cache: &dyn PrefixCache,
    key: KvKey,
    seq_id: i32,
) -> Result<(), EngineError> {
    let state = session.snapshot_seq(seq_id)?;
    cache.insert(PrefixEntry { key, state });
    Ok(())
}

/// Snapshot `session`'s current KV state and insert it into
/// `cache` keyed by `key`. Idempotent — a re-insert with the same
/// key overwrites and refreshes recency (per the `PrefixCache`
/// insert contract).
///
/// # Errors
///
/// Bubbles [`Session::snapshot`] errors verbatim. A common one is
/// [`EngineError::UnsupportedTask`] on engines that don't persist
/// runtime state (mock, scripted); the caller should treat that as
/// "this engine can't participate in persistence" rather than a
/// hard failure.
pub fn persist_to_cache(
    session: &dyn Session,
    cache: &dyn PrefixCache,
    key: KvKey,
) -> Result<(), EngineError> {
    let state = session.snapshot()?;
    cache.insert(PrefixEntry { key, state });
    Ok(())
}

/// Borrow-scoped bundle of a mutable [`Session`] + a shared
/// [`PrefixCache`]. Thin sugar over [`try_warm_from_cache`] +
/// [`persist_to_cache`] for callers that want a single value to
/// pass around while a generation is in flight.
///
/// Doesn't own either half — the session is a `&mut dyn` because
/// the engine owns the backing storage; the cache is a `&dyn`
/// because a single cache is typically shared across many sessions
/// (per-user, per-model).
pub struct SessionWithCache<'a> {
    session: &'a mut dyn Session,
    cache: &'a dyn PrefixCache,
}

impl<'a> SessionWithCache<'a> {
    pub fn new(session: &'a mut dyn Session, cache: &'a dyn PrefixCache) -> Self {
        Self { session, cache }
    }

    /// Access the wrapped session for `generate` calls (etc.) —
    /// this helper only wraps warm/persist, not the generation
    /// path itself.
    pub fn session(&mut self) -> &mut dyn Session { self.session }

    pub fn try_warm(&mut self, key: &KvKey) -> Result<bool, EngineError> {
        try_warm_from_cache(self.session, self.cache, key)
    }

    pub fn persist(&self, key: KvKey) -> Result<(), EngineError> {
        persist_to_cache(self.session, self.cache, key)
    }
}

// ────────────────────────────────────────────────────────────────
// Streaming generate + persist facade
// ────────────────────────────────────────────────────────────────

/// Whether a completed generation's [`FinishReason`] indicates the
/// session's post-decode KV state is worth persisting.
///
/// * `Stop` / `Length` / `ToolCall` / `ContentFilter` all leave a
///   consistent KV state — the model reached a well-defined stop
///   point and downstream reads (session snapshots, subsequent
///   generate calls) see the completed prefix.
/// * `Cancelled` / `Error` leave the KV state at whatever position
///   decode aborted from — persisting that would poison the cache
///   for a subsequent lookup that expects a full turn's tokens.
///
/// Callers who want to persist under custom conditions can bypass
/// this and drive [`persist_to_cache`] directly.
pub fn is_persistable_finish(f: FinishReason) -> bool {
    matches!(
        f,
        FinishReason::Stop
            | FinishReason::Length
            | FinishReason::ToolCall
            | FinishReason::ContentFilter,
    )
}

/// Warm-load the session from `cache` (exact-match; see
/// [`try_warm_from_cache`]) then delegate to [`Session::generate`].
///
/// Returns `(warmed, generation)` where `warmed = true` iff the
/// warm-load hit. Cache-warming errors bubble as
/// [`GenerationError::EngineFailure`] with the underlying
/// [`EngineError`] `Display` embedded — the more common
/// invalidate-and-cold-fall-back pattern is a caller policy
/// choice, not built in.
///
/// Callers who want longest-prefix warm-load (skipping prefill for
/// a shared prefix) should use [`try_warm_longest_prefix`]
/// directly before calling `generate`, since the engine's `generate`
/// signature takes messages and doesn't expose a "start-from-
/// position-N" knob — the prefix-hit path is a backend-specific
/// integration (see `cognition-ggml-adapter`).
pub fn generate_with_warm(
    session: &mut dyn Session,
    cache: &dyn PrefixCache,
    key: &KvKey,
    messages: &[Message],
    options: &GenerationOptions,
) -> Result<(bool, Box<dyn Generation>), GenerationError> {
    let warmed = try_warm_from_cache(session, cache, key)
        .map_err(|e| GenerationError::EngineFailure(format!("cache warm: {e}")))?;
    let gen = session.generate(messages, options)?;
    Ok((warmed, gen))
}

/// Drain a live [`Generation`] into `on_event`, then persist the
/// session's post-decode state into `cache` iff the finish reason
/// is persistable (see [`is_persistable_finish`]).
///
/// Returns `(finish, persisted)`. `persisted = true` means the
/// snapshot + insert both succeeded; a snapshot failure (typically
/// `UnsupportedTask` on engines without persistence) is swallowed
/// and reported as `persisted = false` — the caller's decode
/// result is not affected by the cache-write half.
///
/// A `None` from `next()` without a preceding `Finish` event is
/// treated as `Length` (engine ran out of tokens without an
/// explicit finish marker) — matches the ggml adapter's
/// max-token termination behavior.
pub fn drain_and_persist(
    mut generation: Box<dyn Generation>,
    session: &dyn Session,
    cache: &dyn PrefixCache,
    key: KvKey,
    mut on_event: impl FnMut(&GenerationEvent),
) -> Result<(FinishReason, bool), GenerationError> {
    let mut finish = FinishReason::Length;
    loop {
        match generation.next()? {
            Some(evt) => {
                if let GenerationEvent::Finish(f) = &evt {
                    finish = *f;
                }
                on_event(&evt);
            }
            None => break,
        }
    }
    let persisted = if is_persistable_finish(finish) {
        persist_to_cache(session, cache, key).is_ok()
    } else {
        false
    };
    Ok((finish, persisted))
}

/// Non-streaming batch facade: warm-load, generate, drain all
/// events into a `Vec`, persist on success. Returns
/// [`CachedRunResult`] with the collected events + telemetry.
///
/// Streaming callers should compose [`generate_with_warm`] +
/// [`drain_and_persist`] directly so they can forward tokens to
/// stdout / a wire / a UI as they arrive instead of waiting for
/// full completion.
pub fn generate_with_cache(
    session: &mut dyn Session,
    cache: &dyn PrefixCache,
    key: KvKey,
    messages: &[Message],
    options: &GenerationOptions,
) -> Result<CachedRunResult, GenerationError> {
    let (warmed, generation) = generate_with_warm(session, cache, &key, messages, options)?;
    let mut events = Vec::new();
    let (finish, persisted) = drain_and_persist(
        generation,
        session,
        cache,
        key,
        |e| events.push(e.clone()),
    )?;
    Ok(CachedRunResult { warmed, events, finish, persisted })
}

/// Aggregate outcome of [`generate_with_cache`] — the collected
/// event stream plus cache-hit and cache-write telemetry callers
/// can attribute to per-turn logs.
#[derive(Debug, Clone)]
pub struct CachedRunResult {
    /// True iff the session was warm-loaded from an exact cache
    /// hit before decoding. Cache-miss cold generations report
    /// `false`.
    pub warmed: bool,
    /// The full ordered event stream the underlying
    /// [`Generation`] produced.
    pub events: Vec<GenerationEvent>,
    /// The finish reason the last event carried; `Length` if
    /// the stream ended without a `Finish` event.
    pub finish: FinishReason,
    /// True iff the post-decode session state was successfully
    /// snapshotted and inserted into the cache. Skipped on
    /// non-persistable finishes (Cancelled, Error) or on
    /// snapshot failure.
    pub persisted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Generation, Session};
    use crate::error::{EngineError, GenerationError};
    use crate::prefix_cache::InMemoryPrefixCache;
    use crate::types::{
        FinishReason, GenerationEvent, GenerationOptions, Message, SessionStats, TextEvent,
        UsageEvent,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn key(model: &str, tokens: &[u32]) -> KvKey {
        KvKey {
            model_digest: model.into(),
            tokenizer_digest: "sha256:tok".into(),
            engine_semver: "test/0.1".into(),
            precision: "fp16".into(),
            token_sequence: tokens.to_vec(),
            model_options: Vec::new(),
        }
    }

    /// A minimal Session that snapshots to a settable payload
    /// and records restore + snapshot + trim calls, plus scripts
    /// its `generate` output for facade tests.
    struct FakeSession {
        payload: Vec<u8>,
        restore_calls: Arc<AtomicUsize>,
        snapshot_calls: Arc<AtomicUsize>,
        trim_calls: Arc<AtomicUsize>,
        last_trim_to: Arc<Mutex<Option<usize>>>,
        snapshot_error: Option<EngineError>,
        restore_error: Option<EngineError>,
        trim_supported: bool,
        generate_script: Arc<Mutex<Option<Vec<GenerationEvent>>>>,
    }

    #[derive(Debug)]
    struct ScriptedGeneration {
        queue: std::collections::VecDeque<GenerationEvent>,
    }
    impl Generation for ScriptedGeneration {
        fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
            Ok(self.queue.pop_front())
        }
        fn cancel(&mut self) {
            self.queue.clear();
            self.queue.push_back(GenerationEvent::Finish(FinishReason::Cancelled));
        }
    }
    impl std::fmt::Debug for FakeSession {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("FakeSession").finish()
        }
    }
    impl Session for FakeSession {
        fn generate(
            &mut self,
            _m: &[Message],
            _o: &GenerationOptions,
        ) -> Result<Box<dyn Generation>, GenerationError> {
            // Simulate KV mutation: real generate() advances
            // the session state, so a subsequent snapshot()
            // returns different bytes than a snapshot taken
            // pre-generate. The tag is appended in-place so
            // the payload becomes "<pre-state>+gen".
            self.payload.extend_from_slice(b"+gen");
            let script = self.generate_script
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| vec![GenerationEvent::Finish(FinishReason::Length)]);
            Ok(Box::new(ScriptedGeneration { queue: script.into_iter().collect() }))
        }
        fn reset(&mut self) {}
        fn stats(&self) -> SessionStats { SessionStats::default() }
        fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
            self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = &self.snapshot_error {
                return Err(match e {
                    EngineError::UnsupportedTask(s) => EngineError::UnsupportedTask(s.clone()),
                    _ => EngineError::UnsupportedTask("test-err".into()),
                });
            }
            Ok(self.payload.clone())
        }
        fn restore(&mut self, snapshot: &[u8]) -> Result<(), EngineError> {
            self.restore_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = &self.restore_error {
                return Err(match e {
                    EngineError::InvalidInput(s) => EngineError::InvalidInput(s.clone()),
                    _ => EngineError::InvalidInput("test-err".into()),
                });
            }
            self.payload = snapshot.to_vec();
            Ok(())
        }
        fn trim_to_position(&mut self, keep_tokens: usize) -> Result<(), EngineError> {
            self.trim_calls.fetch_add(1, Ordering::SeqCst);
            *self.last_trim_to.lock().unwrap() = Some(keep_tokens);
            if !self.trim_supported {
                return Err(EngineError::UnsupportedTask(
                    "trim_to_position: fake session opted out".into(),
                ));
            }
            Ok(())
        }
    }
    impl FakeSession {
        fn new(payload: Vec<u8>) -> Self {
            Self {
                payload,
                restore_calls: Arc::new(AtomicUsize::new(0)),
                snapshot_calls: Arc::new(AtomicUsize::new(0)),
                trim_calls: Arc::new(AtomicUsize::new(0)),
                last_trim_to: Arc::new(Mutex::new(None)),
                snapshot_error: None,
                restore_error: None,
                trim_supported: true,
                generate_script: Arc::new(Mutex::new(None)),
            }
        }

        fn set_generate_script(&self, events: Vec<GenerationEvent>) {
            *self.generate_script.lock().unwrap() = Some(events);
        }
    }

    #[test]
    fn try_warm_on_miss_returns_false_without_restore() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"cold".to_vec());
        let restore_calls = Arc::clone(&session.restore_calls);
        let hit = try_warm_from_cache(&mut session, &cache, &key("m", &[1, 2, 3])).unwrap();
        assert!(!hit);
        assert_eq!(restore_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn try_warm_on_hit_restores_and_returns_true() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3]),
            state: b"warm-state".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        let restore_calls = Arc::clone(&session.restore_calls);
        let hit = try_warm_from_cache(&mut session, &cache, &key("m", &[1, 2, 3])).unwrap();
        assert!(hit);
        assert_eq!(restore_calls.load(Ordering::SeqCst), 1);
        assert_eq!(session.payload, b"warm-state");
    }

    #[test]
    fn try_warm_surfaces_restore_error_verbatim() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1]),
            state: b"any".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        session.restore_error = Some(EngineError::InvalidInput("stale header".into()));
        let err = try_warm_from_cache(&mut session, &cache, &key("m", &[1])).unwrap_err();
        assert!(matches!(err, EngineError::InvalidInput(s) if s == "stale header"));
    }

    #[test]
    fn persist_snapshots_and_inserts() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"live-state".to_vec());
        let snapshot_calls = Arc::clone(&session.snapshot_calls);
        persist_to_cache(&session, &cache, key("m", &[1, 2])).unwrap();
        assert_eq!(snapshot_calls.load(Ordering::SeqCst), 1);
        let entry = cache.exact(&key("m", &[1, 2])).unwrap();
        assert_eq!(entry.state, b"live-state");
        let _ = &mut session;  // silence unused-mut
    }

    #[test]
    fn persist_surfaces_snapshot_unsupported() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"live".to_vec());
        session.snapshot_error = Some(EngineError::UnsupportedTask("no snap here".into()));
        let err = persist_to_cache(&session, &cache, key("m", &[1])).unwrap_err();
        assert!(matches!(err, EngineError::UnsupportedTask(_)));
        assert!(cache.exact(&key("m", &[1])).is_none(),
            "snapshot failure MUST NOT leave a partial entry");
        let _ = &mut session;
    }

    #[test]
    fn round_trip_via_helpers_matches_bytes() {
        let cache = InMemoryPrefixCache::new(4);
        let mut source = FakeSession::new(b"session-A-state".to_vec());
        persist_to_cache(&source, &cache, key("m", &[7])).unwrap();

        let mut restored = FakeSession::new(b"cold".to_vec());
        let hit = try_warm_from_cache(&mut restored, &cache, &key("m", &[7])).unwrap();
        assert!(hit);
        assert_eq!(restored.payload, source.payload);
    }

    #[test]
    fn try_warm_longest_prefix_miss_returns_zero() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"cold".to_vec());
        let restore_calls = Arc::clone(&session.restore_calls);
        let trim_calls = Arc::clone(&session.trim_calls);
        let matched = try_warm_longest_prefix(
            &mut session,
            &cache,
            &key("m", &[1, 2, 3]),
        ).unwrap();
        assert_eq!(matched, 0);
        assert_eq!(restore_calls.load(Ordering::SeqCst), 0);
        assert_eq!(trim_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn try_warm_longest_prefix_exact_match_skips_trim() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3]),
            state: b"exact-state".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        let restore_calls = Arc::clone(&session.restore_calls);
        let trim_calls = Arc::clone(&session.trim_calls);
        let matched = try_warm_longest_prefix(
            &mut session,
            &cache,
            &key("m", &[1, 2, 3]),
        ).unwrap();
        assert_eq!(matched, 3);
        assert_eq!(restore_calls.load(Ordering::SeqCst), 1);
        assert_eq!(trim_calls.load(Ordering::SeqCst), 0,
            "exact-length match must NOT trim");
        assert_eq!(session.payload, b"exact-state");
    }

    #[test]
    fn try_warm_longest_prefix_shorter_query_trims_to_match_len() {
        // Cache has an entry for tokens [1,2,3,4,5]. Query for
        // [1,2,3,9,9] shares prefix length 3 with the entry.
        // Warm-load restores the len-5 snapshot then trims KV
        // positions 3..5 → cursor at 3 ready for tokens [9,9].
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3, 4, 5]),
            state: b"len5-state".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        let trim_calls = Arc::clone(&session.trim_calls);
        let last_trim_to = Arc::clone(&session.last_trim_to);
        let matched = try_warm_longest_prefix(
            &mut session,
            &cache,
            &key("m", &[1, 2, 3, 9, 9]),
        ).unwrap();
        assert_eq!(matched, 3, "shared prefix length");
        assert_eq!(trim_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*last_trim_to.lock().unwrap(), Some(3));
    }

    #[test]
    fn try_warm_longest_prefix_surfaces_trim_error() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3, 4]),
            state: b"restored".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        session.trim_supported = false;
        let err = try_warm_longest_prefix(
            &mut session,
            &cache,
            &key("m", &[1, 2, 9, 9]),  // shared prefix len 2 < 4
        ).unwrap_err();
        assert!(matches!(err, EngineError::UnsupportedTask(_)));
    }

    #[test]
    fn try_warm_longest_prefix_picks_longest_of_multiple_candidates() {
        let cache = InMemoryPrefixCache::new(8);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2]),
            state: b"len2".to_vec(),
        });
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3, 4]),
            state: b"len4".to_vec(),
        });
        cache.insert(PrefixEntry {
            key: key("m", &[9, 9, 9]),
            state: b"wrong-branch".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        let matched = try_warm_longest_prefix(
            &mut session,
            &cache,
            &key("m", &[1, 2, 3, 4, 5]),
        ).unwrap();
        assert_eq!(matched, 4, "must pick the longer len-4 branch, not len-2");
        assert_eq!(session.payload, b"len4");
    }

    // ── facade tests ─────────────────────────────────────────

    fn scripted_finish(reason: FinishReason) -> Vec<GenerationEvent> {
        vec![
            GenerationEvent::Text(TextEvent { text: "hello".into() }),
            GenerationEvent::Usage(UsageEvent { input_tokens: 3, output_tokens: 1 }),
            GenerationEvent::Finish(reason),
        ]
    }

    #[test]
    fn generate_with_warm_reports_hit_and_miss_correctly() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3]),
            state: b"warm".to_vec(),
        });
        let mut session = FakeSession::new(b"cold".to_vec());
        session.set_generate_script(scripted_finish(FinishReason::Stop));
        let (warmed, _gen) = generate_with_warm(
            &mut session,
            &cache,
            &key("m", &[1, 2, 3]),
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        assert!(warmed, "exact key present → warmed=true");

        // Miss: different tokens, no cache entry.
        let mut cold = FakeSession::new(b"cold".to_vec());
        cold.set_generate_script(scripted_finish(FinishReason::Stop));
        let (warmed, _gen) = generate_with_warm(
            &mut cold,
            &cache,
            &key("m", &[9, 9]),
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        assert!(!warmed, "no entry → warmed=false");
    }

    #[test]
    fn drain_and_persist_persists_on_stop() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"pre".to_vec());
        session.set_generate_script(scripted_finish(FinishReason::Stop));
        let gen = Session::generate(
            &mut session,
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        let (finish, persisted) = drain_and_persist(
            gen,
            &session,
            &cache,
            key("m", &[1, 2, 3]),
            |_| {},
        ).unwrap();
        assert_eq!(finish, FinishReason::Stop);
        assert!(persisted, "Stop finish MUST persist");
        // Post-generate payload: "pre" + "+gen" tag from FakeSession.
        let entry = cache.exact(&key("m", &[1, 2, 3])).unwrap();
        assert_eq!(entry.state, b"pre+gen");
    }

    #[test]
    fn drain_and_persist_skips_persist_on_cancel() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"partial".to_vec());
        session.set_generate_script(scripted_finish(FinishReason::Cancelled));
        let gen = Session::generate(
            &mut session,
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        let (finish, persisted) = drain_and_persist(
            gen,
            &session,
            &cache,
            key("m", &[1, 2, 3]),
            |_| {},
        ).unwrap();
        assert_eq!(finish, FinishReason::Cancelled);
        assert!(!persisted, "Cancelled MUST NOT persist");
        assert!(cache.exact(&key("m", &[1, 2, 3])).is_none());
    }

    #[test]
    fn drain_and_persist_skips_persist_on_error_finish() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"anything".to_vec());
        session.set_generate_script(scripted_finish(FinishReason::Error));
        let gen = Session::generate(
            &mut session,
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        let (_, persisted) = drain_and_persist(
            gen,
            &session,
            &cache,
            key("m", &[7]),
            |_| {},
        ).unwrap();
        assert!(!persisted);
    }

    #[test]
    fn drain_and_persist_swallows_snapshot_unsupported() {
        // Snapshot failure on a persistable finish must NOT
        // propagate as a decode error — the decode already
        // succeeded. Instead persisted=false is reported so the
        // caller can log cache-miss-on-write.
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"anything".to_vec());
        session.snapshot_error = Some(EngineError::UnsupportedTask("no snap".into()));
        session.set_generate_script(scripted_finish(FinishReason::Stop));
        let gen = Session::generate(
            &mut session,
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        let (finish, persisted) = drain_and_persist(
            gen,
            &session,
            &cache,
            key("m", &[1]),
            |_| {},
        ).unwrap();
        assert_eq!(finish, FinishReason::Stop);
        assert!(!persisted, "snapshot unsupported → persisted=false");
    }

    #[test]
    fn drain_and_persist_defaults_to_length_when_no_finish_event() {
        // A stream that ends via `None` without emitting Finish
        // is treated as Length — matches the ggml adapter's
        // max-token termination behavior.
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"post-length".to_vec());
        session.set_generate_script(vec![
            GenerationEvent::Text(TextEvent { text: "abc".into() }),
        ]);
        let gen = Session::generate(
            &mut session,
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        let (finish, persisted) = drain_and_persist(
            gen,
            &session,
            &cache,
            key("m", &[2]),
            |_| {},
        ).unwrap();
        assert_eq!(finish, FinishReason::Length);
        assert!(persisted, "Length is persistable");
    }

    #[test]
    fn generate_with_cache_batch_facade_composes_all_three() {
        let cache = InMemoryPrefixCache::new(4);
        cache.insert(PrefixEntry {
            key: key("m", &[1, 2, 3]),
            state: b"cached-warm".to_vec(),
        });
        let mut session = FakeSession::new(b"final".to_vec());
        session.set_generate_script(scripted_finish(FinishReason::Stop));
        let result = generate_with_cache(
            &mut session,
            &cache,
            key("m", &[1, 2, 3]),
            &[],
            &GenerationOptions::default(),
        ).unwrap();
        assert!(result.warmed, "cache hit → warmed");
        assert_eq!(result.finish, FinishReason::Stop);
        assert!(result.persisted, "Stop finish → persisted");
        // Event stream collected verbatim.
        assert_eq!(result.events.len(), 3);
        assert!(matches!(result.events[2], GenerationEvent::Finish(FinishReason::Stop)));
        // Overwrote the cache entry with post-decode state
        // (warm-load bytes were "cached-warm"; FakeSession's
        // generate appends "+gen" to simulate KV mutation).
        let entry = cache.exact(&key("m", &[1, 2, 3])).unwrap();
        assert_eq!(entry.state, b"cached-warm+gen");
    }

    // ── multi-seq helpers ────────────────────────────────────

    // FakeSession that records per-seq snapshot/restore calls so
    // the seq-aware helpers can be exercised against a scripted
    // multi-seq surface.
    #[derive(Debug)]
    struct MultiSeqSession {
        payloads: Mutex<std::collections::HashMap<i32, Vec<u8>>>,
        last_snapshot_seq: Mutex<Option<i32>>,
        last_restore_seq: Mutex<Option<i32>>,
    }
    impl MultiSeqSession {
        fn new() -> Self {
            Self {
                payloads: Mutex::new(std::collections::HashMap::new()),
                last_snapshot_seq: Mutex::new(None),
                last_restore_seq: Mutex::new(None),
            }
        }
        fn set_payload(&self, seq: i32, bytes: Vec<u8>) {
            self.payloads.lock().unwrap().insert(seq, bytes);
        }
    }
    impl Session for MultiSeqSession {
        fn generate(
            &mut self,
            _m: &[Message],
            _o: &GenerationOptions,
        ) -> Result<Box<dyn Generation>, GenerationError> {
            unimplemented!("multi-seq session tests never hit generate")
        }
        fn reset(&mut self) {}
        fn stats(&self) -> SessionStats { SessionStats::default() }
        fn snapshot_seq(&self, seq_id: i32) -> Result<Vec<u8>, EngineError> {
            *self.last_snapshot_seq.lock().unwrap() = Some(seq_id);
            let map = self.payloads.lock().unwrap();
            map.get(&seq_id)
                .cloned()
                .ok_or_else(|| EngineError::InvalidInput(
                    format!("no payload primed for seq {seq_id}")
                ))
        }
        fn restore_seq(&mut self, seq_id: i32, snapshot: &[u8]) -> Result<(), EngineError> {
            *self.last_restore_seq.lock().unwrap() = Some(seq_id);
            self.payloads.lock().unwrap().insert(seq_id, snapshot.to_vec());
            Ok(())
        }
    }

    #[test]
    fn persist_and_warm_multi_seq_roundtrips_bytes_per_seq() {
        let cache = InMemoryPrefixCache::new(8);
        let source = MultiSeqSession::new();
        source.set_payload(0, b"branch-A-state".to_vec());
        source.set_payload(3, b"branch-B-state".to_vec());

        // Persist each branch under a distinct key.
        persist_to_cache_seq(&source, &cache, key("m", &[1, 2, 3]), 0).unwrap();
        persist_to_cache_seq(&source, &cache, key("m", &[9, 9, 9]), 3).unwrap();
        assert_eq!(cache.len(), 2);

        // Fresh session — warm each branch into its own seq id.
        let mut target = MultiSeqSession::new();
        let a = try_warm_from_cache_seq(&mut target, &cache, &key("m", &[1, 2, 3]), 0).unwrap();
        let b = try_warm_from_cache_seq(&mut target, &cache, &key("m", &[9, 9, 9]), 3).unwrap();
        assert!(a && b, "both branches must warm-load");

        let payloads = target.payloads.lock().unwrap();
        assert_eq!(payloads.get(&0).unwrap(), b"branch-A-state");
        assert_eq!(payloads.get(&3).unwrap(), b"branch-B-state");
    }

    #[test]
    fn warm_seq_miss_returns_false_without_restore() {
        let cache = InMemoryPrefixCache::new(4);
        let mut target = MultiSeqSession::new();
        let hit = try_warm_from_cache_seq(&mut target, &cache, &key("m", &[7]), 2).unwrap();
        assert!(!hit);
        assert_eq!(*target.last_restore_seq.lock().unwrap(), None);
    }

    #[test]
    fn persist_seq_records_correct_seq_id() {
        let cache = InMemoryPrefixCache::new(4);
        let source = MultiSeqSession::new();
        source.set_payload(7, b"only-seq-7".to_vec());
        persist_to_cache_seq(&source, &cache, key("m", &[5]), 7).unwrap();
        assert_eq!(*source.last_snapshot_seq.lock().unwrap(), Some(7));
        let entry = cache.exact(&key("m", &[5])).unwrap();
        assert_eq!(entry.state, b"only-seq-7");
    }

    #[test]
    fn is_persistable_finish_matrix() {
        assert!(is_persistable_finish(FinishReason::Stop));
        assert!(is_persistable_finish(FinishReason::Length));
        assert!(is_persistable_finish(FinishReason::ToolCall));
        assert!(is_persistable_finish(FinishReason::ContentFilter));
        assert!(!is_persistable_finish(FinishReason::Cancelled));
        assert!(!is_persistable_finish(FinishReason::Error));
    }

    #[test]
    fn session_with_cache_wrapper_composes_helpers() {
        let cache = InMemoryPrefixCache::new(4);
        let mut session = FakeSession::new(b"initial".to_vec());
        {
            let bundle = SessionWithCache::new(&mut session, &cache);
            bundle.persist(key("m", &[9])).unwrap();
        }
        // Re-warm through the wrapper.
        {
            let mut bundle = SessionWithCache::new(&mut session, &cache);
            assert!(bundle.try_warm(&key("m", &[9])).unwrap());
        }
    }
}
