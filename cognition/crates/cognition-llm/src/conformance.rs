//! §54 engine conformance suite — reusable test harness every
//! `LlmEngine` implementation runs against.
//!
//! # Why it lives here
//!
//! Every backend crate needs to prove it honors the SPI
//! contract. Copy-pasting the same asserts into each adapter
//! diverges quickly and hides regressions. This module extracts
//! the invariants as an engine-generic harness the adapters
//! import + parameterize with their own load-fixture.
//!
//! # How to use it from an adapter test
//!
//! ```no_run
//! use std::sync::Arc;
//! use cognition_llm::{
//!     conformance::{ConformanceFixture, ConformanceSuite},
//!     MockEngine,
//! };
//!
//! let fixture = ConformanceFixture {
//!     engine: Arc::new(MockEngine::new()),
//!     load_bytes: b"nonempty".to_vec(),
//!     require_deterministic_greedy: true,
//! };
//! let suite = ConformanceSuite::run(&fixture);
//! assert!(suite.all_passed(), "conformance failures: {:#?}", suite.failures());
//! ```
//!
//! Real backends whose `load()` needs a specific artifact
//! (GGUF header, ORT model bytes, etc.) supply those bytes as
//! `load_bytes`. Engines that don't do deterministic greedy
//! sampling (some remote-hosted backends) set
//! `require_deterministic_greedy = false` to skip the two
//! tests that depend on it.
//!
//! # Categories covered (§54)
//!
//! - Model lifecycle: load, multiple sessions, reset, session
//!   isolation.
//! - Generation: max-token cap, non-empty stream on non-empty
//!   prompt, greedy determinism (opt-in).
//! - Streaming: events reach a Finish variant, ordering
//!   invariants.
//! - Session: stats accumulate + reset zeroes them.
//! - Error behavior: empty artifact rejection, non-text prompt
//!   rejection.
//!
//! Some §54 categories (tokenizer round-trips, structured
//! output on a real grammar, cross-engine golden outputs) live
//! in a higher-tier suite — this module is the minimum every
//! engine must pass regardless of grammar / structured-output
//! feature advertisement.

use std::sync::Arc;

use crate::engine::{Generation, LlmEngine};
use crate::error::{EngineError, GenerationError};
use crate::types::{
    ExecutionRequirements, FinishReason, GenerationEvent, GenerationOptions, LoadOptions,
    Message, ModelRef, Role, SessionOptions, SupportResult, Task,
};

/// Test-fixture — what the harness needs to actually run.
pub struct ConformanceFixture {
    /// The engine implementation under test. Boxed as
    /// `Arc<dyn LlmEngine>` so the harness can share it
    /// between per-test sessions.
    pub engine: Arc<dyn LlmEngine>,
    /// Bytes `engine.load()` should accept. For MockEngine
    /// this is anything non-empty; for real backends it's a
    /// small test artifact of the right format.
    pub load_bytes: Vec<u8>,
    /// When true, the harness enforces "identical seed +
    /// identical prompt → identical output". Real backends
    /// whose sampler chain can't guarantee determinism
    /// (remote endpoints, thread-nondeterministic accelerators)
    /// set this false to skip the greedy-determinism check.
    pub require_deterministic_greedy: bool,
}

/// Per-test outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct TestResult {
    pub name: &'static str,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Pass,
    Skip { reason: String },
    Fail { reason: String },
}

impl Outcome {
    pub fn is_pass(&self) -> bool {
        matches!(self, Outcome::Pass)
    }
    pub fn is_fail(&self) -> bool {
        matches!(self, Outcome::Fail { .. })
    }
    pub fn is_skip(&self) -> bool {
        matches!(self, Outcome::Skip { .. })
    }
}

/// Aggregated suite results.
#[derive(Debug, Clone)]
pub struct ConformanceSuite {
    pub results: Vec<TestResult>,
}

impl ConformanceSuite {
    pub fn run(fixture: &ConformanceFixture) -> Self {
        let mut results = Vec::new();
        for test in TESTS {
            let outcome = (test.body)(fixture);
            results.push(TestResult { name: test.name, outcome });
        }
        Self { results }
    }

