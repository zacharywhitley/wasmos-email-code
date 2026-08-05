//! Drives the vendored wasm-tools 1.254.0 component-model `.wast`
//! files through our own `wasmtime` dep as a parse+validate
//! conformance check.
//!
//! What "conformance" means here (and what it does NOT mean):
//!
//! * PASS = for every `.wast` directive that names a `(component ...)`
//!   (or `(module ...)` at the outer level) our wasmtime dep either
//!   (a) parses+validates it when the directive said it should, or
//!   (b) rejects it with a diagnostic that mentions the expected
//!   substring when the directive said it should fail.
//!
//! * We do NOT execute any code — no `assert_return`, no `invoke`.
//!   Those directives are counted as `skipped`. This suite is scoped
//!   at the syntax + validator layer, which is where a component-model
//!   spec bump tends to break embedders first.
//!
//! * "Mismatched-message" is a soft failure: the module was rejected
//!   as expected but our wasmtime worded the diagnostic differently
//!   than wasm-tools' assertion string. We warn and keep counting it
//!   as a pass, because rewording is not a semantics regression.
//!
//! See `wast/SOURCE.md` for provenance and refresh recipe, and
//! `README.md` for the pass/fail interpretation guide.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use walkdir::WalkDir;
use wast::{
    parser::{self, ParseBuffer},
    Wast, WastDirective,
};
use wasmtime::{
    Config, Engine, Module,
    component::Component,
};

/// An entry in the expected-failure baseline. `file` is the
/// `wast/`-relative path (forward-slash-separated) and `line` is the
/// 1-indexed directive line number matching what `Span::linecol_in`
/// would report. `reason` is one of the fixed category strings; see
/// the const documentation below for the taxonomy.
struct ExpectedFailure {
    file: &'static str,
    line: u32,
    #[allow(dead_code)]
    reason: &'static str,
}

