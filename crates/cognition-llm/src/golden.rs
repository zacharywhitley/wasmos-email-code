//! §55 golden tests — deterministic engine output pinned to a
//! fixture so regressions surface as fixture failures.
//!
//! # What a golden fixture is
//!
//! For a deterministic engine (greedy sampler or fixed seed),
//! the output for a given prompt is a function of:
//!
//! - the model digest (identity of the weights),
//! - the prompt token sequence,
//! - the sampler configuration.
//!
//! Given those, the engine SHOULD produce the same token IDs
//! every time. A golden fixture pins that expected output so
//! upstream changes (llama.cpp bumps, tokenizer changes,
//! sampler reordering) surface as fixture failures instead of
//! silent semantic drift.
//!
//! # Exact vs semantic conformance
//!
//! The spec §55 distinguishes two levels:
//!
//! - **Exact**: engine reproduces the fixture's token IDs
//!   verbatim. What a same-family engine (llama.cpp on same
//!   hardware) should hit.
//! - **Semantic**: engine reproduces the fixture's rendered
//!   text (tokens may re-split differently across engines with
//!   different tokenizers or numerical paths, but the
//!   flattened bytes match).
//!
//! [`GoldenComparison`] carries both — `token_ids_match` +
//! `rendered_text_match`. Callers assert on whichever level
//! their engine supports.
//!
//! # Where fixtures live
//!
//! Application-side: bundle as JSON files next to the test
//! that consumes them, load via [`GoldenFixture::from_json`].
//! Framework-side: [`MockEngineGoldens`] carries the
//! deterministic MockEngine fixtures the reference test suite
//! uses to prove the framework itself works.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::engine::{Generation, LlmEngine};
use crate::error::GenerationError;
use crate::types::{
    GenerationEvent, GenerationOptions, LoadOptions, Message, ModelRef, Role, SessionOptions,
};

/// A single golden test case — describes the fixture's
/// pinned expectations against a specific engine input.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GoldenFixture {
    /// Descriptive name for reporting.
    pub name: String,
    /// The TRI whose digest scopes this fixture to a specific
    /// weights identity. A fixture built against one model
    /// digest is meaningless when run against a different one
    /// — the caller MUST check this matches before asserting.
    pub model_tri: String,
    /// The prompt as a user-turn text. Held as text (not
    /// token IDs) so the fixture is engine-agnostic at the
    /// input layer; comparison at the token-ID level happens
    /// on the OUTPUT side.
    pub prompt: String,
    /// Sampler configuration. Golden tests need a
    /// deterministic sampler — greedy (temperature=0) or a
    /// fixed seed. Both shapes work; the fixture pins whichever
    /// produced the expected output.
    pub options: GenerationOptions,
    /// Expected output token IDs, in emission order. Empty
    /// when the fixture cares only about `expected_text`
    /// (semantic-only).
    #[serde(default)]
    pub expected_token_ids: Vec<u32>,
    /// Expected rendered text. Concatenation of all `Text`
    /// + `Token.piece` events. Empty when the fixture cares
    /// only about `expected_token_ids` (exact-only).
    #[serde(default)]
    pub expected_text: String,
}

/// Actual vs expected reconciliation.
#[derive(Debug, Clone, PartialEq)]
pub struct GoldenComparison {
    pub fixture_name: String,
    pub token_ids_match: bool,
    pub rendered_text_match: bool,
    pub actual_token_ids: Vec<u32>,
    pub actual_text: String,
}

impl GoldenComparison {
    /// Exact-conformance: token IDs identical AND text identical.
    pub fn is_exact(&self) -> bool {
        self.token_ids_match && self.rendered_text_match
    }

    /// Semantic-conformance: rendered text identical (token
    /// IDs may differ across engines with different
    /// tokenization paths).
    pub fn is_semantic(&self) -> bool {
        self.rendered_text_match
    }