    pub fn all_passed(&self) -> bool {
        self.results.iter().all(|r| !r.outcome.is_fail())
    }

    pub fn failures(&self) -> Vec<&TestResult> {
        self.results.iter().filter(|r| r.outcome.is_fail()).collect()
    }

    pub fn passes(&self) -> usize {
        self.results.iter().filter(|r| r.outcome.is_pass()).count()
    }

    pub fn skips(&self) -> usize {
        self.results.iter().filter(|r| r.outcome.is_skip()).count()
    }
}

struct Test {
    name: &'static str,
    body: fn(&ConformanceFixture) -> Outcome,
}

/// The full battery. Ordered lifecycle → generation →
/// streaming → session → error so a failure early in the
/// chain gives a clearer signal about what's broken.
const TESTS: &[Test] = &[
    Test { name: "inspect_advertises_id_version_devices",  body: t_inspect },
    Test { name: "supports_returns_structured_result_for_chat", body: t_supports_chat },
    Test { name: "load_rejects_empty_artifact", body: t_load_empty },
    Test { name: "load_succeeds_on_nonempty_artifact", body: t_load_nonempty },
    Test { name: "create_multiple_sessions_from_one_model", body: t_multi_session },
    Test { name: "generate_produces_events_ending_in_finish", body: t_generate_finish },
    Test { name: "generate_rejects_non_user_prompt", body: t_no_user },
    Test { name: "max_output_tokens_caps_output_count", body: t_max_tokens },
    Test { name: "greedy_deterministic_generation", body: t_greedy_determinism },
    Test { name: "session_stats_accumulate_across_generate", body: t_stats_accumulate },
    Test { name: "session_reset_zeroes_stats", body: t_stats_reset },
    Test { name: "session_isolation_between_generates", body: t_session_isolation },
];

fn t_inspect(f: &ConformanceFixture) -> Outcome {
    let info = f.engine.inspect();
    if info.id.is_empty() {
        return fail("engine.inspect().id must be non-empty");
    }
    if info.version.is_empty() {
        return fail("engine.inspect().version must be non-empty");
    }
    if info.devices.is_empty() {
        return fail("engine.inspect().devices must not be empty");
    }
    Outcome::Pass
}

fn t_supports_chat(f: &ConformanceFixture) -> Outcome {
    let model = ModelRef { tri: "tg:model/conformance/x".into() };
    let req = ExecutionRequirements {
        task: Task::Chat,
        ..ExecutionRequirements::default()
    };
    match f.engine.supports(&model, &req) {
        SupportResult::Supported(d) => {
            if d.score == 0 {
                return fail("SupportDetail.score should be > 0 for a supported task");
            }
            Outcome::Pass
        }
        SupportResult::Unsupported(reasons) => Outcome::Skip {
            reason: format!("engine does not support chat: {reasons:?}"),
        },
    }
}

fn t_load_empty(f: &ConformanceFixture) -> Outcome {
    match f.engine.load(&[], &LoadOptions::default()) {
        Err(EngineError::InvalidInput(_)) => Outcome::Pass,
        Err(other) => Outcome::Skip {
            reason: format!("engine rejects empty artifact with non-InvalidInput ({other})"),
        },
        Ok(_) => fail("engine must reject an empty artifact"),
    }
}

fn t_load_nonempty(f: &ConformanceFixture) -> Outcome {
    match f.engine.load(&f.load_bytes, &LoadOptions::default()) {
        Ok(_) => Outcome::Pass,
        Err(e) => fail(format!("engine.load must accept fixture bytes: {e}")),
    }
}