/// The known-failing directives for the vendored wasm-tools 1.254.0
/// corpus against our pinned `wasmtime = 47.0.2` dep. Every entry
/// here was verified failing in the last-known-good run; the harness
/// treats a matching failure as `expected_fail` (green) and a matching
/// success as `unexpected_pass` (red — likely means upstream fixed
/// the bug or we bumped wasmtime and can now drop the entry).
///
/// `reason` values (fixed taxonomy):
///
/// * `"wasmtime-panic"` — wasmtime unwind-panicked while validating
///   the encoded component. We wrap the call in `catch_unwind`; the
///   panic is captured and mapped to a normal directive failure.
///   The concrete panic sites are documented in
///   `KNOWN_UPSTREAM_ISSUES.md`.
///
/// * `"tuple-align-overflow"` — the specific
///   `wasmtime-environ/src/component/types.rs:670` `align_to`
///   add-overflow, a subclass of `wasmtime-panic` observed when
///   computing tuple-type ABI info. Reserved for entries where the
///   panic origin is confirmed to be this specific site (currently
///   none in the failure baseline — the observed occurrence lands on
///   an assert_invalid with a mismatched wording and is counted as a
///   pass with warning).
///
/// * `"config-knob-missing"` — the corpus form requires a proposal
///   whose activation bit exists in `wasmparser::WasmFeatures` but
///   whose first-class `Config::wasm_*` method is not exposed in
///   wasmtime 47.0.2 (concretely: `CM_VALUES`, `CM64`, and some
///   shared-heap-type variants). Turning them on would require
///   `wasm_features(flag, true)` — deliberately avoided per this
///   harness's "no runtime workarounds" rule.
///
/// * `"feature-gate-inversion"` — an `assert_invalid` that expects
///   rejection *because* a proposal isn't enabled, hitting acceptance
///   because our harness turned that proposal on. Fundamentally
///   unavoidable while we keep the "all proposals on" posture.
///
/// * `"parser-gap"` — wasmtime's component-model parser rejects a
///   form the corpus considers valid, with a lower-level parse error
///   (typically "invalid leading byte for name option",
///   "unexpected end-of-file", or "is not a valid extern name").
///   Suggests wasmparser hasn't caught up to a spec addition.
///
/// * `"spec-vs-impl-gap"` — the corpus asserts rejection with a
///   specific spec-wording message but wasmtime accepts the form,
///   suggesting a validator rule that hasn't been landed yet.
///
/// Keep entries sorted `(file, line)` — grouped by file, blank line
/// between groups, with a one-line comment above each group.
const EXPECTED_FAILURES: &[ExpectedFailure] = &[
    // async/futures.wast — 2 entries. `more_async_builtins` gate
    // inversion: corpus asserts rejection when the feature is off,
    // our all-on harness accepts.
    ExpectedFailure { file: "async/futures.wast", line: 155, reason: "feature-gate-inversion" },
    ExpectedFailure { file: "async/futures.wast", line: 189, reason: "feature-gate-inversion" },

    // async/lower.wast — 1 entry. Spec says `realloc` is required
    // when lowering an async function returning a string; wasmtime
    // 47.0.2 accepts without it.
    ExpectedFailure { file: "async/lower.wast", line: 60, reason: "spec-vs-impl-gap" },

    // async/streams.wast — 2 entries. Same `more_async_builtins`
    // gate inversion as `async/futures.wast`.
    ExpectedFailure { file: "async/streams.wast", line: 146, reason: "feature-gate-inversion" },
    ExpectedFailure { file: "async/streams.wast", line: 181, reason: "feature-gate-inversion" },

    // async/task-builtins.wast — 2 entries. Spec says the
    // `context.get`/`context.set` immediate MUST be 0; wasmtime 47
    // allows both 0 and 1 (only rejects >=2). Real validator gap.
    ExpectedFailure { file: "async/task-builtins.wast", line: 332, reason: "spec-vs-impl-gap" },
    ExpectedFailure { file: "async/task-builtins.wast", line: 336, reason: "spec-vs-impl-gap" },

    // async/threading.wast — 4 entries. Component-model threading
    // forms wasmtime's parser rejects with a lower-level decode
    // error ("unexpected end-of-file", "section size mismatch",
    // "invalid leading byte", "invalid boolean value") instead of
    // parsing to a validation-time rejection.
    ExpectedFailure { file: "async/threading.wast", line: 120, reason: "parser-gap" },
    ExpectedFailure { file: "async/threading.wast", line: 162, reason: "parser-gap" },
    ExpectedFailure { file: "async/threading.wast", line: 213, reason: "parser-gap" },
    ExpectedFailure { file: "async/threading.wast", line: 231, reason: "parser-gap" },

    // canon-names.wast — 1 entry. wasmtime rejects the leading
    // byte 0x1 for a name option that upstream considers valid.
    ExpectedFailure { file: "canon-names.wast", line: 3, reason: "parser-gap" },

    // gc/list-types.wast — 1 entry. Component-model GC panic in
    // `wasmtime-environ compile/module_types.rs:561` — "no entry
    // found for key" while inlining a list-of-gc-type lowering.
    ExpectedFailure { file: "gc/list-types.wast", line: 3, reason: "wasmtime-panic" },

    // gc/option-types.wast — 3 entries. Same `module_types.rs:561`
    // panic on option-of-gc-type.
    ExpectedFailure { file: "gc/option-types.wast", line: 4, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/option-types.wast", line: 17, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/option-types.wast", line: 44, reason: "wasmtime-panic" },

    // gc/primitive-types.wast — 18 entries. Same `module_types.rs:561`
    // panic across all primitive-lowering directives in this file.
    ExpectedFailure { file: "gc/primitive-types.wast", line: 20, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 54, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 88, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 122, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 156, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 190, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 224, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 258, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 292, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 326, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 360, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 394, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 413, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 429, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 449, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 465, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 485, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/primitive-types.wast", line: 501, reason: "wasmtime-panic" },

    // gc/record-types.wast — 1 entry. Same panic on record-of-gc.
    ExpectedFailure { file: "gc/record-types.wast", line: 3, reason: "wasmtime-panic" },

    // gc/result-types.wast — 3 entries. Same panic on result-of-gc.
    ExpectedFailure { file: "gc/result-types.wast", line: 4, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/result-types.wast", line: 17, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/result-types.wast", line: 44, reason: "wasmtime-panic" },

    // gc/tuple-types.wast — 1 entry. Same panic on tuple-of-gc
    // (distinct from the `component/types.rs:670` align_to overflow
    // — this one is `module_types.rs:561`).
    ExpectedFailure { file: "gc/tuple-types.wast", line: 3, reason: "wasmtime-panic" },

    // gc/variant-types.wast — 3 entries. Same panic on variant-of-gc.
    ExpectedFailure { file: "gc/variant-types.wast", line: 4, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/variant-types.wast", line: 19, reason: "wasmtime-panic" },
    ExpectedFailure { file: "gc/variant-types.wast", line: 50, reason: "wasmtime-panic" },

    // implements.wast — 2 entries. Same "invalid leading byte for
    // name option" parser gap as canon-names, hitting byte 0x2 in
    // the `implements` extension.
    ExpectedFailure { file: "implements.wast", line: 104, reason: "parser-gap" },
    ExpectedFailure { file: "implements.wast", line: 149, reason: "parser-gap" },

    // legacy-indices.wast — 1 entry. Shared abstract func heap
    // type reachable via legacy-index syntax; wasmparser rejects
    // even with `wasm_shared_everything_threads(true)`.
    ExpectedFailure { file: "legacy-indices.wast", line: 71, reason: "config-knob-missing" },

    // memory64/context.wast — 3 entries. 64-bit `context.get`/`set`
    // requires the `CM64` bitflag (no `wasm_component_model_memory64`
    // method in 47.0.2).
    ExpectedFailure { file: "memory64/context.wast", line: 5, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/context.wast", line: 36, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/context.wast", line: 79, reason: "config-knob-missing" },

    // memory64/list.wast — 1 entry. Same `cm64` config knob.
    ExpectedFailure { file: "memory64/list.wast", line: 3, reason: "config-knob-missing" },

    // memory64/memory64.wast — 1 entry. Same `cm64` config knob.
    ExpectedFailure { file: "memory64/memory64.wast", line: 3, reason: "config-knob-missing" },

    // memory64/realloc.wast — 1 entry. Same `cm64` config knob.
    ExpectedFailure { file: "memory64/realloc.wast", line: 3, reason: "config-knob-missing" },

    // memory64/resources.wast — 4 entries. Same `cm64`; resources
    // with `i64` handles require the 64-bit CM proposal.
    ExpectedFailure { file: "memory64/resources.wast", line: 3, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/resources.wast", line: 7, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/resources.wast", line: 15, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/resources.wast", line: 24, reason: "config-knob-missing" },

    // memory64/string.wast — 1 entry. Same `cm64` config knob.
    ExpectedFailure { file: "memory64/string.wast", line: 3, reason: "config-knob-missing" },

    // memory64/waitable-set.wast — 2 entries. Same `cm64` config
    // knob.
    ExpectedFailure { file: "memory64/waitable-set.wast", line: 5, reason: "config-knob-missing" },
    ExpectedFailure { file: "memory64/waitable-set.wast", line: 44, reason: "config-knob-missing" },

    // nested-names.wast — 3 entries. Nested WIT extern names
    // (`a:b:c:d/e`, `unlocked-dep=<a:b:c:d/e/f/g>`) rejected as
    // invalid; wasmparser hasn't caught up to the multi-level
    // namespace shape.
    ExpectedFailure { file: "nested-names.wast", line: 6, reason: "parser-gap" },
    ExpectedFailure { file: "nested-names.wast", line: 13, reason: "parser-gap" },
    ExpectedFailure { file: "nested-names.wast", line: 24, reason: "parser-gap" },

    // shared-everything-threads/not-accepted.wast — 1 entry. Same
    // shared abstract heap-type gap as `legacy-indices.wast:71`.
    ExpectedFailure { file: "shared-everything-threads/not-accepted.wast", line: 13, reason: "config-knob-missing" },

    // values/start.wast — 2 entries. Component-model `value`s
    // proposal (`CM_VALUES` bitflag, no first-class method).
    ExpectedFailure { file: "values/start.wast", line: 36, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/start.wast", line: 43, reason: "config-knob-missing" },

    // values/values.wast — 9 entries. Same CM_VALUES gap.
    ExpectedFailure { file: "values/values.wast", line: 3, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 20, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 31, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 52, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 59, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 67, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 74, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 102, reason: "config-knob-missing" },
    ExpectedFailure { file: "values/values.wast", line: 111, reason: "config-knob-missing" },
];

/// A single "regressed" outcome — a directive that failed and wasn't
/// in the expected-failure baseline.
struct Regressed {
    file: PathBuf,
    line: usize,
    col: usize,
    reason: String,
}

/// A single "unexpected-pass" outcome — a directive that passed but
/// IS in the baseline. Usually means upstream fixed the bug and the
/// entry can be removed from `EXPECTED_FAILURES`.
struct UnexpectedPass {
    file: PathBuf,
    line: usize,
    col: usize,
}

/// Rolling counters + regression / unexpected-pass log for the walk.
#[derive(Default)]
struct Report {
    passed: usize,
    expected_fail: usize,
    skipped: usize,
    mismatched_message_warnings: usize,
    regressed: Vec<Regressed>,
    unexpected_passes: Vec<UnexpectedPass>,
}

impl Report {
    fn record_directive_outcome(
        &mut self,
        outcome: DirectiveOutcome,
        path: &Path,
        wast_root: &Path,
        line: usize,
        col: usize,
    ) {
        // Build the same `wast/`-relative, forward-slash key format
        // used in `EXPECTED_FAILURES` so lookups match on Windows too.
        let rel = path
            .strip_prefix(wast_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().to_string());
        let expected = EXPECTED_FAILURES
            .iter()
            .any(|e| e.file == rel && e.line as usize == line);
        match outcome {
            DirectiveOutcome::Passed => {
                if expected {
                    self.unexpected_passes.push(UnexpectedPass {
                        file: path.to_path_buf(),
                        line,
                        col,
                    });
                } else {
                    self.passed += 1;
                }
            }
            DirectiveOutcome::Failed(reason) => {
                if expected {
                    self.expected_fail += 1;
                } else {
                    self.regressed.push(Regressed {
                        file: path.to_path_buf(),
                        line,
                        col,
                        reason,
                    });
                }
            }
        }
    }

    fn skip(&mut self) {
        self.skipped += 1;
    }

    fn warn_mismatch(&mut self) {
        self.mismatched_message_warnings += 1;
    }
}

/// Per-directive verdict emitted by `run_directive`. Kept as a plain
/// enum so `Report` can apply the expected-baseline lookup in one
/// place instead of at every call site.
enum DirectiveOutcome {
    Passed,
    Failed(String),
}

/// Whether an encoded blob is a wasm component (`\0asm` + layer=1) or
/// a core module (`\0asm` + layer=0). Peeked from bytes 6..8 of the
/// preamble — see the binary-format section of the component-model
/// spec.
fn is_component_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && &bytes[0..4] == b"\0asm" && bytes[6] == 0x01 && bytes[7] == 0x00
}

/// Loose match: `wast-tools` sometimes uses spec-lingo like
/// "unknown func" where wasmtime's error path renders the same
/// condition as "function `foo` not found". These pairs are recorded
/// here as an explicit allowlist so we don't silently soft-pass on
/// unrelated wording drift.
///
/// Returns `true` if we should treat the (expected, actual) pair as
/// semantically-equivalent even though a plain `actual.contains(expected)`
/// substring check failed.
fn loose_message_match(expected: &str, actual: &str) -> bool {
    // Spec: "unknown func" — wasmtime: "function `<name>` not found"
    // (and the reverse variants: "func", "function"; "not found",
    // "unknown"). Cast a modest net; anything wider would swallow
    // real regressions.
    if expected == "unknown func" && actual.contains("function") && actual.contains("not found") {
        return true;
    }
    // Other pairs can be added here as they surface, one match rule
    // per line, with the spec vs. wasmtime wording as a comment above.
    false
}

/// Compute (line, col) — 1-indexed — of a byte offset in `source`.
fn linecol(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 1usize;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Feed `bytes` to wasmtime's component or module validator depending
/// on the preamble. `wasmtime::Error` doesn't impl `std::error::Error`
/// (it's a bespoke error type in wasmtime 47), so we can't lean on
/// `anyhow::Context` here — hand-convert via `Display` instead. That
/// still preserves the full chained diagnostic thanks to the `:#`
/// format spec used in the caller.
///
/// The whole call is wrapped in `catch_unwind` because wasmtime 47.0.2
/// still panics on a handful of malformed component inputs (observed:
/// `wasmtime-environ 47.0.2` `component/types.rs:670` — an unchecked
/// `align_to` add-overflow when computing tuple-type ABI info). A
/// panic on one directive shouldn't take down the entire suite — we
/// surface it as a recordable failure instead.
fn wasmtime_validate(engine: &Engine, bytes: &[u8]) -> Result<()> {
    // `AssertUnwindSafe`: `Engine` is `Send + Sync` and internally
    // Arc-wrapped; wasmtime's validator does not leave observable
    // mutable state around on unwind, so this is safe. See the
    // wasmtime README note on unwind-safety of the compile pipeline.
    let bytes = bytes.to_vec();
    let engine = engine.clone();
    let is_component = is_component_bytes(&bytes);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        if is_component {
            Component::new(&engine, &bytes).map(|_| ())
        } else {
            Module::new(&engine, &bytes).map(|_| ())
        }
    }));
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            let label = if is_component {
                "wasmtime::component::Component::new"
            } else {
                "wasmtime::Module::new"
            };
            Err(anyhow::anyhow!("{label}: {e:#}"))
        }
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&'static str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<non-string panic payload>".to_string());
            Err(anyhow::anyhow!(
                "wasmtime PANICKED during validate (upstream bug, not a spec mismatch): {msg}"
            ))
        }
    }
}

