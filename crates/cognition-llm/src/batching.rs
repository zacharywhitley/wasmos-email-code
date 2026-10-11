//! §9-Phase-9 multi-request batching — combine multiple
//! concurrent generate() calls into a single engine batch to
//! amortize kernel launch + prefill cost.
//!
//! # SPI shape
//!
//! Adapters that can batch multiple sessions declare it via
//! the [`BatchingBackend`] trait; front-ends (e.g., the
//! OpenAI-compat server) route multiple in-flight requests
//! through [`BatchingBackend::submit_batch`] instead of
//! opening independent sessions.
//!
//! # What this module IS
//!
//! - [`BatchRequest`] — one entry in a batch (prompt +
//!   options + a return channel).
//! - [`BatchingBackend`] trait — the seam a real batching
//!   backend implements. Default impls provided so callers
//!   can query without erroring.
//! - [`NoopBatcher`] — pass-through: sequential run of the
//!   requests. Correct for backends without native batching;
//!   lets front-ends code against the trait uniformly.
//!
//! # What this module is NOT
//!
//! - Continuous batching (vLLM-style dynamic batching where
//!   in-flight requests join a running batch). That requires
//!   engine-internal state exposure we don't have; if a
//!   backend supports it, it implements `BatchingBackend`
//!   with its own scheduler underneath.
//! - Priority queueing, request coalescing, admission control.
//!   Those are policy layers on top.

use crate::engine::{EngineModel, Generation};
use crate::error::GenerationError;
use crate::types::{GenerationOptions, Message, SessionOptions};

/// One request in a batch.
pub struct BatchRequest<'a> {
    pub messages: &'a [Message],
    pub options: &'a GenerationOptions,
    pub session_options: &'a SessionOptions,
}

/// Trait a backend implements to advertise multi-request
/// batching. Not object-safe by default — it takes a slice of
/// heterogeneous requests + returns a Vec of generations that
/// each hold engine-specific state.
pub trait BatchingBackend: Send + Sync {
    /// Batch capacity: max requests the backend can combine
    /// into one batch. Returning 1 signals "no batching
    /// support" and callers should route through the normal
    /// per-session path.
    fn batch_capacity(&self) -> usize {
        1
    }

    /// Submit N requests as a single batch. Returns N
    /// generations in the same order as the input. Backends
    /// that can't handle N > batch_capacity() split
    /// internally.
    fn submit_batch(
        &self,
        requests: &[BatchRequest<'_>],
    ) -> Result<Vec<Box<dyn Generation>>, GenerationError>;

    /// Advisory: whether this backend does continuous
    /// batching (in-flight requests can join a running batch).
    /// Callers using this for scheduler hints; not required
    /// for correctness.
    fn is_continuous(&self) -> bool {
        false
    }
}

/// Pass-through batcher — runs each request sequentially
/// through the wrapped model. `batch_capacity` reports 1 so
/// callers know this is not a real batching path.
///
/// Used by the OpenAI-compat server when the underlying
/// engine doesn't implement `BatchingBackend`: the server
/// keeps a uniform `BatchingBackend` interface and this
/// wrapper degenerates to sequential execution.
pub struct NoopBatcher<M: EngineModel + ?Sized> {
    pub model: std::sync::Arc<std::sync::Mutex<Box<M>>>,
}

impl<M: EngineModel + ?Sized> std::fmt::Debug for NoopBatcher<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoopBatcher").finish_non_exhaustive()
    }
}

impl<M: EngineModel + ?Sized> BatchingBackend for NoopBatcher<M> {
    fn batch_capacity(&self) -> usize {
        1
    }
    fn submit_batch(
        &self,
        requests: &[BatchRequest<'_>],
    ) -> Result<Vec<Box<dyn Generation>>, GenerationError> {
        let mut out = Vec::with_capacity(requests.len());
        let guard = self
            .model
            .lock()
            .map_err(|_| GenerationError::EngineFailure("model mutex poisoned".into()))?;
        for req in requests {
            let mut session = guard
                .create_session(req.session_options)
                .map_err(|e| GenerationError::EngineFailure(e.to_string()))?;
            let gen = session.generate(req.messages, req.options)?;
            // Wrap so the session outlives the generation.
            out.push(Box::new(SessionOwned {
                _session: session,
                inner: gen,
            }) as Box<dyn Generation>);
        }
        Ok(out)
    }
}

struct SessionOwned {
    _session: Box<dyn crate::engine::Session>,
    inner: Box<dyn Generation>,
}
impl std::fmt::Debug for SessionOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionOwned").finish_non_exhaustive()
    }
}
impl Generation for SessionOwned {
    fn next(&mut self) -> Result<Option<crate::types::GenerationEvent>, GenerationError> {
        self.inner.next()
    }
    fn cancel(&mut self) {
        self.inner.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{types::Role, LlmEngine, LoadOptions, MockEngine, Message};
    use std::sync::{Arc, Mutex};

    #[test]
    fn noop_batcher_runs_requests_sequentially() {
        let engine = MockEngine::new();
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let batcher = NoopBatcher {
            model: Arc::new(Mutex::new(model)),
        };

        let msgs_a = vec![Message::text(Role::User, "hello alpha")];
        let msgs_b = vec![Message::text(Role::User, "hello beta")];
        let opts = GenerationOptions::default();
        let sopts = SessionOptions::default();
        let batch = vec![
            BatchRequest {
                messages: &msgs_a,
                options: &opts,
                session_options: &sopts,
            },
            BatchRequest {
                messages: &msgs_b,
                options: &opts,
                session_options: &sopts,
            },
        ];
        let mut gens = batcher.submit_batch(&batch).unwrap();
        assert_eq!(gens.len(), 2);
        // Drain each — mock emits per-word text.
        let text_a = drain_text(&mut gens[0]);
        let text_b = drain_text(&mut gens[1]);
        assert!(text_a.contains("alpha"));
        assert!(text_b.contains("beta"));
    }

    #[test]
    fn noop_batcher_reports_capacity_one() {
        let engine = MockEngine::new();
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let batcher = NoopBatcher {
            model: Arc::new(Mutex::new(model)),
        };
        assert_eq!(batcher.batch_capacity(), 1);
        assert!(!batcher.is_continuous());
    }

    fn drain_text(gen: &mut Box<dyn Generation>) -> String {
        let mut out = String::new();
        while let Some(ev) = gen.next().unwrap() {
            match ev {
                crate::types::GenerationEvent::Text(t) => out.push_str(&t.text),
                crate::types::GenerationEvent::Finish(_) => break,
                _ => {}
            }
        }
        out
    }
}
