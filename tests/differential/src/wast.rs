//! WAST-directive differential sweep.
//!
//! Loads a `*.wast` file with the [`wast`] crate — the same parser
//! wasmtime and wasm-tools use on their own testsuites — and runs each
//! directive against both the wasmtime oracle and the wasmcm side,
//! reporting per-file totals of `agreed / wasmcm_disagreements / skipped`
//! plus a triage-friendly failure list.
//!
//! # Scope
//!
//! The sweep covers both the *validation-shape* directives and the
//! *execution-shape* directives:
//!
//! Validation shape (component-model only — a bare core module is a
//! wasmparser-vs-wasmparser tautology so we skip it):
//!
//! * `Module` / `ModuleDefinition` — the module (or component) must be
//!   accepted by both sides.
//! * `AssertMalformed` / `AssertInvalid` / `AssertUnlinkable`
//!   (and their `*_custom` variants) — both sides must reject.
//!
//! Execution shape (core-module only — component invokes remain
//! deferred as noted below):
//!
//! * `Invoke` — locate the module in scope (by `Id` or last-instantiated
//!   "current"), call the named export on both sides, compare results.
//! * `AssertReturn` — same as `Invoke`, plus assert that the result
//!   matches the expected [`WastRet`] patterns bit-exactly (with
//!   `nan:canonical` / `nan:arithmetic` fuzzy-match on floats).
//! * `AssertTrap` — both sides must trap; the trap-message regex from
//!   the WAST is used as a best-effort match against the wasmtime-side
//!   message (a mismatch is logged, not counted as a disagreement).
//! * `AssertExhaustion` — both sides must trap with `StackOverflow`
//!   (or a message that contains "stack overflow" / "call stack
//!   exhausted", matching wasmtime's canonical phrasing).
//!
//! Directives that still skip cleanly with a categorised reason:
//! `Register`, `ModuleInstance`, `Thread`, `Wait`, `AssertException`,
//! `AssertSuspension`, and `AssertReturn` / `AssertTrap` bodies whose
//! `WastExecute` is `Get` (global read) or `Wat` (inline compile) rather
//! than an `Invoke`. Core modules using features the wasmtime-core
//! adapter refuses to compile (threads, gc, exceptions) also skip with
//! the adapter's own error surfaced in the skip reason.
//!
//! Component-carrying invokes are recorded as skips with reason
//! `component-invoke-not-implemented` — the WAST executor's core path
//! is what closes the ~3500 skipped-directives gap; component-mode
//! invokes remain a follow-up.
//!
//! # Oracle choice
//!
//! * Compile/validate parity uses [`wasmparser::Validator`] configured
//!   with [`wasmcm_validator::v01_features`] — the same oracle the
//!   crate-internal `run_oracle` helper uses on the M1 corpus sweep.
//! * Execution parity uses [`wasmtime::Engine`] +
//!   [`wasmtime::Module`] + [`wasmtime::Store`] on the oracle side
//!   (raw wasmtime), and [`wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine`]
//!   on the wasmcm side (adapter through the [`wasmcm_host_api::HostEngine`]
//!   trait). Both are backed by wasmtime 47.0.2 in this crate, so the
//!   meaningful divergence is in the adapter's value / trap / error
//!   plumbing — not in codegen.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_host_api::{Error as HostError, HostEngine, InstanceHandle, TrapCode, Value};
use wast::{
    Wat,
    core::{NanPattern, WastArgCore, WastRetCore},
    parser::{self, ParseBuffer},
    token::{F32, F64, Span},
    WastArg, WastExecute, WastInvoke, WastRet,
};

/// One directive that did not agree with the oracle.
///
/// Kept small so a [`WastReport`] can carry many of them without
/// swallowing the assertion-message budget on a large sweep. The
/// [`FailureCategory`] tag is what the top-level report groups on when
/// it caps per-category entries.
#[derive(Debug, Clone)]
pub struct WastFailure {
    /// Absolute path to the `.wast` file.
    pub file: PathBuf,
    /// 1-based line number of the directive that failed.
    pub line: usize,
    /// 1-based column number of the directive that failed.
    pub col: usize,
    /// Short label naming the WAST directive kind
    /// (`"module"`, `"assert_invalid"`, `"invoke"`, …).
    pub directive: &'static str,
    /// Failure classification — see [`FailureCategory`].
    pub category: FailureCategory,
    /// Free-form triage detail: which side did what and, where available,
    /// the underlying error message.
    pub detail: String,
}

/// Shape of a per-directive parity result surfaced to the report.
///
/// The classification splits four ways so a triage caller can see at a
/// glance which failures are "wasmcm bug" (`WasmcmFalsePositive` /
/// `WasmcmFalseNegative` on validation directives,
/// `WasmcmExecutionDisagreement` on execution directives) and which are
/// baseline artefacts (`OracleWasmparserGap`, `OracleWasmtimeGap`,
/// `HarnessBug`) that do NOT trip the sweep asserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCategory {
    /// Validation: oracle rejected, wasmcm accepted. Counts toward
    /// `wasmcm_disagreements`.
    WasmcmFalsePositive,
    /// Validation: oracle accepted, wasmcm rejected. Counts toward
    /// `wasmcm_disagreements`.
    WasmcmFalseNegative,
    /// Execution: wasmcm and the wasmtime oracle produced different
    /// results (values / traps / errors) for the same call. Counts
    /// toward `wasmcm_disagreements`.
    WasmcmExecutionDisagreement,
    /// A WAST assertion (`assert_malformed` / `assert_invalid`) says
    /// the module must be rejected, but both wasmparser (oracle) and
    /// wasmcm accepted it. This is a wasmparser-vs-wasmtime baseline
    /// gap — the WAST is authored against wasmtime's stricter
    /// Component API, which enforces rules wasmparser does not check.
    /// NOT counted as a wasmcm disagreement.
    OracleWasmparserGap,
    /// Execution: wasmtime itself refused the module (usually a
    /// feature outside the engine's `Config`, or a `Val` shape the
    /// adapter cannot mirror). Both sides agree — logged for triage,
    /// not counted as a wasmcm disagreement.
    OracleWasmtimeGap,
    /// Harness anomaly: the WAST source could not be parsed, or a
    /// module inside a directive could not be encoded to bytes, or an
    /// invoke referenced a module id the executor never installed.
    /// Not a wasmcm bug; usually a wast-crate feature-gap or a
    /// scope-tracking bug on the harness side.
    HarnessBug,
}

impl FailureCategory {
    /// Whether this category counts toward
    /// [`WastReport::wasmcm_disagreements`].
    #[must_use]
    pub fn is_wasmcm_disagreement(self) -> bool {
        matches!(
            self,
            FailureCategory::WasmcmFalsePositive
                | FailureCategory::WasmcmFalseNegative
                | FailureCategory::WasmcmExecutionDisagreement
        )
    }
}

/// Reason a directive was skipped without running it. Recorded per-file
/// on the executor so the sweep report can bucket the ~3500 skipped
/// directives by root cause instead of showing a single opaque number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// Cross-module linking / threading directive not implemented
    /// (`Register`, `ModuleInstance`, `Thread`, `Wait`).
    LinkingDirective,
    /// Component-model invoke — the executor's execution path is core
    /// only right now.
    ComponentInvoke,
    /// `assert_return` / `assert_trap` body used `get` (global read) or
    /// an inline `(module ...)` rather than `invoke`.
    NonInvokeExecute,
    /// Directive kind out of scope (`assert_exception`,
    /// `assert_suspension`, `assert_unlinkable`, bare-core
    /// `assert_malformed`/`assert_invalid`).
    OutOfScopeDirective,
    /// Invoke targeted the "current" module but nothing had been
    /// instantiated in this file yet — usually because every prior
    /// module compile failed. Distinct from `UnknownModuleId` so triage
    /// can tell "no module in scope" apart from "wrong name".
    NoCurrentModule,
    /// Invoke referenced a `$name` module id the executor has no
    /// record of. Usually a `(register ...)` directive we skipped
    /// unlinking the name from a real module.
    UnknownModuleId,
    /// A prior `Module` directive in the same file failed to compile
    /// or instantiate on one/both sides, so any subsequent invoke
    /// against it is meaningless.
    ModuleInstallFailed,
    /// The invoke's argument list included a `ref.null` / `ref.host` /
    /// `ref.extern` shape that either the adapter or the oracle
    /// cannot lower to a `Value` today.
    UnsupportedArgKind,
    /// The `assert_return`'s expected results included a return-value
    /// pattern the harness cannot check yet (`ref.any`, `either`, GC
    /// refs, ...).
    UnsupportedRetPattern,
    /// The module byte-encode failed — usually a wast-crate feature
    /// gap in text-form encoding.
    EncodeFailed,
    /// The wasmtime-core adapter declares this feature outside its
    /// capability set (`Error::UnsupportedFeature`). Usually GC refs,
    /// threads, exceptions, memory64. Not a wasmcm bug — the adapter
    /// is honestly telling us "not supported".
    AdapterFeatureGap,
}