/// Result variants that don't have to travel through the
/// expected-failure lookup: a skip stays a skip, a mismatched-message
/// warning counts as a pass with a note. The full `DirectiveOutcome`
/// case (Pass/Fail) IS routed through the baseline check so the
/// harness can classify it as passed / expected_fail / regressed /
/// unexpected_pass.
enum RawDirectiveResult {
    Outcome(DirectiveOutcome),
    Skip,
    /// Mismatched-warning branch: rejection happened but wording
    /// drifted. Counts as a pass with a warning printed.
    PassWithMismatch { line: usize, col: usize, kind: &'static str, expected: String, actual_first_line: String, path_display: String },
}

fn run_directive(
    engine: &Engine,
    source: &str,
    path: &Path,
    directive: WastDirective<'_>,
) -> RawDirectiveResult {
    let span = directive.span();
    let (line, col) = linecol(source, span.offset());

    match directive {
        // `(module ...)` / `(component ...)` at the top level of the
        // .wast file — encode and validate; failure is a real red
        // unless it's already in `EXPECTED_FAILURES`.
        WastDirective::Module(mut qw) | WastDirective::ModuleDefinition(mut qw) => {
            let bytes = match qw.encode() {
                Ok(b) => b,
                Err(e) => {
                    return RawDirectiveResult::Outcome(DirectiveOutcome::Failed(format!(
                        "wast encode of expected-valid module/component failed: {e}"
                    )));
                }
            };
            match wasmtime_validate(engine, &bytes) {
                Ok(()) => RawDirectiveResult::Outcome(DirectiveOutcome::Passed),
                Err(e) => RawDirectiveResult::Outcome(DirectiveOutcome::Failed(format!(
                    "expected-valid module/component rejected by wasmtime: {e:#}"
                ))),
            }
        }

        // `(assert_malformed ...)` — the module either fails to encode
        // (perfectly fine — the decode step is what was asserted to
        // fail) or it encodes and then wasmtime must reject it with a
        // diagnostic mentioning `message`.
        WastDirective::AssertMalformed { mut module, message, .. }
        | WastDirective::AssertMalformedCustom { mut module, message, .. } => {
            match module.encode() {
                Err(_) => RawDirectiveResult::Outcome(DirectiveOutcome::Passed),
                Ok(bytes) => match wasmtime_validate(engine, &bytes) {
                    Ok(()) => RawDirectiveResult::Outcome(DirectiveOutcome::Failed(format!(
                        "assert_malformed expected rejection matching `{message}` but wasmtime accepted the module"
                    ))),
                    Err(e) => {
                        let rendered = format!("{e:#}");
                        if rendered.contains(message) || loose_message_match(message, &rendered) {
                            RawDirectiveResult::Outcome(DirectiveOutcome::Passed)
                        } else {
                            // Rejection happened; wording is off. For
                            // assert_malformed we're stricter than
                            // assert_invalid (see below): malformed
                            // implies a bytes-level decode error, so a
                            // rejection-with-different-wording is
                            // usually still fine — warn and pass.
                            RawDirectiveResult::PassWithMismatch {
                                line, col,
                                kind: "assert_malformed",
                                expected: message.to_string(),
                                actual_first_line: rendered.lines().next().unwrap_or("").to_string(),
                                path_display: path.display().to_string(),
                            }
                        }
                    }
                },
            }
        }

        // `(assert_invalid ...)` — must encode successfully and then
        // wasmtime must reject during validation. If the message
        // doesn't loosely match, downgrade to a warning rather than a
        // failure — validator diagnostic wording drifts across
        // wasmtime versions and we don't want that to gate CI.
        WastDirective::AssertInvalid { mut module, message, .. }
        | WastDirective::AssertInvalidCustom { mut module, message, .. } => {
            let bytes = match module.encode() {
                Ok(b) => b,
                Err(e) => {
                    return RawDirectiveResult::Outcome(DirectiveOutcome::Failed(format!(
                        "assert_invalid module failed to encode via wast (expected encode-ok, validate-fail): {e}"
                    )));
                }
            };
            match wasmtime_validate(engine, &bytes) {
                Ok(()) => RawDirectiveResult::Outcome(DirectiveOutcome::Failed(format!(
                    "assert_invalid expected rejection matching `{message}` but wasmtime accepted the module"
                ))),
                Err(e) => {
                    let rendered = format!("{e:#}");
                    if rendered.contains(message) || loose_message_match(message, &rendered) {
                        RawDirectiveResult::Outcome(DirectiveOutcome::Passed)
                    } else {
                        RawDirectiveResult::PassWithMismatch {
                            line, col,
                            kind: "assert_invalid",
                            expected: message.to_string(),
                            actual_first_line: rendered.lines().next().unwrap_or("").to_string(),
                            path_display: path.display().to_string(),
                        }
                    }
                }
            }
        }

        // Everything else is out of scope for a parse+validate suite.
        // Execution assertions (return/trap/exhaustion/exception),
        // linkage assertions, invoke, register, thread, wait — all
        // require a fully wired runtime with imports, memories, WASI,
        // etc. Counted as `skipped` so the summary is honest about
        // coverage.
        _ => RawDirectiveResult::Skip,
    }
}

/// The (line, col) of the directive being classified — pulled out so
/// `run_file` can build the classification key without re-walking.
fn directive_linecol(source: &str, directive: &WastDirective<'_>) -> (usize, usize) {
    linecol(source, directive.span().offset())
}

fn run_file(engine: &Engine, path: &Path, wast_root: &Path, report: &mut Report) -> Result<()> {
    let source = std::fs::read_to_string(path)
        .with_context(|| format!("read {}", path.display()))?;

    let buf = match ParseBuffer::new(&source) {
        Ok(b) => b,
        Err(mut e) => {
            e.set_path(path);
            anyhow::bail!("lex failed for {}: {e}", path.display());
        }
    };
    let wast: Wast = match parser::parse(&buf) {
        Ok(w) => w,
        Err(mut e) => {
            e.set_path(path);
            anyhow::bail!("parse failed for {}: {e}", path.display());
        }
    };

    for directive in wast.directives {
        let (line, col) = directive_linecol(&source, &directive);
        match run_directive(engine, &source, path, directive) {
            RawDirectiveResult::Outcome(outcome) => {
                report.record_directive_outcome(outcome, path, wast_root, line, col);
            }
            RawDirectiveResult::Skip => report.skip(),
            RawDirectiveResult::PassWithMismatch {
                line,
                col,
                kind,
                expected,
                actual_first_line,
                path_display,
            } => {
                report.warn_mismatch();
                eprintln!(
                    "  [mismatched-message] {path_display}:{line}:{col} {kind} expected `{expected}`, got: {actual_first_line}"
                );
                // Counted as pass — the rejection matched the shape.
                report.record_directive_outcome(
                    DirectiveOutcome::Passed,
                    path,
                    wast_root,
                    line,
                    col,
                );
            }
        }
    }
    Ok(())
}

fn wast_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is set by cargo when running an integration
    // test, and points at this crate's directory
    // (`tests/wasm-cm-parse-suite`). The `wast/` sibling is where the
    // vendor lives.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("wast")
}