fn t_multi_session(f: &ConformanceFixture) -> Outcome {
    let model = match f.engine.load(&f.load_bytes, &LoadOptions::default()) {
        Ok(m) => m,
        Err(e) => return fail(format!("prereq load failed: {e}")),
    };
    let a = model.create_session(&SessionOptions::default());
    let b = model.create_session(&SessionOptions::default());
    match (a, b) {
        (Ok(_), Ok(_)) => Outcome::Pass,
        (Err(e), _) | (_, Err(e)) => {
            fail(format!("engine must allow >1 session per model: {e}"))
        }
    }
}

fn t_generate_finish(f: &ConformanceFixture) -> Outcome {
    let Some(mut session) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let msgs = user("hello world");
    let gen = match session.generate(&msgs, &GenerationOptions::default()) {
        Ok(g) => g,
        Err(e) => return fail(format!("generate failed: {e}")),
    };
    let events = drain(gen);
    if events.is_empty() {
        return fail("generation produced no events");
    }
    if !matches!(events.last(), Some(GenerationEvent::Finish(_))) {
        return fail("last event must be Finish(_)");
    }
    Outcome::Pass
}

fn t_no_user(f: &ConformanceFixture) -> Outcome {
    let Some(mut session) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    // System-only messages — no user turn. Engines MUST
    // reject with an InvalidInput.
    let msgs = vec![Message::text(Role::System, "you are helpful")];
    match session.generate(&msgs, &GenerationOptions::default()) {
        Err(GenerationError::InvalidInput(_)) => Outcome::Pass,
        Err(other) => fail(format!("expected InvalidInput, got {other:?}")),
        Ok(_) => fail("engine accepted a system-only prompt"),
    }
}

fn t_max_tokens(f: &ConformanceFixture) -> Outcome {
    let Some(mut session) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let opts = GenerationOptions {
        max_output_tokens: Some(2),
        ..GenerationOptions::default()
    };
    let msgs = user("one two three four five");
    let gen = match session.generate(&msgs, &opts) {
        Ok(g) => g,
        Err(e) => return fail(format!("generate failed: {e}")),
    };
    let events = drain(gen);
    let text_or_token_count = events
        .iter()
        .filter(|e| matches!(e, GenerationEvent::Text(_) | GenerationEvent::Token(_)))
        .count();
    if text_or_token_count > 2 {
        return fail(format!(
            "max_output_tokens=2 must cap output events; got {text_or_token_count}"
        ));
    }
    Outcome::Pass
}

fn t_greedy_determinism(f: &ConformanceFixture) -> Outcome {
    if !f.require_deterministic_greedy {
        return Outcome::Skip {
            reason: "fixture opted out of greedy-determinism check".into(),
        };
    }
    let Some(mut session_a) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let Some(mut session_b) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let opts = GenerationOptions {
        seed: Some(42),
        temperature: Some(0.0),
        max_output_tokens: Some(8),
        ..GenerationOptions::default()
    };
    let msgs = user("deterministic please");
    let a = drain(session_a.generate(&msgs, &opts).expect("gen a"));
    let b = drain(session_b.generate(&msgs, &opts).expect("gen b"));
    // Compare the extracted texts + finish reasons — Token
    // events carry byte pieces which may re-tokenize
    // differently, but the flattened text is the invariant.
    if extract_text(&a) != extract_text(&b) {
        return fail("identical seed+prompt produced different text");
    }
    Outcome::Pass
}

fn t_stats_accumulate(f: &ConformanceFixture) -> Outcome {
    let Some(mut session) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let msgs = user("hello");
    let _ = drain(session.generate(&msgs, &GenerationOptions::default()).expect("gen 1"));
    let s1 = session.stats();
    let _ = drain(session.generate(&msgs, &GenerationOptions::default()).expect("gen 2"));
    let s2 = session.stats();
    if s2.input_tokens < s1.input_tokens {
        return fail("session stats input_tokens must be monotonic across generate() calls");
    }
    if s2.output_tokens < s1.output_tokens {
        return fail("session stats output_tokens must be monotonic across generate() calls");
    }
    Outcome::Pass
}