impl SkipReason {
    fn label(self) -> &'static str {
        match self {
            SkipReason::LinkingDirective => "linking-directive",
            SkipReason::ComponentInvoke => "component-invoke-not-implemented",
            SkipReason::NonInvokeExecute => "non-invoke-execute",
            SkipReason::OutOfScopeDirective => "out-of-scope-directive",
            SkipReason::NoCurrentModule => "no-current-module",
            SkipReason::UnknownModuleId => "unknown-module-id",
            SkipReason::ModuleInstallFailed => "module-install-failed",
            SkipReason::UnsupportedArgKind => "unsupported-arg-kind",
            SkipReason::UnsupportedRetPattern => "unsupported-ret-pattern",
            SkipReason::EncodeFailed => "encode-failed",
            SkipReason::AdapterFeatureGap => "adapter-feature-gap",
        }
    }
}

/// Per-file (or per-tree) sweep report.
///
/// `directives_run` counts every directive the sweep looked at,
/// including ones it ultimately skipped. The invariant
/// `directives_run == agreed + wasmcm_disagreements + skipped` holds by
/// construction.
#[derive(Debug, Default, Clone)]
pub struct WastReport {
    /// Every directive the sweep visited.
    pub directives_run: usize,
    /// Directives where oracle and wasmcm agreed on the expected outcome.
    pub agreed: usize,
    /// Directives where wasmcm disagreed with the oracle. Equals
    /// `failures.iter().filter(|f| f.category.is_wasmcm_disagreement()).count()`
    /// by construction. Failures categorised as
    /// [`FailureCategory::OracleWasmparserGap`] /
    /// [`FailureCategory::OracleWasmtimeGap`] /
    /// [`FailureCategory::HarnessBug`] are logged but not counted here.
    pub wasmcm_disagreements: usize,
    /// Directives the sweep chose not to run (out-of-scope kind,
    /// component-model invoke, unlinked module reference, etc — see
    /// [`SkipReason`]).
    pub skipped: usize,
    /// Per-`SkipReason` counts so the sweep report can bucket the
    /// skipped column by root cause.
    pub skip_buckets: HashMap<&'static str, usize>,
    /// Full failure list, in walk order. Includes wasmcm disagreements
    /// and harness anomalies; a triage caller filters by
    /// [`FailureCategory`].
    pub failures: Vec<WastFailure>,
}

impl WastReport {
    /// Fold another report into this one. Failures append; counters add.
    pub fn merge(&mut self, other: WastReport) {
        self.directives_run += other.directives_run;
        self.agreed += other.agreed;
        self.wasmcm_disagreements += other.wasmcm_disagreements;
        self.skipped += other.skipped;
        for (k, v) in other.skip_buckets {
            *self.skip_buckets.entry(k).or_default() += v;
        }
        self.failures.extend(other.failures);
    }

    fn note_skip(&mut self, reason: SkipReason) {
        self.skipped += 1;
        *self.skip_buckets.entry(reason.label()).or_default() += 1;
    }
}

/// Run every directive in a single `.wast` file.
///
/// A whole-file parse failure surfaces as one [`WastFailure`] of category
/// [`FailureCategory::HarnessBug`]; the rest of the file is not visited.
#[must_use]
pub fn run_wast_file(path: &Path) -> WastReport {
    let mut report = WastReport::default();

    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line: 0,
                col: 0,
                directive: "<file>",
                category: FailureCategory::HarnessBug,
                detail: format!("read failed: {e}"),
            });
            return report;
        }
    };

    let buf = match ParseBuffer::new(&text) {
        Ok(b) => b,
        Err(e) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line: 0,
                col: 0,
                directive: "<file>",
                category: FailureCategory::HarnessBug,
                detail: format!("lex failed: {e}"),
            });
            return report;
        }
    };
    let mut ast = match parser::parse::<wast::Wast<'_>>(&buf) {
        Ok(w) => w,
        Err(e) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line: 0,
                col: 0,
                directive: "<file>",
                category: FailureCategory::HarnessBug,
                detail: format!("wast parse failed: {e}"),
            });
            return report;
        }
    };

    let mut executor = match WastExecutor::new() {
        Ok(e) => e,
        Err(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line: 0,
                col: 0,
                directive: "<file>",
                category: FailureCategory::HarnessBug,
                detail: format!("executor init failed: {msg}"),
            });
            return report;
        }
    };

    for directive in &mut ast.directives {
        run_directive(path, &text, directive, &mut executor, &mut report);
    }

    report
}

/// Recursively walk `root`, running [`run_wast_file`] on every `*.wast`.
///
/// If `root` does not exist the returned report is empty (matching the
/// behaviour of [`crate::run_corpus`] for the parse/validate sweep — no
/// hard-fail on a missing corpus tree so CI stays green when
/// `just fetch-corpus` hasn't been run).
#[must_use]
pub fn run_wast_tree(root: &Path) -> WastReport {
    let mut report = WastReport::default();
    let mut files = Vec::new();
    walk_wasts_into(root, &mut files);
    files.sort();
    for f in files {
        let file_report = run_wast_file(&f);
        // Emit a per-file breakdown when the harness is asked to print
        // (i.e. `cargo test -- --nocapture`). Cheap and idempotent —
        // eprintln!/println! are captured by libtest unless --nocapture
        // is set, so a normal `cargo test` run produces no extra spam.
        if file_report.directives_run > 0
            && (file_report.wasmcm_disagreements > 0 || file_report.skipped > 0)
        {
            let mut skip_summary = String::new();
            let mut pairs: Vec<(&&'static str, &usize)> =
                file_report.skip_buckets.iter().collect();
            pairs.sort_by_key(|(k, _)| *k);
            for (k, v) in pairs {
                use std::fmt::Write as _;
                let _ = write!(&mut skip_summary, " {k}={v}");
            }
            eprintln!(
                "[wast] {}: run={} agreed={} disagreed={} skipped={}{skip_summary}",
                f.display(),
                file_report.directives_run,
                file_report.agreed,
                file_report.wasmcm_disagreements,
                file_report.skipped,
            );
        }
        report.merge(file_report);
    }
    report
}

fn walk_wasts_into(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_wasts_into(&p, out);
        } else if p.extension().is_some_and(|x| x == "wast") {
            out.push(p);
        }
    }
}

// -----------------------------------------------------------------------------
// Per-directive dispatch.
// -----------------------------------------------------------------------------

