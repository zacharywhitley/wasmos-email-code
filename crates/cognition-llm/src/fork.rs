//! §9-Phase-9 session fork — duplicate a session's live state
//! into an independent second session or into a second seq
//! within the same session.
//!
//! # Purpose
//!
//! Session fork is the primitive branching conversations rest
//! on: two chats that share the same system prompt + first N
//! turns can share the KV cache up to the branch point, and
//! only diverge after. Also underpins speculative decoding
//! variants that need a "verify" session parallel to the
//! "draft" session.
//!
//! # Three shapes
//!
//! - **Cross-session, whole-state**: [`fork`] /
//!   [`fork_via_snapshot`]. Uses [`Session::snapshot`] +
//!   [`Session::restore`]. Engine-independent, correct for
//!   any backend with snapshot/restore.
//! - **Cross-session, single-seq**: [`fork_seq`] /
//!   [`fork_via_snapshot_seq`]. Uses
//!   [`Session::snapshot_seq`] + [`Session::restore_seq`].
//!   Same-seq only (blob carries seq_id in its header). Wins
//!   over the whole-state variant when only one of many seqs
//!   needs to move.
//! - **In-place, same session**: [`fork_within`] /
//!   [`Session::fork_within`]. No serialize round-trip; maps
//!   directly to backend seq-copy primitives (llama.cpp's
//!   `llama_memory_seq_cp`). The natural primitive for
//!   branching-within-one-conversation.
//!
//! # Not: cross-model fork
//!
//! The target session MUST be created from the same
//! [`EngineModel`] as the source — a KV cache is engine +
//! model-shape-scoped. All three shapes inherit that
//! constraint (snapshot variants via the v4 header's model
//! identity check; fork_within is single-session by
//! construction).

use crate::engine::{EngineModel, Session};
use crate::error::EngineError;
use crate::types::SessionOptions;

/// Fork a session by snapshot round-trip.
///
/// Creates a fresh session off `model` with `options`, then
/// restores the source session's snapshot into it. On success
/// the returned session has the same runtime state as
/// `source`.
///
/// Fails with [`EngineError::UnsupportedTask`] on backends
/// whose Session::snapshot / restore aren't implemented — the
/// engine's own error message flows through.
pub fn fork_via_snapshot(
    source: &dyn Session,
    model: &dyn EngineModel,
    options: &SessionOptions,
) -> Result<Box<dyn Session>, EngineError> {
    let snapshot = source.snapshot()?;
    let mut target = model.create_session(options)?;
    target.restore(&snapshot)?;
    Ok(target)
}

/// Convenience — fork with the parent session's default
/// options.
pub fn fork(
    source: &dyn Session,
    model: &dyn EngineModel,
) -> Result<Box<dyn Session>, EngineError> {
    fork_via_snapshot(source, model, &SessionOptions::default())
}

/// Fork a single sequence's KV state from `source` into a
/// fresh session created off `model`, both scoped to the same
/// `seq_id`.
///
/// Uses [`crate::Session::snapshot_seq`] +
/// [`crate::Session::restore_seq`], so backends that support
/// multi-seq get the surgical single-seq copy; backends
/// without multi-seq surface `UnsupportedTask` naming the
/// seq_id per the default trait impls.
///
/// # Same-seq only
///
/// The snapshot blob carries `seq_id` in its header and
/// restore rejects a mismatch. Cross-seq fork (e.g. source's
/// seq 3 into target's seq 0) would need a blob header
/// rewrite — deferred, not part of this scope. The common
/// branching-conversation shape (parent + child both on the
/// same seq) is what this covers.
///
/// # Same-model constraint
///
/// KV cache is engine + model-shape-scoped. The v4 snapshot
/// header carries a model identity that restore checks; a
/// cross-model fork surfaces as `InvalidInput` from the
/// underlying restore.
pub fn fork_via_snapshot_seq(
    source: &dyn Session,
    model: &dyn EngineModel,
    options: &SessionOptions,
    seq_id: i32,
) -> Result<Box<dyn Session>, EngineError> {
    let snapshot = source.snapshot_seq(seq_id)?;
    let mut target = model.create_session(options)?;
    target.restore_seq(seq_id, &snapshot)?;
    Ok(target)
}

/// Convenience — same-seq fork with the parent session's
/// default options.
pub fn fork_seq(
    source: &dyn Session,
    model: &dyn EngineModel,
    seq_id: i32,
) -> Result<Box<dyn Session>, EngineError> {
    fork_via_snapshot_seq(source, model, &SessionOptions::default(), seq_id)
}