    /// Human-readable diff.
    pub fn diff(&self, fixture: &GoldenFixture) -> String {
        let mut out = format!(
            "golden {name}: exact={exact} semantic={sem}",
            name = self.fixture_name,
            exact = self.is_exact(),
            sem = self.is_semantic(),
        );
        if !self.token_ids_match {
            out.push_str(&format!(
                "\n  token_ids expected={:?}\n  token_ids actual  ={:?}",
                fixture.expected_token_ids, self.actual_token_ids
            ));
        }
        if !self.rendered_text_match {
            out.push_str(&format!(
                "\n  text expected={:?}\n  text actual  ={:?}",
                fixture.expected_text, self.actual_text
            ));
        }
        out
    }
}

/// Run one fixture through `engine` + `artifact_bytes` and
/// compare against the pinned expectations.
///
/// Return does NOT panic — callers wrap in `assert!` at the
/// conformance level they care about (exact or semantic).
pub fn run_golden(
    fixture: &GoldenFixture,
    engine: &Arc<dyn LlmEngine>,
    artifact_bytes: &[u8],
) -> Result<GoldenComparison, GenerationError> {
    let model = engine
        .load(artifact_bytes, &LoadOptions::default())
        .map_err(|e| GenerationError::EngineFailure(format!("golden load: {e}")))?;
    let mut session = model
        .create_session(&SessionOptions::default())
        .map_err(|e| GenerationError::EngineFailure(format!("golden session: {e}")))?;
    let msgs = vec![Message::text(Role::User, fixture.prompt.clone())];
    let gen = session.generate(&msgs, &fixture.options)?;
    let events = drain(gen);

    let actual_token_ids: Vec<u32> = events
        .iter()
        .filter_map(|e| match e {
            GenerationEvent::Token(t) => Some(t.token),
            _ => None,
        })
        .collect();

    let mut actual_text = String::new();
    for e in &events {
        match e {
            GenerationEvent::Text(t) => actual_text.push_str(&t.text),
            GenerationEvent::Token(t) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    actual_text.push_str(s);
                }
            }
            _ => {}
        }
    }

    let token_ids_match = fixture.expected_token_ids.is_empty()
        || fixture.expected_token_ids == actual_token_ids;
    let rendered_text_match = fixture.expected_text.is_empty()
        || fixture.expected_text == actual_text;

    Ok(GoldenComparison {
        fixture_name: fixture.name.clone(),
        token_ids_match,
        rendered_text_match,
        actual_token_ids,
        actual_text,
    })
}

impl GoldenFixture {
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Update this fixture's expected fields from a live
    /// engine run. Useful for regenerating goldens after an
    /// intentional upstream change (llama.cpp version bump,
    /// tokenizer swap). Callers gate on human review before
    /// committing regenerated fixtures.
    pub fn refresh_from(
        &mut self,
        engine: &Arc<dyn LlmEngine>,
        artifact_bytes: &[u8],
    ) -> Result<(), GenerationError> {
        let cmp = run_golden(self, engine, artifact_bytes)?;
        self.expected_token_ids = cmp.actual_token_ids;
        self.expected_text = cmp.actual_text;
        Ok(())
    }

    /// Bundle multiple fixtures for a common model_tri.
    pub fn scope(&self, model_tri: &str) -> bool {
        self.model_tri == model_tri || self.model_tri.is_empty()
    }
}

/// Reference fixtures against MockEngine — proves the golden
/// framework itself works.
#[cfg(test)]
mod mock_engine_goldens {
    use super::*;
    use crate::MockEngine;

    fn mock_engine() -> Arc<dyn LlmEngine> {
        Arc::new(MockEngine::new())
    }

    #[test]
    fn mock_single_word_prompt_produces_expected_text() {
        // MockEngine emits per-word Text events; a single-word
        // prompt yields one Text event whose text = the word.
        let fixture = GoldenFixture {
            name: "mock_single_word".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "hello".into(),
            options: GenerationOptions::default(),
            expected_token_ids: Vec::new(), // MockEngine only emits Text, no Token IDs
            expected_text: "hello".into(),
        };
        let cmp = run_golden(&fixture, &mock_engine(), b"nonempty").unwrap();
        assert!(cmp.is_semantic(), "{}", cmp.diff(&fixture));
    }