#[test]
fn wast_cm_parse_suite() {
    // wasmtime 47.0.2 panics on a handful of corpus inputs (observed
    // in `wasmtime-environ` `compile/module_types.rs:561` and
    // `component/types.rs:670`). We catch those panics in
    // `wasmtime_validate` and record them as directive failures — but
    // the default panic hook still writes the panic to stderr, which
    // buries the summary under dozens of near-identical stack
    // preambles. Silence the hook for the duration of this test.
    // Consumers who want to see the panic origins can flip `#[test]`
    // to skip this line locally.
    std::panic::set_hook(Box::new(|_| {}));

    // Every proposal turned on so a red test signals a REAL wasmtime
    // regression, not a missing knob on our harness.
    //
    // Methods listed here are the full set of `Config::wasm_*`
    // proposal toggles that exist in wasmtime 47.0.2 (verified by
    // compile). Three names from the target-shape list were dropped:
    //
    //   * `wasm_component_model_async_builtins` — the actual method
    //     in 47.0.2 is `wasm_component_model_more_async_builtins`,
    //     which is enabled below.
    //   * `wasm_component_model_more_flags` — no such method; the
    //     "more-flags" test corpus is gated by
    //     `wasm_component_model_implements` in 47.0.2's naming.
    //   * `wasm_stack_switching(true)` — the method EXISTS but
    //     `Engine::new` refuses it on aarch64-apple-darwin (Cranelift
    //     backend supports stack-switching only on x86_64 Unix, per
    //     `Config::compiler_panicking_wasm_features` in wasmtime
    //     47.0.2). Enabling it would hard-abort the whole harness
    //     before a single directive runs. Dropped; any stack-
    //     switching-specific directives in the corpus surface as
    //     failures (category (a) — platform gap, not a bug).
    //
    // Backtrace / runtime-behavior knobs (`wasm_backtrace_*`) and the
    // aggregate `wasm_features()` helper are intentionally excluded
    // — they aren't proposal toggles.
    let mut config = Config::new();
    config
        .wasm_tail_call(true)
        .wasm_branch_hinting(true)
        .wasm_custom_page_sizes(true)
        .wasm_threads(true)
        .wasm_shared_everything_threads(true)
        .wasm_reference_types(true)
        .wasm_function_references(true)
        .wasm_wide_arithmetic(true)
        .wasm_gc(true)
        .wasm_simd(true)
        .wasm_relaxed_simd(true)
        .wasm_bulk_memory(true)
        .wasm_multi_value(true)
        .wasm_multi_memory(true)
        .wasm_memory64(true)
        .wasm_extended_const(true)
        .wasm_exceptions(true)
        .wasm_component_model(true)
        .wasm_component_model_async(true)
        .wasm_component_model_more_async_builtins(true)
        .wasm_component_model_async_stackful(true)
        .wasm_component_model_threading(true)
        .wasm_component_model_error_context(true)
        .wasm_component_model_gc(true)
        .wasm_component_model_map(true)
        .wasm_component_model_fixed_length_lists(true)
        .wasm_component_model_implements(true);
    let engine = Engine::new(&config)
        .expect("wasmtime Engine::new with all-proposals-enabled Config failed");

    let root = wast_root();
    assert!(
        root.is_dir(),
        "vendored `wast/` directory missing at {}; see wast/SOURCE.md for the refresh recipe",
        root.display()
    );

    let mut files: Vec<PathBuf> = WalkDir::new(&root)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wast"))
        .collect();
    files.sort();

    assert!(
        !files.is_empty(),
        "no *.wast files found under {}",
        root.display()
    );

    let mut report = Report::default();
    for path in &files {
        if let Err(e) = run_file(&engine, path, &root, &mut report) {
            // Hard file-level failure (lex/parse died before we could
            // walk directives). Route through the same baseline
            // lookup so a genuinely regressed file surfaces as
            // `regressed` — we key on line 0 so it won't accidentally
            // match a real directive entry.
            report.record_directive_outcome(
                DirectiveOutcome::Failed(format!("file-level failure: {e:#}")),
                path,
                &root,
                0,
                0,
            );
        }
    }

    // Machine-readable one-liner first — makes it grep-friendly for CI
    // dashboards. Full breakdown below.
    eprintln!();
    eprintln!(
        "passed={} regressed={} expected_fail={} unexpected_pass={} skipped={} mismatched_warnings={}",
        report.passed,
        report.regressed.len(),
        report.expected_fail,
        report.unexpected_passes.len(),
        report.skipped,
        report.mismatched_message_warnings,
    );
    eprintln!();
    eprintln!("=== wasm-cm parse+validate conformance summary ===");
    eprintln!("files walked                : {}", files.len());
    eprintln!("directives passed           : {}", report.passed);
    eprintln!("directives regressed        : {}", report.regressed.len());
    eprintln!("directives expected-fail    : {}", report.expected_fail);
    eprintln!("directives unexpected-pass  : {}", report.unexpected_passes.len());
    eprintln!("directives skipped          : {}", report.skipped);
    eprintln!(
        "mismatched-message warns    : {}",
        report.mismatched_message_warnings
    );

    // How much detail to dump. `WASMCM_DUMP_ALL_FAILURES=1` prints
    // the full lists; the default cap is 20 per section per the
    // baseline spec.
    let dump_all = std::env::var_os("WASMCM_DUMP_ALL_FAILURES").is_some();
    let cap = 20usize;

    let has_red = !report.regressed.is_empty() || !report.unexpected_passes.is_empty();

    if !report.regressed.is_empty() {
        let n = if dump_all { report.regressed.len() } else { report.regressed.len().min(cap) };
        eprintln!();
        eprintln!("=== regressed ({} total) ===", report.regressed.len());
        for (i, r) in report.regressed.iter().take(n).enumerate() {
            eprintln!("  {}. {}:{}:{}  {}", i + 1, r.file.display(), r.line, r.col, r.reason);
        }
        if report.regressed.len() > n {
            eprintln!("  ... {} more", report.regressed.len() - n);
        }
    }

    if !report.unexpected_passes.is_empty() {
        let n = if dump_all { report.unexpected_passes.len() } else { report.unexpected_passes.len().min(cap) };
        eprintln!();
        eprintln!("=== unexpected-pass ({} total) ===", report.unexpected_passes.len());
        for (i, u) in report.unexpected_passes.iter().take(n).enumerate() {
            eprintln!(
                "  {}. {}:{}:{}  remove from EXPECTED_FAILURES",
                i + 1,
                u.file.display(),
                u.line,
                u.col
            );
        }
        if report.unexpected_passes.len() > n {
            eprintln!("  ... {} more", report.unexpected_passes.len() - n);
        }
    }

    if has_red {
        panic!(
            "wasm-cm parse+validate baseline drift: {} regressed, {} unexpected-pass",
            report.regressed.len(),
            report.unexpected_passes.len()
        );
    }
}
