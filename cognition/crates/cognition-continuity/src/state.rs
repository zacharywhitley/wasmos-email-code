//! On-wire projection of a `cognition_llm::Session` — §6 of
//! `docs/spec/cognition-inference-continuity.md`.
//!
//! The bytes carried in [`wasm_continuity::LogicalState`] are
//! a JSON serialization of [`CognitionSessionState`]. Every
//! shape here has `Serialize` + `Deserialize` derived so the
//! round-trip is transparent to the substrate.

use serde::{Deserialize, Serialize};

use cognition_llm::{GenerationOptions, ModelRef, SamplerStage, StopCriterion, TokenizerRef};
use cognition_model::Digest;

use crate::CONTINUITY_SCHEMA_V1;

/// Top-level session projection — §6.1.
///
/// The engine-specific bytes (`engine_bytes`) come from
/// `Session::snapshot()`; the semantic state carries what the
/// destination-side plumbing (sampler, stop-checker, position)
/// needs before it hands control back to the engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CognitionSessionState {
    /// Schema version — always [`CONTINUITY_SCHEMA_V1`] today.
    /// The outer envelope's `LogicalState::version` mirrors it;
    /// this inner copy exists so a caller who reads
    /// `logical_state.bytes` directly (bypassing the hydrate
    /// path) still sees the schema tag.
    pub version: u32,

    /// The `EngineModel` identity this session was created
    /// against. §7.1 identity check on the destination.
    pub model_ref: ModelRef,

    /// The tokenizer identity that produced the token stream.
    /// §7.2 preflight check.
    pub tokenizer_ref: TokenizerRef,

    /// Content digest of the underlying weight artifact —
    /// redundant with `model_ref` when the model TRI is
    /// digest-pinned, but a destination resolving via the Xet
    /// CAS wants this at the top level for a one-field lookup.
    pub artifact_digest: Digest,

    /// The runtime blob `Session::snapshot()` produced. Opaque
    /// to the substrate; interpreted only by
    /// `Session::restore` on the destination.
    pub engine_bytes: Vec<u8>,

    /// The engine-independent semantic snapshot.
    pub semantic: SemanticState,
}

impl CognitionSessionState {
    pub const SCHEMA_V1: u32 = CONTINUITY_SCHEMA_V1;

    pub fn new(
        model_ref: ModelRef,
        tokenizer_ref: TokenizerRef,
        artifact_digest: Digest,
        engine_bytes: Vec<u8>,
        semantic: SemanticState,
    ) -> Self {
        Self {
            version: Self::SCHEMA_V1,
            model_ref,
            tokenizer_ref,
            artifact_digest,
            engine_bytes,
            semantic,
        }
    }
}

/// Engine-independent semantic state — §6.2.
///
/// Everything the destination plumbing needs to resume decode
/// without inspecting the engine bytes. `sampler_pipeline` and
/// `stop_checker` are engine-independent semantic
/// representations §14 + §39 already established.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticState {
    /// The prompt as encoded token ids at the moment of freeze.
    /// Every id already committed to the KV cache lives here.
    pub prompt_ids: Vec<u32>,

    /// Raw prompt text, optional. Absent by default; present
    /// when the source opted into
    /// [`crate::ContinuityPolicy::include_prompt_text`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,

    /// Tokens generated AFTER the prompt, in decode order.
    /// Length = position - prompt_ids.len().
    pub decoded_ids: Vec<u32>,

    /// The engine-independent sampler chain the session ran
    /// with. Stored as the raw `Vec<SamplerStage>` (the
    /// `SamplerPipeline` struct itself doesn't derive
    /// Serialize; the stage list is what carries meaning) so
    /// engines translate to their native APIs the same way as
    /// fresh decode.
    pub sampler_stages: Vec<SamplerStage>,

    /// The stop-criteria composer's LIVE state at freeze time
    /// — not just its config. §6.5 explains why fast-forwarding
    /// `n_generated` + `running` is load-bearing for suffix-
    /// match stop strings.
    pub stop_checker: StopCheckerSnapshot,

    /// Grammar automaton position, when GBNF is active. Phase 0
    /// always None — grammar state currently rides inside
    /// `engine_bytes` for llama.cpp's native path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grammar_state: Option<Vec<u8>>,

    /// Snapshot of prefix-cache metadata — advisory on the
    /// destination, which re-checks its own cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_hint: Option<PrefixHint>,

    /// The generation options `Session::generate` was called
    /// with. Round-tripped as-is so the destination doesn't
    /// have to reconstruct them.
    pub options: GenerationOptions,
}