    #[test]
    fn mock_multi_word_prompt_emits_words_in_order() {
        let fixture = GoldenFixture {
            name: "mock_multi_word".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "one two three".into(),
            options: GenerationOptions::default(),
            expected_token_ids: Vec::new(),
            // Mock concatenates whitespace-split words as text
            // events; the rendered text is the concatenation.
            expected_text: "onetwothree".into(),
        };
        let cmp = run_golden(&fixture, &mock_engine(), b"nonempty").unwrap();
        assert!(cmp.is_semantic(), "{}", cmp.diff(&fixture));
    }

    #[test]
    fn mock_max_tokens_caps_output() {
        let fixture = GoldenFixture {
            name: "mock_max_tokens".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "one two three four five".into(),
            options: GenerationOptions {
                max_output_tokens: Some(2),
                ..GenerationOptions::default()
            },
            expected_token_ids: Vec::new(),
            expected_text: "onetwo".into(),
        };
        let cmp = run_golden(&fixture, &mock_engine(), b"nonempty").unwrap();
        assert!(cmp.is_semantic(), "{}", cmp.diff(&fixture));
    }

    #[test]
    fn diff_reports_mismatch_readably() {
        let fixture = GoldenFixture {
            name: "will_diverge".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "hello".into(),
            options: GenerationOptions::default(),
            expected_token_ids: Vec::new(),
            expected_text: "not what the mock produces".into(),
        };
        let cmp = run_golden(&fixture, &mock_engine(), b"nonempty").unwrap();
        assert!(!cmp.is_semantic());
        let d = cmp.diff(&fixture);
        assert!(d.contains("expected"));
        assert!(d.contains("actual"));
    }

    #[test]
    fn refresh_from_updates_expected_fields() {
        // Start with wrong expectations, run refresh, verify
        // the fixture now matches its own live output.
        let mut fixture = GoldenFixture {
            name: "refresh_test".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "one two".into(),
            options: GenerationOptions::default(),
            expected_token_ids: Vec::new(),
            expected_text: "wrong initial value".into(),
        };
        fixture.refresh_from(&mock_engine(), b"nonempty").unwrap();
        let cmp = run_golden(&fixture, &mock_engine(), b"nonempty").unwrap();
        assert!(cmp.is_semantic(), "refresh must produce a self-consistent fixture");
    }

    #[test]
    fn json_roundtrips_a_fixture() {
        let fixture = GoldenFixture {
            name: "json_rt".into(),
            model_tri: "tg:model/mock/x@sha256:0".into(),
            prompt: "hello".into(),
            options: GenerationOptions {
                max_output_tokens: Some(4),
                temperature: Some(0.0),
                seed: Some(42),
                ..GenerationOptions::default()
            },
            expected_token_ids: vec![10, 20, 30],
            expected_text: "hi there".into(),
        };
        let s = fixture.to_json().unwrap();
        let back = GoldenFixture::from_json(&s).unwrap();
        assert_eq!(back.name, "json_rt");
        assert_eq!(back.options.max_output_tokens, Some(4));
        assert_eq!(back.expected_token_ids, vec![10, 20, 30]);
    }

    #[test]
    fn scope_matches_when_model_tri_equal_or_empty() {
        let f = GoldenFixture {
            name: "scoped".into(),
            model_tri: "tg:model/x/y@sha256:0".into(),
            prompt: "hi".into(),
            options: GenerationOptions::default(),
            expected_token_ids: Vec::new(),
            expected_text: String::new(),
        };
        assert!(f.scope("tg:model/x/y@sha256:0"));
        assert!(!f.scope("tg:model/other@sha256:0"));

        let unscoped = GoldenFixture {
            model_tri: String::new(),
            ..f
        };
        assert!(unscoped.scope("anything"));
    }
}

fn drain(mut gen: Box<dyn Generation>) -> Vec<GenerationEvent> {
    let mut out = Vec::new();
    while let Some(ev) = gen.next().expect("golden run: no mid-stream errors") {
        let stop = matches!(ev, GenerationEvent::Finish(_));
        out.push(ev);
        if stop {
            break;
        }
    }
    out
}

/// Silence unused-var warning when ModelRef is not consumed in
/// the harness path (kept because callers may want to
/// pre-check TRI alignment).
#[allow(dead_code)]
fn _model_ref_hint(_: ModelRef) {}