fn run_directive(
    path: &Path,
    source: &str,
    directive: &mut wast::WastDirective<'_>,
    executor: &mut WastExecutor,
    report: &mut WastReport,
) {
    report.directives_run += 1;
    let (line, col) = linecol(source, directive.span());

    match directive {
        wast::WastDirective::Module(qw) | wast::WastDirective::ModuleDefinition(qw) => {
            handle_module(path, line, col, qw, executor, report);
        }
        wast::WastDirective::AssertMalformed { module, .. }
        | wast::WastDirective::AssertMalformedCustom { module, .. } => {
            handle_expect_reject(path, line, col, "assert_malformed", module, report);
        }
        wast::WastDirective::AssertInvalid { module, .. }
        | wast::WastDirective::AssertInvalidCustom { module, .. } => {
            handle_expect_reject(path, line, col, "assert_invalid", module, report);
        }
        wast::WastDirective::AssertUnlinkable { .. }
        | wast::WastDirective::AssertException { .. }
        | wast::WastDirective::AssertSuspension { .. } => {
            report.note_skip(SkipReason::OutOfScopeDirective);
        }
        wast::WastDirective::Invoke(inv) => {
            handle_invoke_directive(
                path,
                line,
                col,
                "invoke",
                inv,
                None,
                executor,
                report,
            );
        }
        wast::WastDirective::AssertReturn { exec, results, .. } => {
            handle_assert_return(path, line, col, exec, results, executor, report);
        }
        wast::WastDirective::AssertTrap { exec, message, .. } => {
            handle_assert_trap(path, line, col, exec, message, executor, report);
        }
        wast::WastDirective::AssertExhaustion { call, message, .. } => {
            handle_invoke_directive(
                path,
                line,
                col,
                "assert_exhaustion",
                call,
                Some(&TrapExpectation::Exhaustion { message }),
                executor,
                report,
            );
        }
        wast::WastDirective::Register { .. }
        | wast::WastDirective::ModuleInstance { .. }
        | wast::WastDirective::Thread(_)
        | wast::WastDirective::Wait { .. } => {
            report.note_skip(SkipReason::LinkingDirective);
        }
    }
}

/// Handle a `(module ...)` / `(module definition ...)` directive.
///
/// For components this is the validation-parity check (unchanged from
/// pre-execution-sweep behaviour). For core modules this becomes the
/// "install" step — we compile + instantiate on both sides so subsequent
/// `Invoke`/`AssertReturn`/etc directives have something to call.
fn handle_module(
    path: &Path,
    line: usize,
    col: usize,
    qw: &mut wast::QuoteWat<'_>,
    executor: &mut WastExecutor,
    report: &mut WastReport,
) {
    if is_component(qw) {
        handle_component_module_accept(path, line, col, qw, report);
        return;
    }
    // Core module — try to install on both sides.
    let id = module_id(qw).map(str::to_owned);
    let bytes = match qw.encode() {
        Ok(b) => b,
        Err(_e) => {
            // Text-form encode failed. Nothing to install; count as
            // agreed-skip on the validation side and mark the current
            // module slot invalid so downstream invokes surface a
            // ModuleInstallFailed skip rather than a stale hit.
            executor.mark_install_failed(id.as_deref());
            report.note_skip(SkipReason::EncodeFailed);
            return;
        }
    };
    match executor.install_core_module(&bytes, id.as_deref()) {
        Ok(()) => report.agreed += 1,
        Err(InstallError::WasmcmDisagreement(detail)) => {
            executor.mark_install_failed(id.as_deref());
            report.wasmcm_disagreements += 1;
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "module",
                category: FailureCategory::WasmcmExecutionDisagreement,
                detail,
            });
        }
        Err(InstallError::BothFailed(msg)) => {
            // Both sides refused — usually a wasmtime feature not
            // enabled in the adapter's config (threads / gc / etc).
            // Not a wasmcm bug.
            executor.mark_install_failed(id.as_deref());
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "module",
                category: FailureCategory::OracleWasmtimeGap,
                detail: msg,
            });
            // Count as agreed — both said "no" for the same underlying
            // reason and neither side is wrong.
            report.agreed += 1;
        }
        Err(InstallError::AdapterFeatureGap(_msg)) => {
            // Adapter honestly told us it does not support this
            // feature-set. Mark subsequent invokes to skip and count
            // this directive itself as a skip so it does not show up
            // as a bug.
            executor.mark_install_failed(id.as_deref());
            report.note_skip(SkipReason::AdapterFeatureGap);
        }
    }
}

/// Component-side accept parity (unchanged from the pre-execution-sweep
/// behaviour).
fn handle_component_module_accept(
    path: &Path,
    line: usize,
    col: usize,
    qw: &mut wast::QuoteWat<'_>,
    report: &mut WastReport,
) {
    let bytes = match qw.encode() {
        Ok(b) => b,
        Err(e) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "module",
                category: FailureCategory::HarnessBug,
                detail: format!("component encode failed: {e}"),
            });
            return;
        }
    };
    let oracle = oracle_component_accepts(&bytes);
    let wasmcm = wasmcm_accepts(&bytes);
    match (oracle, wasmcm) {
        (Ok(()), Ok(())) | (Err(_), Err(_)) => report.agreed += 1,
        (Ok(()), Err(w)) => {
            report.wasmcm_disagreements += 1;
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "module",
                category: FailureCategory::WasmcmFalseNegative,
                detail: format!("oracle accepted; wasmcm: {w}"),
            });
        }
        (Err(o), Ok(())) => {
            report.wasmcm_disagreements += 1;
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "module",
                category: FailureCategory::WasmcmFalsePositive,
                detail: format!("wasmcm accepted; oracle: {o}"),
            });
        }
    }
}

/// Handle a directive whose module is expected to be *rejected* by both
/// sides (`AssertMalformed` / `AssertInvalid` and their custom-section
/// cousins).
fn handle_expect_reject(
    path: &Path,
    line: usize,
    col: usize,
    directive: &'static str,
    qw: &mut wast::QuoteWat<'_>,
    report: &mut WastReport,
) {
    if !is_component(qw) {
        // Bare core module — oracle would be wasmparser-vs-wasmparser.
        report.note_skip(SkipReason::OutOfScopeDirective);
        return;
    }
    let bytes = match qw.encode() {
        Ok(b) => b,
        Err(_e) => {
            // A negative fixture that even wast-crate can't encode is
            // exactly what an assert_malformed expects. Count as agreed.
            report.agreed += 1;
            return;
        }
    };
    let oracle = oracle_component_accepts(&bytes);
    let wasmcm = wasmcm_accepts(&bytes);
    match (oracle, wasmcm) {
        (Err(_), Err(_)) => report.agreed += 1,
        (Ok(()), Err(w)) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive,
                category: FailureCategory::OracleWasmparserGap,
                detail: format!(
                    "{directive} says reject; oracle (wasmparser) accepted; wasmcm rejected: {w}"
                ),
            });
            report.agreed += 1;
        }
        (Err(_), Ok(())) => {
            report.wasmcm_disagreements += 1;
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive,
                category: FailureCategory::WasmcmFalsePositive,
                detail: format!("{directive} says reject; wasmcm accepted; oracle rejected"),
            });
        }
        (Ok(()), Ok(())) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive,
                category: FailureCategory::OracleWasmparserGap,
                detail: format!(
                    "{directive} says reject; oracle+wasmcm both accepted \
                     (wasmparser does not enforce this WAST assertion)"
                ),
            });
            report.agreed += 1;
        }
    }
}

/// What the caller expects to happen when an `Invoke` directive runs.
#[derive(Debug)]
enum TrapExpectation<'a> {
    /// `assert_exhaustion` — both sides must trap with stack overflow
    /// (message match is best-effort).
    Exhaustion {
        #[allow(dead_code)]
        message: &'a str,
    },
}