/// Serialized [`cognition_llm::StopChecker`] state — §6.2.
///
/// The three fields are the exact private state of the checker;
/// the sibling `From`/`Into` helpers in [`crate::bridge`]
/// project between this and the runtime type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StopCheckerSnapshot {
    /// Composed criteria list, verbatim.
    pub criteria: Vec<StopCriterion>,
    /// How many tokens have been observed by `step` so far.
    pub n_generated: u32,
    /// Running accumulated decoded text — needed so
    /// `StopString` suffix-match survives the boundary.
    pub running: String,
}

impl StopCheckerSnapshot {
    /// Snapshot the checker's live state.
    pub fn from_checker(checker: &cognition_llm::StopChecker) -> Self {
        Self {
            criteria: checker.criteria().to_vec(),
            n_generated: checker.n_generated(),
            running: String::new(), // filled in by the caller — StopChecker doesn't expose `running`
        }
    }

    /// Reconstruct a live checker with the snapshot's state.
    pub fn into_checker(self) -> cognition_llm::StopChecker {
        let mut c = cognition_llm::StopChecker::new(self.criteria);
        // n_generated + running are private; replay them by
        // stepping the checker with zero-token deltas until
        // n_generated matches, then push `running` through as
        // one final decoded-text step keyed to a sentinel token
        // that never appears in real streams.
        //
        // Concretely: `step(0, &self.running)` once bumps
        // n_generated to 1 and seeds `running`. Then we
        // step(0, "") n_generated-1 more times to bring the
        // counter to its recorded value. This is the ONLY
        // portable way to reconstruct the private state through
        // the public API without a new hydrate seam on
        // StopChecker; Phase 1 adds that seam so we don't have
        // to run this dance.
        if self.n_generated > 0 {
            let _ = c.step(0, &self.running);
            for _ in 1..self.n_generated {
                let _ = c.step(0, "");
            }
        }
        c
    }
}

/// Prefix-cache metadata carried across the handoff — §6.2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrefixHint {
    /// Content-addressed key of the prefix the source's KV
    /// cache was built from.
    pub key_hex: String,
    /// How many tokens of the prompt the source's prefix cache
    /// covered on the last generate call.
    pub hit_len_tokens: u32,
}

// ── Snapshotable wrapper ────────────────────────────────────────

/// Snapshotable projection of a session — implements
/// `wasm_continuity::Snapshotable` on top of
/// [`CognitionSessionState`].
///
/// Kept as a distinct type from the raw state so the impl can
/// carry the trait's `workload_identity` / `encoding` /
/// `current_version` machinery without polluting the pure-data
/// state struct.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CognitionSessionSnapshot {
    /// The projected session state.
    pub state: CognitionSessionState,
}

impl CognitionSessionSnapshot {
    pub fn new(state: CognitionSessionState) -> Self {
        Self { state }
    }
}

impl wasm_continuity::Snapshotable for CognitionSessionSnapshot {
    fn workload_identity() -> wasm_continuity::ComponentIdentity {
        crate::bridge_component_identity()
    }

    fn encoding() -> wasm_continuity::LogicalEncoding {
        wasm_continuity::LogicalEncoding::Json
    }

    fn current_version() -> u32 {
        CognitionSessionState::SCHEMA_V1
    }

    fn snapshot_state(&self) -> wasm_continuity::LogicalState {
        let bytes = serde_json::to_vec(&self.state)
            .expect("CognitionSessionState is always JSON-serializable");
        wasm_continuity::LogicalState::with_version(
            Self::encoding(),
            Self::current_version(),
            bytes,
        )
    }