/// In-place seq fork on a single session — duplicate
/// `source_seq`'s KV state into `dest_seq` on the same live
/// session without a serialize round-trip.
///
/// This is a thin re-export of [`crate::Session::fork_within`]
/// for symmetry with [`fork`] / [`fork_seq`]; callers can hit
/// the trait method directly if they prefer. Prefer this over
/// [`fork_via_snapshot_seq`] when both branches will run on
/// the same session — backends with a native seq-copy
/// primitive (llama.cpp) avoid the serialize round-trip.
pub fn fork_within(
    session: &mut dyn Session,
    source_seq: i32,
    dest_seq: i32,
) -> Result<(), EngineError> {
    session.fork_within(source_seq, dest_seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        error::GenerationError,
        types::{
            GenerationEvent, GenerationOptions, LoadOptions, MemoryInfo, Message,
            SessionStats, TokenizerRef,
        },
        Generation, LlmEngine, MockEngine,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn fork_via_snapshot_on_mock_reports_unsupported_task() {
        // MockEngine doesn't implement snapshot/restore, so
        // fork_via_snapshot MUST surface that as
        // UnsupportedTask verbatim — proves the fallthrough
        // path works even when the engine can't fork.
        let engine = MockEngine::new();
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let session = model.create_session(&SessionOptions::default()).unwrap();
        let err = fork(session.as_ref(), model.as_ref()).unwrap_err();
        assert!(matches!(err, EngineError::UnsupportedTask(_)));
    }

    /// Fake session that snapshots to a fixed byte payload
    /// and counts restore calls — enough to prove the fork
    /// helper drives the round-trip.
    struct RecordingSession {
        payload: Vec<u8>,
        restored: Arc<AtomicUsize>,
    }
    impl std::fmt::Debug for RecordingSession {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("RecordingSession").finish()
        }
    }
    impl Session for RecordingSession {
        fn generate(
            &mut self,
            _msgs: &[Message],
            _opts: &GenerationOptions,
        ) -> Result<Box<dyn Generation>, GenerationError> {
            unimplemented!("not exercised")
        }
        fn reset(&mut self) {}
        fn stats(&self) -> SessionStats {
            SessionStats::default()
        }
        fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
            Ok(self.payload.clone())
        }
        fn restore(&mut self, snapshot: &[u8]) -> Result<(), EngineError> {
            assert_eq!(snapshot, &self.payload[..], "roundtrip payload must match");
            self.restored.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct RecordingModel {
        payload: Vec<u8>,
        restored: Arc<AtomicUsize>,
    }
    impl EngineModel for RecordingModel {
        fn create_session(
            &self,
            _o: &SessionOptions,
        ) -> Result<Box<dyn Session>, EngineError> {
            Ok(Box::new(RecordingSession {
                payload: self.payload.clone(),
                restored: Arc::clone(&self.restored),
            }))
        }
        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo::default()
        }
        fn tokenizer_ref(&self) -> TokenizerRef {
            TokenizerRef { tri: String::new() }
        }
    }

    #[test]
    fn fork_via_snapshot_drives_snapshot_restore_roundtrip() {
        let restored = Arc::new(AtomicUsize::new(0));
        let model = RecordingModel {
            payload: b"COGSNAP-payload-bytes".to_vec(),
            restored: Arc::clone(&restored),
        };
        let source = model.create_session(&SessionOptions::default()).unwrap();
        let _forked = fork(source.as_ref(), &model).unwrap();
        assert_eq!(
            restored.load(Ordering::SeqCst),
            1,
            "fork_via_snapshot must trigger exactly one restore on the target"
        );
    }

    // ── §Phase 9 multi-seq fork ───────────────────────────

    #[test]
    fn fork_seq_zero_uses_snapshot_restore_delegation() {
        // RecordingSession implements only snapshot/restore.
        // Session::snapshot_seq(0) defaults to snapshot();
        // restore_seq(0, ...) defaults to restore(). So a
        // seq=0 fork_seq call must go through the same
        // roundtrip and increment the restore counter exactly
        // once — proves the seq-aware helper reuses the
        // single-seq machinery when seq_id is 0.
        let restored = Arc::new(AtomicUsize::new(0));
        let model = RecordingModel {
            payload: b"COGSNAP-payload-bytes".to_vec(),
            restored: Arc::clone(&restored),
        };
        let source = model.create_session(&SessionOptions::default()).unwrap();
        let _forked = fork_seq(source.as_ref(), &model, 0).unwrap();
        assert_eq!(
            restored.load(Ordering::SeqCst),
            1,
            "fork_seq(0) must delegate through snapshot/restore exactly once"
        );
    }

    #[test]
    fn fork_seq_nonzero_surfaces_unsupported_task_from_default() {
        // A backend without multi-seq support returns
        // UnsupportedTask from Session::snapshot_seq(N) for
        // N != 0. fork_seq must surface that verbatim —
        // callers see "this engine doesn't support seq 3"
        // rather than a silent fallthrough to seq 0.
        let restored = Arc::new(AtomicUsize::new(0));
        let model = RecordingModel {
            payload: b"COGSNAP-payload-bytes".to_vec(),
            restored: Arc::clone(&restored),
        };
        let source = model.create_session(&SessionOptions::default()).unwrap();
        let err = fork_seq(source.as_ref(), &model, 3).unwrap_err();
        match err {
            EngineError::UnsupportedTask(msg) => {
                assert!(msg.contains("seq 3"), "err should name seq_id: {msg}");
            }
            other => panic!("expected UnsupportedTask, got {other:?}"),
        }
        assert_eq!(
            restored.load(Ordering::SeqCst),
            0,
            "no restore should have been attempted"
        );
    }

    #[test]
    fn fork_seq_on_mock_reports_unsupported_task() {
        // MockEngine implements neither snapshot nor
        // snapshot_seq — fork_seq(0) hits the delegated
        // snapshot() default which returns UnsupportedTask.
        let engine = MockEngine::new();
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let session = model.create_session(&SessionOptions::default()).unwrap();
        let err = fork_seq(session.as_ref(), model.as_ref(), 0).unwrap_err();
        assert!(matches!(err, EngineError::UnsupportedTask(_)));
    }
}