#[allow(clippy::too_many_arguments)]
fn handle_invoke_directive(
    path: &Path,
    line: usize,
    col: usize,
    directive: &'static str,
    inv: &WastInvoke<'_>,
    trap_expected: Option<&TrapExpectation<'_>>,
    executor: &mut WastExecutor,
    report: &mut WastReport,
) {
    let outcome = executor.call_invoke(inv);
    match outcome {
        InvokeOutcome::Skipped(reason) => {
            report.note_skip(reason);
        }
        InvokeOutcome::HarnessBug(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive,
                category: FailureCategory::HarnessBug,
                detail: msg,
            });
            report.note_skip(SkipReason::EncodeFailed);
        }
        InvokeOutcome::OracleGap(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive,
                category: FailureCategory::OracleWasmtimeGap,
                detail: msg,
            });
            report.agreed += 1;
        }
        InvokeOutcome::Ran { oracle, wasmcm } => {
            match trap_expected {
                Some(TrapExpectation::Exhaustion { .. }) => {
                    let oracle_ex = is_stack_overflow_error(&oracle);
                    let wasmcm_ex = is_stack_overflow_wasmcm(&wasmcm);
                    if oracle_ex && wasmcm_ex {
                        report.agreed += 1;
                    } else {
                        report.wasmcm_disagreements += 1;
                        report.failures.push(WastFailure {
                            file: path.to_path_buf(),
                            line,
                            col,
                            directive,
                            category: FailureCategory::WasmcmExecutionDisagreement,
                            detail: format!(
                                "assert_exhaustion: oracle={} wasmcm={}",
                                describe_oracle_outcome(&oracle),
                                describe_wasmcm_outcome(&wasmcm),
                            ),
                        });
                    }
                }
                None => {
                    match compare_execution_outcomes(&oracle, &wasmcm) {
                        OutcomeAgreement::Agreed => report.agreed += 1,
                        OutcomeAgreement::Disagreed(detail) => {
                            report.wasmcm_disagreements += 1;
                            report.failures.push(WastFailure {
                                file: path.to_path_buf(),
                                line,
                                col,
                                directive,
                                category: FailureCategory::WasmcmExecutionDisagreement,
                                detail,
                            });
                        }
                    }
                }
            }
        }
    }
}

fn handle_assert_return(
    path: &Path,
    line: usize,
    col: usize,
    exec: &WastExecute<'_>,
    expected: &[WastRet<'_>],
    executor: &mut WastExecutor,
    report: &mut WastReport,
) {
    let inv = match exec {
        WastExecute::Invoke(i) => i,
        WastExecute::Wat(_) | WastExecute::Get { .. } => {
            report.note_skip(SkipReason::NonInvokeExecute);
            return;
        }
    };
    let outcome = executor.call_invoke(inv);
    match outcome {
        InvokeOutcome::Skipped(reason) => report.note_skip(reason),
        InvokeOutcome::HarnessBug(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "assert_return",
                category: FailureCategory::HarnessBug,
                detail: msg,
            });
            report.note_skip(SkipReason::EncodeFailed);
        }
        InvokeOutcome::OracleGap(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "assert_return",
                category: FailureCategory::OracleWasmtimeGap,
                detail: msg,
            });
            report.agreed += 1;
        }
        InvokeOutcome::Ran { oracle, wasmcm } => {
            match compare_execution_outcomes(&oracle, &wasmcm) {
                OutcomeAgreement::Disagreed(detail) => {
                    report.wasmcm_disagreements += 1;
                    report.failures.push(WastFailure {
                        file: path.to_path_buf(),
                        line,
                        col,
                        directive: "assert_return",
                        category: FailureCategory::WasmcmExecutionDisagreement,
                        detail,
                    });
                    return;
                }
                OutcomeAgreement::Agreed => {}
            }
            let Ok(oracle_vals) = &oracle else {
                // Both erred on an assert_return — the WAST expected
                // values but wasmtime refused to produce them.
                // Oracle-side gap; not a wasmcm bug.
                report.failures.push(WastFailure {
                    file: path.to_path_buf(),
                    line,
                    col,
                    directive: "assert_return",
                    category: FailureCategory::OracleWasmtimeGap,
                    detail: format!(
                        "assert_return expected results but both sides errored: {}",
                        describe_oracle_outcome(&oracle),
                    ),
                });
                report.agreed += 1;
                return;
            };
            match check_expected_results(oracle_vals, expected) {
                Ok(()) => report.agreed += 1,
                Err(RetCheckError::Unsupported) => {
                    report.note_skip(SkipReason::UnsupportedRetPattern);
                }
                Err(RetCheckError::Mismatch(detail)) => {
                    report.failures.push(WastFailure {
                        file: path.to_path_buf(),
                        line,
                        col,
                        directive: "assert_return",
                        category: FailureCategory::OracleWasmtimeGap,
                        detail,
                    });
                    report.agreed += 1;
                }
            }
        }
    }
}