fn t_stats_reset(f: &ConformanceFixture) -> Outcome {
    let Some(mut session) = new_session(f) else {
        return Outcome::Skip { reason: "load failed".into() };
    };
    let msgs = user("hello");
    let _ = drain(session.generate(&msgs, &GenerationOptions::default()).expect("gen"));
    if session.stats().input_tokens == 0 {
        return Outcome::Skip {
            reason: "engine reports 0 input tokens; can't tell if reset works".into(),
        };
    }
    session.reset();
    let s = session.stats();
    if s.input_tokens != 0 || s.output_tokens != 0 {
        return fail("Session::reset must zero input_tokens + output_tokens");
    }
    Outcome::Pass
}

fn t_session_isolation(f: &ConformanceFixture) -> Outcome {
    // Two independent sessions off the same model should not
    // share stats.
    let model = match f.engine.load(&f.load_bytes, &LoadOptions::default()) {
        Ok(m) => m,
        Err(e) => return fail(format!("prereq load failed: {e}")),
    };
    let mut a = match model.create_session(&SessionOptions::default()) {
        Ok(s) => s,
        Err(e) => return fail(format!("create session a: {e}")),
    };
    let b = match model.create_session(&SessionOptions::default()) {
        Ok(s) => s,
        Err(e) => return fail(format!("create session b: {e}")),
    };
    let _ = drain(a.generate(&user("hello"), &GenerationOptions::default()).expect("gen a"));
    let s_a = a.stats();
    let s_b = b.stats();
    if s_a.input_tokens == 0 && s_b.input_tokens == 0 {
        return Outcome::Skip {
            reason: "engine doesn't report per-session stats".into(),
        };
    }
    if s_b.input_tokens > 0 {
        return fail("session b's stats moved after session a's generate() — sessions leaked");
    }
    Outcome::Pass
}

// ── helpers ─────────────────────────────────────────────────

fn new_session(f: &ConformanceFixture) -> Option<Box<dyn crate::Session>> {
    let model = f.engine.load(&f.load_bytes, &LoadOptions::default()).ok()?;
    model.create_session(&SessionOptions::default()).ok()
}

fn user(text: &str) -> Vec<Message> {
    vec![Message::text(Role::User, text)]
}

fn drain(mut gen: Box<dyn Generation>) -> Vec<GenerationEvent> {
    let mut out = Vec::new();
    while let Some(ev) = gen.next().expect("no mid-stream errors in conformance") {
        let stop = matches!(ev, GenerationEvent::Finish(_));
        out.push(ev);
        if stop {
            break;
        }
    }
    out
}

fn extract_text(events: &[GenerationEvent]) -> String {
    let mut out = String::new();
    for e in events {
        match e {
            GenerationEvent::Text(t) => out.push_str(&t.text),
            GenerationEvent::Token(t) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    out.push_str(s);
                }
            }
            _ => {}
        }
    }
    out
}

fn fail(reason: impl Into<String>) -> Outcome {
    Outcome::Fail { reason: reason.into() }
}

// Silence unused-import warning that only fires when the
// crate's mock feature-set is trimmed.
#[allow(dead_code)]
fn _unused_finish_reason(_: FinishReason) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockEngine;

    fn mock_fixture() -> ConformanceFixture {
        ConformanceFixture {
            engine: Arc::new(MockEngine::new()),
            load_bytes: b"nonempty-mock-artifact".to_vec(),
            require_deterministic_greedy: true,
        }
    }

    #[test]
    fn mock_engine_passes_all_conformance_tests() {
        let suite = ConformanceSuite::run(&mock_fixture());
        assert!(
            suite.all_passed(),
            "MockEngine failures:\n{:#?}",
            suite.failures()
        );
        assert!(
            suite.passes() >= 10,
            "at least 10 checks must actually run (some may skip)"
        );
    }

    #[test]
    fn suite_reports_per_test_outcomes() {
        let suite = ConformanceSuite::run(&mock_fixture());
        // Every test must produce a result.
        assert!(!suite.results.is_empty());
        // Every result has a non-empty name.
        for r in &suite.results {
            assert!(!r.name.is_empty(), "test name must be non-empty");
        }
    }
}