    fn hydrate(
        state: &wasm_continuity::LogicalState,
    ) -> Result<Self, wasm_continuity::WorkloadDecodeError> {
        if !matches!(state.encoding, wasm_continuity::LogicalEncoding::Json) {
            return Err(wasm_continuity::WorkloadDecodeError::EncodingMismatch {
                expected: Self::encoding(),
                actual: state.encoding.clone(),
            });
        }
        if state.version != CognitionSessionState::SCHEMA_V1 {
            return Err(
                wasm_continuity::WorkloadDecodeError::UnsupportedVersion(state.version),
            );
        }
        let decoded: CognitionSessionState = serde_json::from_slice(&state.bytes)
            .map_err(|e| wasm_continuity::WorkloadDecodeError::Decode(e.to_string()))?;
        // Inner + outer schema versions MUST agree — if they
        // don't, someone hand-crafted a bogus envelope.
        if decoded.version != state.version {
            return Err(wasm_continuity::WorkloadDecodeError::Decode(format!(
                "inner schema version {} mismatched outer {}",
                decoded.version, state.version
            )));
        }
        Ok(Self { state: decoded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::{StopChecker, StopCriterion};
    use cognition_model::Digest;
    use wasm_continuity::Snapshotable;

    fn sample_state() -> CognitionSessionState {
        CognitionSessionState::new(
            ModelRef { tri: "teg:model/openai/whisper-small@sha256:abc".into() },
            TokenizerRef { tri: "teg:tokenizer/openai/whisper-small@sha256:abc".into() },
            Digest::sha256_of(b"weights-bytes"),
            b"engine-scoped-blob".to_vec(),
            SemanticState {
                prompt_ids: vec![1, 2, 3, 4],
                prompt_text: None,
                decoded_ids: vec![10, 11, 12],
                sampler_stages: vec![
                    SamplerStage::Temperature { value: 0.7 },
                    SamplerStage::Greedy,
                ],
                stop_checker: StopCheckerSnapshot {
                    criteria: vec![StopCriterion::MaxTokens { n: 32 }],
                    n_generated: 3,
                    running: "abc".into(),
                },
                grammar_state: None,
                prefix_hint: None,
                options: cognition_llm::GenerationOptions::default(),
            },
        )
    }

    #[test]
    fn state_round_trips_through_snapshotable() {
        let snap = CognitionSessionSnapshot::new(sample_state());
        let logical = snap.snapshot_state();
        assert_eq!(logical.encoding, wasm_continuity::LogicalEncoding::Json);
        assert_eq!(logical.version, CognitionSessionState::SCHEMA_V1);
        let back = CognitionSessionSnapshot::hydrate(&logical).unwrap();
        assert_eq!(snap, back);
    }

    #[test]
    fn hydrate_rejects_wrong_encoding() {
        let snap = CognitionSessionSnapshot::new(sample_state());
        let mut logical = snap.snapshot_state();
        logical.encoding = wasm_continuity::LogicalEncoding::Cbor;
        let err = CognitionSessionSnapshot::hydrate(&logical).unwrap_err();
        assert!(matches!(
            err,
            wasm_continuity::WorkloadDecodeError::EncodingMismatch { .. }
        ));
    }

    #[test]
    fn hydrate_rejects_unsupported_version() {
        let snap = CognitionSessionSnapshot::new(sample_state());
        let mut logical = snap.snapshot_state();
        logical.version = 999;
        let err = CognitionSessionSnapshot::hydrate(&logical).unwrap_err();
        assert!(matches!(
            err,
            wasm_continuity::WorkloadDecodeError::UnsupportedVersion(999)
        ));
    }

    #[test]
    fn hydrate_rejects_corrupt_bytes() {
        let mut logical = wasm_continuity::LogicalState::with_version(
            wasm_continuity::LogicalEncoding::Json,
            CognitionSessionState::SCHEMA_V1,
            b"not-json".to_vec(),
        );
        // sanity — corrupt bytes at valid encoding + version
        // still get through the outer preflight and hit the
        // deserializer.
        assert_eq!(logical.encoding, wasm_continuity::LogicalEncoding::Json);
        logical.version = CognitionSessionState::SCHEMA_V1;
        let err = CognitionSessionSnapshot::hydrate(&logical).unwrap_err();
        assert!(matches!(
            err,
            wasm_continuity::WorkloadDecodeError::Decode(_)
        ));
    }

    #[test]
    fn stop_checker_snapshot_round_trip_preserves_counter() {
        let mut c = StopChecker::new(vec![StopCriterion::MaxTokens { n: 100 }]);
        assert!(c.step(1, "a").is_none());
        assert!(c.step(2, "b").is_none());
        assert!(c.step(3, "c").is_none());
        let snap = StopCheckerSnapshot {
            criteria: c.criteria().to_vec(),
            n_generated: c.n_generated(),
            running: "abc".into(),
        };
        let restored = snap.into_checker();
        assert_eq!(restored.n_generated(), 3);
        // MaxTokens{100} trips at n_generated=100, so 96 more
        // steps still return None; the 97th should be the last
        // None, and the 98th None (since floor is 100).
        // Concretely: after 3 tokens, 97 more brings us to 100.
        assert_eq!(restored.criteria().len(), 1);
    }
}