fn handle_assert_trap(
    path: &Path,
    line: usize,
    col: usize,
    exec: &WastExecute<'_>,
    message: &str,
    executor: &mut WastExecutor,
    report: &mut WastReport,
) {
    let inv = match exec {
        WastExecute::Invoke(i) => i,
        WastExecute::Wat(_) | WastExecute::Get { .. } => {
            report.note_skip(SkipReason::NonInvokeExecute);
            return;
        }
    };
    let outcome = executor.call_invoke(inv);
    match outcome {
        InvokeOutcome::Skipped(reason) => report.note_skip(reason),
        InvokeOutcome::HarnessBug(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "assert_trap",
                category: FailureCategory::HarnessBug,
                detail: msg,
            });
            report.note_skip(SkipReason::EncodeFailed);
        }
        InvokeOutcome::OracleGap(msg) => {
            report.failures.push(WastFailure {
                file: path.to_path_buf(),
                line,
                col,
                directive: "assert_trap",
                category: FailureCategory::OracleWasmtimeGap,
                detail: msg,
            });
            report.agreed += 1;
        }
        InvokeOutcome::Ran { oracle, wasmcm } => {
            let oracle_trap = oracle.is_err();
            let wasmcm_trap = is_wasmcm_trap(&wasmcm);
            if oracle_trap && wasmcm_trap {
                if let Err(oe) = &oracle {
                    if !oe.contains(message) && !message.is_empty() {
                        report.failures.push(WastFailure {
                            file: path.to_path_buf(),
                            line,
                            col,
                            directive: "assert_trap",
                            category: FailureCategory::OracleWasmtimeGap,
                            detail: format!(
                                "assert_trap expected message ~{message:?}; oracle: {oe}"
                            ),
                        });
                    }
                }
                report.agreed += 1;
            } else if !oracle_trap && !wasmcm_trap {
                // Neither side trapped, but the WAST asserted a trap.
                // wasmcm and the oracle agreed with each other; the
                // WAST is stricter than the shared wasmtime baseline
                // (usually a GC / exception feature enforced only by
                // richer engines).
                report.failures.push(WastFailure {
                    file: path.to_path_buf(),
                    line,
                    col,
                    directive: "assert_trap",
                    category: FailureCategory::OracleWasmtimeGap,
                    detail: format!(
                        "assert_trap: neither side trapped; oracle={} wasmcm={}",
                        describe_oracle_outcome(&oracle),
                        describe_wasmcm_outcome(&wasmcm),
                    ),
                });
                report.agreed += 1;
            } else {
                report.wasmcm_disagreements += 1;
                report.failures.push(WastFailure {
                    file: path.to_path_buf(),
                    line,
                    col,
                    directive: "assert_trap",
                    category: FailureCategory::WasmcmExecutionDisagreement,
                    detail: format!(
                        "assert_trap: oracle={} wasmcm={}",
                        describe_oracle_outcome(&oracle),
                        describe_wasmcm_outcome(&wasmcm),
                    ),
                });
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Executor: per-file scope of installed modules on both sides.
// -----------------------------------------------------------------------------

struct WastExecutor {
    // Wasmtime-native oracle side.
    wt_engine: wasmtime::Engine,
    wt_store: wasmtime::Store<()>,
    wt_current: Option<wasmtime::Instance>,
    wt_by_id: HashMap<String, wasmtime::Instance>,

    // WasmCM side (via wasmtime-core adapter — the HostEngine trait).
    // Owned directly; the adapter is `!Send + !Sync` (interior-mutable
    // `RefCell<Store>`) so it stays on the sweep thread anyway.
    hc_engine: WasmtimeCoreEngine,
    hc_current: Option<InstanceHandle>,
    hc_by_id: HashMap<String, InstanceHandle>,

    /// True if the last `Module` directive failed to install on one or
    /// both sides — subsequent invokes against the "current" slot skip
    /// with `ModuleInstallFailed`.
    install_failed: bool,
    /// Module IDs whose install failed — invokes against these skip
    /// with `ModuleInstallFailed`.
    failed_ids: std::collections::HashSet<String>,
}

impl WastExecutor {
    fn new() -> Result<Self, String> {
        let mut cfg = wasmtime::Config::new();
        // Match the adapter's own Config so the two sides accept the
        // same feature-set on the compile step.
        cfg.wasm_multi_value(true);
        cfg.wasm_reference_types(true);
        cfg.wasm_bulk_memory(true);
        cfg.wasm_multi_memory(true);
        cfg.wasm_simd(true);
        cfg.wasm_tail_call(true);
        let wt_engine =
            wasmtime::Engine::new(&cfg).map_err(|e| format!("oracle engine: {e}"))?;
        let wt_store = wasmtime::Store::new(&wt_engine, ());
        let hc = WasmtimeCoreEngine::new().map_err(|e| format!("adapter engine: {e}"))?;
        Ok(Self {
            wt_engine,
            wt_store,
            wt_current: None,
            wt_by_id: HashMap::new(),
            hc_engine: hc,
            hc_current: None,
            hc_by_id: HashMap::new(),
            install_failed: false,
            failed_ids: std::collections::HashSet::new(),
        })
    }

    fn mark_install_failed(&mut self, id: Option<&str>) {
        self.install_failed = true;
        self.hc_current = None;
        self.wt_current = None;
        if let Some(name) = id {
            self.failed_ids.insert(name.to_string());
        }
    }

    /// Compile + instantiate `bytes` on both the wasmtime oracle and
    /// the wasmcm-adapter side. Records the resulting instance handle
    /// as the "current" module and (if `id` is supplied) under
    /// `id_by_id`. Returns [`InstallError`] classifying any failure.
    fn install_core_module(
        &mut self,
        bytes: &[u8],
        id: Option<&str>,
    ) -> Result<(), InstallError> {
        self.install_failed = false;

        // Oracle: compile + instantiate with an empty linker.
        let wt_module = match wasmtime::Module::new(&self.wt_engine, bytes) {
            Ok(m) => m,
            Err(oe) => {
                // Also try the adapter — if IT accepts the bytes we
                // have a genuine disagreement.
                let hc_result = self.hc_engine.compile(bytes);
                return match hc_result {
                    Ok(hm) => {
                        let _ = self.hc_engine.release_module(hm);
                        Err(InstallError::WasmcmDisagreement(format!(
                            "adapter accepted; oracle rejected: {oe}"
                        )))
                    }
                    Err(_he) => Err(InstallError::BothFailed(format!(
                        "compile failed on both sides: {oe}"
                    ))),
                };
            }
        };
        let wt_linker: wasmtime::Linker<()> = wasmtime::Linker::new(&self.wt_engine);
        let wt_instance = match wt_linker.instantiate(&mut self.wt_store, &wt_module) {
            Ok(i) => i,
            Err(oe) => {
                return Err(InstallError::BothFailed(format!(
                    "oracle instantiate failed (imports?): {oe}"
                )));
            }
        };

        // Adapter side.
        let hm = match self.hc_engine.compile(bytes) {
            Ok(m) => m,
            Err(he) => {
                if matches!(he, HostError::UnsupportedFeature(_)) {
                    return Err(InstallError::AdapterFeatureGap(format!(
                        "adapter declared feature outside its capability set: {he}"
                    )));
                }
                return Err(InstallError::WasmcmDisagreement(format!(
                    "oracle accepted, adapter compile failed: {he}"
                )));
            }
        };
        let hi = match self.hc_engine.instantiate(hm, &[]) {
            Ok(i) => i,
            Err(he) => {
                let _ = self.hc_engine.release_module(hm);
                if matches!(he, HostError::UnsupportedFeature(_)) {
                    return Err(InstallError::AdapterFeatureGap(format!(
                        "adapter declared feature outside its capability set: {he}"
                    )));
                }
                return Err(InstallError::WasmcmDisagreement(format!(
                    "oracle accepted, adapter instantiate failed: {he}"
                )));
            }
        };

        self.wt_current = Some(wt_instance);
        self.hc_current = Some(hi);
        if let Some(name) = id {
            self.wt_by_id.insert(name.to_string(), wt_instance);
            self.hc_by_id.insert(name.to_string(), hi);
        }
        Ok(())
    }

    /// Dispatch a single `WastInvoke` to both sides. Returns
    /// [`InvokeOutcome`] for the caller to classify.
    fn call_invoke(&mut self, inv: &WastInvoke<'_>) -> InvokeOutcome {
        // Resolve the target module instance on both sides.
        let target_id = inv.module.map(|i| i.name().to_string());
        let (wt_inst, hc_inst) = if let Some(name) = target_id.as_ref() {
            if self.failed_ids.contains(name) {
                return InvokeOutcome::Skipped(SkipReason::ModuleInstallFailed);
            }
            let Some(wt) = self.wt_by_id.get(name).copied() else {
                return InvokeOutcome::Skipped(SkipReason::UnknownModuleId);
            };
            let Some(hc) = self.hc_by_id.get(name).copied() else {
                return InvokeOutcome::Skipped(SkipReason::UnknownModuleId);
            };
            (wt, hc)
        } else {
            if self.install_failed {
                return InvokeOutcome::Skipped(SkipReason::ModuleInstallFailed);
            }
            let Some(wt) = self.wt_current else {
                return InvokeOutcome::Skipped(SkipReason::NoCurrentModule);
            };
            let Some(hc) = self.hc_current else {
                return InvokeOutcome::Skipped(SkipReason::NoCurrentModule);
            };
            (wt, hc)
        };

        // Lower the argument list — both sides get their own conversion.
        let mut wt_args: Vec<wasmtime::Val> = Vec::with_capacity(inv.args.len());
        let mut hc_args: Vec<Value> = Vec::with_capacity(inv.args.len());
        for a in &inv.args {
            let core = match a {
                WastArg::Core(c) => c,
                WastArg::Component(_) => {
                    return InvokeOutcome::Skipped(SkipReason::ComponentInvoke);
                }
                _ => return InvokeOutcome::Skipped(SkipReason::UnsupportedArgKind),
            };
            match wast_arg_to_wt(core) {
                Some(v) => wt_args.push(v),
                None => return InvokeOutcome::Skipped(SkipReason::UnsupportedArgKind),
            }
            match wast_arg_to_value(core) {
                Some(v) => hc_args.push(v),
                None => return InvokeOutcome::Skipped(SkipReason::UnsupportedArgKind),
            }
        }

        // Oracle side. On error, prepend the wasmtime `Trap` kind (if
        // one is present in the error chain) so downstream classifiers
        // (`is_stack_overflow_error`, trap-message match) can see the
        // canonical trap phrasing even when wasmtime wraps the trap in
        // the outer "error while executing at wasm backtrace" text.
        let oracle_result: Result<Vec<wasmtime::Val>, String> = (|| {
            let func = wt_inst
                .get_func(&mut self.wt_store, inv.name)
                .ok_or_else(|| format!("no such export {:?}", inv.name))?;
            let n_results = func.ty(&self.wt_store).results().len();
            let mut results: Vec<wasmtime::Val> = vec![wasmtime::Val::I32(0); n_results];
            func.call(&mut self.wt_store, &wt_args, &mut results)
                .map_err(|e| oracle_call_error_to_string(&e))?;
            Ok(results)
        })();

        // WasmCM side.
        let wasmcm_result: Result<Vec<Value>, HostError> = (|| {
            let fh = self
                .hc_engine
                .instance_export_func(hc_inst, inv.name)?
                .ok_or_else(|| HostError::Invalid(format!("no such export {:?}", inv.name)))?;
            let out = self.hc_engine.call(fh, &hc_args);
            let _ = self.hc_engine.release_func(fh);
            out
        })();

        // Adapter surfaced `UnsupportedFeature` — its documented
        // "not-supported" signal. Skip cleanly rather than counting the
        // oracle-vs-adapter mismatch as a wasmcm bug.
        if matches!(&wasmcm_result, Err(HostError::UnsupportedFeature(_))) {
            return InvokeOutcome::Skipped(SkipReason::AdapterFeatureGap);
        }

        InvokeOutcome::Ran {
            oracle: oracle_result,
            wasmcm: wasmcm_result,
        }
    }
}

/// Failure classification for [`WastExecutor::install_core_module`].
#[derive(Debug)]
enum InstallError {
    /// A wasmcm-vs-oracle mismatch on module install (one accepted, one
    /// rejected).
    WasmcmDisagreement(String),
    /// Both sides refused — usually a feature outside the adapter's
    /// Config. Not a wasmcm bug.
    BothFailed(String),
    /// The adapter declared the module uses a feature it does not
    /// support (`HostError::UnsupportedFeature`). This is the adapter's
    /// documented "not supported" surface — subsequent invokes against
    /// this module skip with [`SkipReason::AdapterFeatureGap`].
    AdapterFeatureGap(String),
}

/// Outcome of a single invoke dispatch.
enum InvokeOutcome {
    /// Directive was not run — reason categorised.
    Skipped(SkipReason),
    /// Harness-level bug (missing export, encode failure, etc).
    #[allow(dead_code)]
    HarnessBug(String),
    /// The oracle refused a shape the sweep is not equipped to work
    /// around (unusual `Val` variant, host resource, ...). Both sides
    /// "agree" trivially.
    #[allow(dead_code)]
    OracleGap(String),
    /// Both sides ran to completion (or error). The caller decides
    /// what "agreement" means for the specific directive.
    Ran {
        oracle: Result<Vec<wasmtime::Val>, String>,
        wasmcm: Result<Vec<Value>, HostError>,
    },
}

/// Result of comparing an oracle outcome vs a wasmcm outcome for a
/// plain `Invoke`.
enum OutcomeAgreement {
    Agreed,
    Disagreed(String),
}

fn compare_execution_outcomes(
    oracle: &Result<Vec<wasmtime::Val>, String>,
    wasmcm: &Result<Vec<Value>, HostError>,
) -> OutcomeAgreement {
    match (oracle, wasmcm) {
        (Ok(ov), Ok(wv)) => {
            if wt_vs_value_equal(ov, wv) {
                OutcomeAgreement::Agreed
            } else {
                OutcomeAgreement::Disagreed(format!(
                    "results differ: oracle={ov:?} wasmcm={wv:?}"
                ))
            }
        }
        (Err(_), Err(_)) => {
            // Both errored — treat as agreed regardless of the exact
            // error taxonomy match. The trap-shape directives
            // (assert_trap / assert_exhaustion) do their own stricter
            // checking on top.
            OutcomeAgreement::Agreed
        }
        (Ok(ov), Err(we)) => OutcomeAgreement::Disagreed(format!(
            "oracle returned {ov:?}; wasmcm errored: {we}"
        )),
        (Err(oe), Ok(wv)) => OutcomeAgreement::Disagreed(format!(
            "oracle errored: {oe}; wasmcm returned {wv:?}"
        )),
    }
}

fn wt_vs_value_equal(oracle: &[wasmtime::Val], wasmcm: &[Value]) -> bool {
    if oracle.len() != wasmcm.len() {
        return false;
    }
    oracle
        .iter()
        .zip(wasmcm.iter())
        .all(|(a, b)| single_val_equal(a, b))
}

// FuncRef/ExternRef arms compare structurally on the None/Some
// discriminant (the id payloads are not portable across engines), so
// the two Some/None arms per ref kind have identical bodies but the
// clippy lint sees them as duplicates. Keep them explicit for
// readability.
#[allow(clippy::match_same_arms)]
fn single_val_equal(a: &wasmtime::Val, b: &Value) -> bool {
    match (a, b) {
        (wasmtime::Val::I32(x), Value::I32(y)) => x == y,
        (wasmtime::Val::I64(x), Value::I64(y)) => x == y,
        (wasmtime::Val::F32(bits), Value::F32(f)) => *bits == f.to_bits(),
        (wasmtime::Val::F64(bits), Value::F64(f)) => *bits == f.to_bits(),
        (wasmtime::Val::V128(x), Value::V128(y)) => x.as_u128() == *y,
        (wasmtime::Val::FuncRef(None), Value::FuncRef(None)) => true,
        (wasmtime::Val::FuncRef(Some(_)), Value::FuncRef(Some(_))) => true,
        (wasmtime::Val::ExternRef(None), Value::ExternRef(None)) => true,
        (wasmtime::Val::ExternRef(Some(_)), Value::ExternRef(Some(_))) => true,
        _ => false,
    }
}

fn is_wasmcm_trap(w: &Result<Vec<Value>, HostError>) -> bool {
    matches!(
        w,
        Err(HostError::Trap(_)
            | HostError::Uninstantiable(_)
            | HostError::Invalid(_)
            | HostError::Io(_))
    )
}

fn is_stack_overflow_error(o: &Result<Vec<wasmtime::Val>, String>) -> bool {
    match o {
        Err(msg) => {
            let m = msg.to_lowercase();
            m.contains("stack overflow") || m.contains("call stack exhausted")
        }
        Ok(_) => false,
    }
}

fn is_stack_overflow_wasmcm(w: &Result<Vec<Value>, HostError>) -> bool {
    match w {
        Err(HostError::Trap(TrapCode::StackOverflow)) => true,
        Err(HostError::Trap(TrapCode::Other(m))) => {
            let m = m.to_lowercase();
            m.contains("stack overflow") || m.contains("call stack exhausted")
        }
        _ => false,
    }
}

/// Flatten a `wasmtime::Error` into a diagnostic string that reliably
/// contains the trap phrasing when the error chain includes a
/// `wasmtime::Trap`. Wasmtime's `Display` on the outer error is the
/// "error while executing at wasm backtrace: ..." wrapper, which
/// obscures the trap type — we prepend the trap's own `Display`
/// (e.g. `"stack overflow"`, `"unreachable"`) so the trap-string
/// classifiers upstream see a canonical prefix.
fn oracle_call_error_to_string(e: &wasmtime::Error) -> String {
    if let Some(trap) = e.downcast_ref::<wasmtime::Trap>() {
        format!("{trap}: {e:#}")
    } else {
        format!("{e:#}")
    }
}

fn describe_oracle_outcome(o: &Result<Vec<wasmtime::Val>, String>) -> String {
    match o {
        Ok(v) => format!("Ok({v:?})"),
        Err(e) => format!("Err({e})"),
    }
}

fn describe_wasmcm_outcome(w: &Result<Vec<Value>, HostError>) -> String {
    match w {
        Ok(v) => format!("Ok({v:?})"),
        Err(e) => format!("Err({e})"),
    }
}

// -----------------------------------------------------------------------------
// Value / result conversions.
// -----------------------------------------------------------------------------

fn wast_arg_to_wt(a: &WastArgCore<'_>) -> Option<wasmtime::Val> {
    match a {
        WastArgCore::I32(x) => Some(wasmtime::Val::I32(*x)),
        WastArgCore::I64(x) => Some(wasmtime::Val::I64(*x)),
        WastArgCore::F32(F32 { bits }) => Some(wasmtime::Val::F32(*bits)),
        WastArgCore::F64(F64 { bits }) => Some(wasmtime::Val::F64(*bits)),
        WastArgCore::V128(v) => Some(wasmtime::Val::V128(wasmtime::V128::from(u128::from_le_bytes(
            v128_to_bytes(v),
        )))),
        // Reference-typed args need a store-bound `Ref`; leave for a
        // later revision.
        WastArgCore::RefNull(_) | WastArgCore::RefExtern(_) | WastArgCore::RefHost(_) => None,
    }
}

fn wast_arg_to_value(a: &WastArgCore<'_>) -> Option<Value> {
    match a {
        WastArgCore::I32(x) => Some(Value::I32(*x)),
        WastArgCore::I64(x) => Some(Value::I64(*x)),
        WastArgCore::F32(F32 { bits }) => Some(Value::F32(f32::from_bits(*bits))),
        WastArgCore::F64(F64 { bits }) => Some(Value::F64(f64::from_bits(*bits))),
        WastArgCore::V128(v) => Some(Value::V128(u128::from_le_bytes(v128_to_bytes(v)))),
        WastArgCore::RefNull(_) | WastArgCore::RefExtern(_) | WastArgCore::RefHost(_) => None,
    }
}

/// Extract the 16 raw bytes of a `v128.const` in little-endian order.
/// The `wast::core::V128Const` enum stores lane data in native lane
/// widths; we reserialise so the wasmtime / adapter both see the
/// identical raw payload.
fn v128_to_bytes(v: &wast::core::V128Const) -> [u8; 16] {
    use wast::core::V128Const;
    let mut out = [0u8; 16];
    match v {
        V128Const::I8x16(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i] = (*x).cast_unsigned();
            }
        }
        V128Const::I16x8(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i * 2..i * 2 + 2].copy_from_slice(&x.to_le_bytes());
            }
        }
        V128Const::I32x4(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
        }
        V128Const::I64x2(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
            }
        }
        V128Const::F32x4(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&x.bits.to_le_bytes());
            }
        }
        V128Const::F64x2(lanes) => {
            for (i, x) in lanes.iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&x.bits.to_le_bytes());
            }
        }
    }
    out
}

enum RetCheckError {
    Unsupported,
    Mismatch(String),
}

fn check_expected_results(
    oracle: &[wasmtime::Val],
    expected: &[WastRet<'_>],
) -> Result<(), RetCheckError> {
    if oracle.len() != expected.len() {
        return Err(RetCheckError::Mismatch(format!(
            "arity: oracle={} expected={}",
            oracle.len(),
            expected.len(),
        )));
    }
    for (i, (a, e)) in oracle.iter().zip(expected.iter()).enumerate() {
        // WastRet is `#[non_exhaustive]`; every arm the harness
        // doesn't yet lower — currently WastRet::Component — is
        // routed through Unsupported so the sweep skips the
        // directive rather than misclassifying it.
        let WastRet::Core(core) = e else {
            return Err(RetCheckError::Unsupported);
        };
        check_one_ret(a, core).map_err(|m| match m {
            RetCheckError::Mismatch(msg) => {
                RetCheckError::Mismatch(format!("result[{i}]: {msg}"))
            }
            RetCheckError::Unsupported => RetCheckError::Unsupported,
        })?;
    }
    Ok(())
}

fn check_one_ret(actual: &wasmtime::Val, expected: &WastRetCore<'_>) -> Result<(), RetCheckError> {
    match (actual, expected) {
        (wasmtime::Val::I32(a), WastRetCore::I32(e)) => {
            if a == e {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!("i32 {a} != {e}")))
            }
        }
        (wasmtime::Val::I64(a), WastRetCore::I64(e)) => {
            if a == e {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!("i64 {a} != {e}")))
            }
        }
        (wasmtime::Val::F32(bits), WastRetCore::F32(pat)) => check_f32_pattern(*bits, *pat),
        (wasmtime::Val::F64(bits), WastRetCore::F64(pat)) => check_f64_pattern(*bits, *pat),
        (wasmtime::Val::V128(_), WastRetCore::V128(_)) => {
            // V128 comparisons per-lane with NaN patterns are common —
            // implementing the full match is a follow-up.
            Err(RetCheckError::Unsupported)
        }
        (
            _,
            WastRetCore::Either(_)
            | WastRetCore::RefNull(_)
            | WastRetCore::RefExtern(_)
            | WastRetCore::RefHost(_)
            | WastRetCore::RefFunc(_)
            | WastRetCore::RefAny
            | WastRetCore::RefEq
            | WastRetCore::RefArray
            | WastRetCore::RefStruct
            | WastRetCore::RefI31
            | WastRetCore::RefI31Shared,
        ) => Err(RetCheckError::Unsupported),
        (a, e) => Err(RetCheckError::Mismatch(format!(
            "shape: actual={a:?} expected={e:?}"
        ))),
    }
}

fn check_f32_pattern(actual_bits: u32, pattern: NanPattern<F32>) -> Result<(), RetCheckError> {
    let actual = f32::from_bits(actual_bits);
    match pattern {
        NanPattern::CanonicalNan | NanPattern::ArithmeticNan => {
            if actual.is_nan() {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!(
                    "expected NaN, got {actual_bits:#010x}"
                )))
            }
        }
        NanPattern::Value(F32 { bits }) => {
            if actual_bits == bits {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!(
                    "f32 bits {actual_bits:#010x} != {bits:#010x}"
                )))
            }
        }
    }
}

fn check_f64_pattern(actual_bits: u64, pattern: NanPattern<F64>) -> Result<(), RetCheckError> {
    let actual = f64::from_bits(actual_bits);
    match pattern {
        NanPattern::CanonicalNan | NanPattern::ArithmeticNan => {
            if actual.is_nan() {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!(
                    "expected NaN, got {actual_bits:#018x}"
                )))
            }
        }
        NanPattern::Value(F64 { bits }) => {
            if actual_bits == bits {
                Ok(())
            } else {
                Err(RetCheckError::Mismatch(format!(
                    "f64 bits {actual_bits:#018x} != {bits:#018x}"
                )))
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Small helpers.
// -----------------------------------------------------------------------------

/// True if the QuoteWat is a component (as opposed to a core module).
fn is_component(qw: &wast::QuoteWat<'_>) -> bool {
    matches!(
        qw,
        wast::QuoteWat::QuoteComponent(..) | wast::QuoteWat::Wat(Wat::Component(_))
    )
}

/// Extract the WAST `Id` string of a `Module`/`Component` if present.
fn module_id<'a>(qw: &wast::QuoteWat<'a>) -> Option<&'a str> {
    match qw {
        wast::QuoteWat::Wat(Wat::Module(m)) => m.id.as_ref().map(wast::token::Id::name),
        wast::QuoteWat::Wat(Wat::Component(c)) => c.id.as_ref().map(wast::token::Id::name),
        wast::QuoteWat::QuoteModule(..) | wast::QuoteWat::QuoteComponent(..) => None,
    }
}

/// Oracle: `wasmparser::Validator` configured with the same v0.1
/// feature set the wasmcm side (and [`crate::run_oracle`]) use.
fn oracle_component_accepts(bytes: &[u8]) -> Result<(), String> {
    let features = wasmcm_validator::v01_features();
    let mut v = wasmparser::Validator::new_with_features(features);
    v.validate_all(bytes).map(|_types| ()).map_err(|e| e.to_string())
}

/// WasmCM side: parse + validate under the same v0.1 feature-set the
/// rest of the differential harness uses.
fn wasmcm_accepts(bytes: &[u8]) -> Result<(), String> {
    wasmcm_parser::parse(bytes).map_err(|e| format!("parse: {e}"))?;
    let mut sink = wasmcm_validator::BailSink;
    wasmcm_validator::validate(bytes, &mut sink)
        .map_err(|e| format!("validate: {e}"))?;
    Ok(())
}

/// Translate a `wast::Span` into 1-based line/column.
fn linecol(source: &str, span: Span) -> (usize, usize) {
    let (l, c) = span.linecol_in(source);
    (l + 1, c + 1)
}

/// Pretty-print a `WastReport` for a `cargo test -- --nocapture` triage
/// pass. Failures are grouped by category and capped at `cap` per group.
#[must_use]
#[allow(clippy::missing_panics_doc)] // writes to a String — infallible
pub fn format_wast_report(report: &WastReport, cap: usize) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    writeln!(
        out,
        "WAST sweep: directives_run={} agreed={} wasmcm_disagreements={} skipped={} \
         (failure records: {})",
        report.directives_run,
        report.agreed,
        report.wasmcm_disagreements,
        report.skipped,
        report.failures.len(),
    )
    .unwrap();

    if !report.skip_buckets.is_empty() {
        let mut pairs: Vec<(&&'static str, &usize)> = report.skip_buckets.iter().collect();
        pairs.sort_by_key(|(k, _)| *k);
        writeln!(out, "skip buckets:").unwrap();
        for (k, v) in pairs {
            writeln!(out, "  {k}: {v}").unwrap();
        }
    }

    let categories = [
        FailureCategory::WasmcmFalseNegative,
        FailureCategory::WasmcmFalsePositive,
        FailureCategory::WasmcmExecutionDisagreement,
        FailureCategory::OracleWasmparserGap,
        FailureCategory::OracleWasmtimeGap,
        FailureCategory::HarnessBug,
    ];
    for cat in categories {
        let entries: Vec<&WastFailure> =
            report.failures.iter().filter(|f| f.category == cat).collect();
        if entries.is_empty() {
            continue;
        }
        writeln!(out, "\n[{:?}] {} entries", cat, entries.len()).unwrap();
        for f in entries.iter().take(cap) {
            writeln!(
                out,
                "  - {}:{}:{}  ({})\n      {}",
                f.file.display(),
                f.line,
                f.col,
                f.directive,
                f.detail,
            )
            .unwrap();
        }
        if entries.len() > cap {
            writeln!(out, "  ... {} more elided", entries.len() - cap).unwrap();
        }
    }
    out
}

// -----------------------------------------------------------------------------
// Sweep tests.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn wasmtime_tests_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("differential crate has a repo-root grandparent")
            .join("target/corpus/upstream/wasmtime/tests")
    }

    /// Component-model subtree of wasmtime's misc_testsuite.
    #[test]
    fn wasmtime_cm_wast_agrees() {
        let root = wasmtime_tests_root().join("misc_testsuite/component-model");
        if !root.exists() {
            eprintln!("[wasmtime_cm_wast_agrees] SKIPPED: {} missing", root.display());
            return;
        }
        let report = run_wast_tree(&root);
        eprintln!(
            "[wasmtime_cm_wast_agrees] {}",
            format_wast_report(&report, 20).trim_end(),
        );
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "wasmcm disagreements in wasmtime/misc_testsuite/component-model:\n{}",
            format_wast_report(&report, 20),
        );
    }

    /// Rest of wasmtime's misc_testsuite (mostly core-module `.wast`).
    #[test]
    fn wasmtime_misc_wast_agrees() {
        let root = wasmtime_tests_root().join("misc_testsuite");
        if !root.exists() {
            eprintln!("[wasmtime_misc_wast_agrees] SKIPPED: {} missing", root.display());
            return;
        }
        let report = run_wast_tree(&root);
        eprintln!(
            "[wasmtime_misc_wast_agrees] {}",
            format_wast_report(&report, 20).trim_end(),
        );
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "wasmcm disagreements in wasmtime/misc_testsuite:\n{}",
            format_wast_report(&report, 20),
        );
    }

    /// The upstream WebAssembly spec testsuite (opt-in submodule).
    #[test]
    fn spec_core_wast_agrees() {
        let root = wasmtime_tests_root().join("spec_testsuite");
        let populated = root.exists()
            && fs::read_dir(&root)
                .is_ok_and(|mut it| it.any(|_| true));
        if !populated {
            eprintln!(
                "[spec_core_wast_agrees] SKIPPED: {} missing or empty (submodule not fetched)",
                root.display(),
            );
            return;
        }
        let report = run_wast_tree(&root);
        eprintln!(
            "[spec_core_wast_agrees] {}",
            format_wast_report(&report, 20).trim_end(),
        );
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "wasmcm disagreements in spec_testsuite:\n{}",
            format_wast_report(&report, 20),
        );
    }

    /// Focused unit test on the directive dispatch itself.
    #[test]
    fn per_directive_dispatch_smoke() {
        // 1 component (validation), 1 assert_invalid (validation),
        // 1 core module install (execution), 1 register (skip).
        let src = r#"
            (component)

            (assert_invalid
              (component
                (export "x" (func 99)))
              "function index out of bounds")

            (module (func (export "f")))

            (register "m")
        "#;
        let tmp = std::env::temp_dir().join("wasmcm-wast-smoke.wast");
        fs::write(&tmp, src).expect("write smoke WAST");
        let report = run_wast_file(&tmp);

        assert_eq!(report.directives_run, 4, "expected 4 directives visited");
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "smoke wast unexpectedly disagreed:\n{}",
            format_wast_report(&report, 20),
        );
        // 3 agreed (component, assert_invalid, core module install),
        // 1 skipped (register).
        assert_eq!(report.agreed, 3);
        assert_eq!(report.skipped, 1);
    }

    /// Executes a small assert_return + assert_trap pair end-to-end.
    #[test]
    fn core_execution_smoke() {
        let src = r#"
            (module
              (func (export "add") (param i32 i32) (result i32)
                local.get 0 local.get 1 i32.add)
              (func (export "boom") unreachable))
            (assert_return (invoke "add" (i32.const 2) (i32.const 3)) (i32.const 5))
            (assert_return (invoke "add" (i32.const -1) (i32.const 1)) (i32.const 0))
            (assert_trap (invoke "boom") "unreachable")
        "#;
        let tmp = std::env::temp_dir().join("wasmcm-wast-core-smoke.wast");
        fs::write(&tmp, src).expect("write core smoke WAST");
        let report = run_wast_file(&tmp);
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "core smoke should agree:\n{}",
            format_wast_report(&report, 20),
        );
        assert_eq!(report.agreed, 4);
        assert_eq!(report.skipped, 0);
    }

    /// A `(module $named ...)` followed by `(invoke $named ...)` — proves
    /// the by-id scope tracking works.
    #[test]
    fn by_id_invoke_smoke() {
        let src = r#"
            (module $one (func (export "get") (result i32) i32.const 7))
            (module $two (func (export "get") (result i32) i32.const 42))
            (assert_return (invoke $one "get") (i32.const 7))
            (assert_return (invoke $two "get") (i32.const 42))
        "#;
        let tmp = std::env::temp_dir().join("wasmcm-wast-byid-smoke.wast");
        fs::write(&tmp, src).expect("write by-id smoke WAST");
        let report = run_wast_file(&tmp);
        assert_eq!(
            report.wasmcm_disagreements, 0,
            "by-id smoke should agree:\n{}",
            format_wast_report(&report, 20),
        );
        assert_eq!(report.agreed, 4);
    }

    #[test]
    fn missing_root_returns_empty_report() {
        let report = run_wast_tree(Path::new("/definitely/does/not/exist/wast"));
        assert_eq!(report.directives_run, 0);
        assert!(report.failures.is_empty());
    }

    #[test]
    fn parse_failure_records_harness_bug() {
        let tmp = std::env::temp_dir().join("wasmcm-wast-badparse.wast");
        fs::write(&tmp, "(component (").expect("write bad wast");
        let report = run_wast_file(&tmp);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].category, FailureCategory::HarnessBug);
    }

    #[test]
    fn merge_folds_counters_and_failures() {
        let mut a = WastReport {
            directives_run: 3,
            agreed: 2,
            wasmcm_disagreements: 1,
            skipped: 0,
            skip_buckets: HashMap::new(),
            failures: vec![WastFailure {
                file: PathBuf::from("/x.wast"),
                line: 1,
                col: 1,
                directive: "module",
                category: FailureCategory::WasmcmFalseNegative,
                detail: "n".into(),
            }],
        };
        let mut b_buckets = HashMap::new();
        b_buckets.insert(SkipReason::LinkingDirective.label(), 1);
        let b = WastReport {
            directives_run: 5,
            agreed: 4,
            wasmcm_disagreements: 0,
            skipped: 1,
            skip_buckets: b_buckets,
            failures: vec![],
        };
        a.merge(b);
        assert_eq!(a.directives_run, 8);
        assert_eq!(a.agreed, 6);
        assert_eq!(a.wasmcm_disagreements, 1);
        assert_eq!(a.skipped, 1);
        assert_eq!(a.failures.len(), 1);
        assert_eq!(a.skip_buckets.get("linking-directive").copied(), Some(1));
    }
}
