//! Differential-testing harness.
//!
//! For every `.wasm` component under a fixture root, run WasmCM's
//! parser + validator side-by-side with a reference oracle (initially
//! `wasmparser::Validator`; extended to full Wasmtime Component
//! execution at Milestones 3+), and confirm they agree on accept /
//! reject.
//!
//! See `tests/README.md` for the corpus story and
//! `docs/milestones/M1-parser-validator-ir.md` for the M1 exit
//! criterion this harness discharges.
//!
//! The [`oracle`] submodule adds a native Wasmtime Component-Model
//! execution helper. That is the M3+ ground truth for *execution*
//! parity — separate from the parse/validate parity checks in this
//! module — and is intentionally kept in the differential harness
//! rather than an adapter crate so `adapters/wasmtime-core` can stay
//! component-model-free per ADR-002.

pub mod harness;
pub mod oracle;
pub mod wast;

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::Runtime;

/// Outcome for a single fixture.
#[derive(Debug)]
pub enum Verdict {
    /// Both wasmcm and the oracle accepted the component.
    AgreedAccept,
    /// Both wasmcm and the oracle rejected the component.
    AgreedReject {
        /// Oracle's rejection message.
        oracle_msg: String,
        /// WasmCM's rejection message.
        wasmcm_msg: String,
    },
    /// Oracle accepted, wasmcm rejected — a false negative.
    Disagreed {
        /// Which side accepted.
        who_accepted: &'static str,
        /// The other side's rejection message.
        rejected_msg: String,
    },
    /// Fixture could not be read from disk.
    Io(std::io::Error),
}

/// Compare wasmcm vs the oracle on one file.
///
/// # Errors
///
/// Returns `Verdict::Io` if the fixture cannot be read.
#[must_use]
pub fn compare_one(path: &Path) -> Verdict {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => return Verdict::Io(e),
    };
    let oracle = run_oracle(&bytes);
    let wasmcm = run_wasmcm(&bytes);
    match (oracle, wasmcm) {
        (Ok(()), Ok(())) => Verdict::AgreedAccept,
        (Err(o), Err(w)) => Verdict::AgreedReject {
            oracle_msg: o,
            wasmcm_msg: w,
        },
        (Ok(()), Err(w)) => Verdict::Disagreed {
            who_accepted: "oracle",
            rejected_msg: w,
        },
        (Err(o), Ok(())) => Verdict::Disagreed {
            who_accepted: "wasmcm",
            rejected_msg: o,
        },
    }
}

/// Reference oracle. For Milestone 1, `wasmparser::Validator` configured
/// against WasmCM's own v0.1 feature set is sufficient — it is the same
/// code path wit-component and Wasmtime use for CM decoding + validation.
/// Milestones 3+ replace this with full Wasmtime Component execution.
///
/// The oracle deliberately uses [`wasmcm_validator::v01_features`] so we
/// test parity within the exact CM subset WasmCM claims to support.
/// A bare `WasmFeatures::default()` would over- or under-restrict
/// (see `docs/milestones/m1-corpus-sweep.md` §C1 for the nested-names
/// false positives that motivated aligning here).
fn run_oracle(bytes: &[u8]) -> Result<(), String> {
    let features = wasmcm_validator::v01_features();
    let mut v = wasmparser::Validator::new_with_features(features);
    v.validate_all(bytes)
        .map(|_types| ())
        .map_err(|e| e.to_string())
}

/// WasmCM's own parse + validate path. Both must succeed for a
/// component to be considered accepted; either failing is a
/// wasmcm-side rejection.
fn run_wasmcm(bytes: &[u8]) -> Result<(), String> {
    wasmcm_parser::parse(bytes).map_err(|e| format!("parse: {e}"))?;
    let mut sink = wasmcm_validator::BailSink;
    wasmcm_validator::validate(bytes, &mut sink).map_err(|e| format!("validate: {e}"))?;
    Ok(())
}

/// Per-file verdict emitted by [`run_corpus`], enriched with the
/// path and enough context to triage large sweeps.
#[derive(Debug)]
pub enum CorpusVerdict {
    /// Both sides accepted.
    AgreedAccept {
        /// The fixture path.
        path: PathBuf,
    },
    /// Both sides rejected (fixture is not under an `expect-reject/`
    /// path segment, so this is an "incidental" agreement — e.g. an
    /// oracle-specific corpus item that neither implementation groks).
    AgreedReject {
        /// The fixture path.
        path: PathBuf,
        /// Oracle's rejection message.
        oracle_msg: String,
        /// WasmCM's rejection message.
        wasmcm_msg: String,
    },
    /// Both sides rejected, and the fixture lives under an
    /// `expect-reject/` path segment — this is the SUCCESS case for
    /// negative-corpus fixtures.
    AgreedRejectExpected {
        /// The fixture path.
        path: PathBuf,
        /// Oracle's rejection message.
        oracle_msg: String,
        /// WasmCM's rejection message.
        wasmcm_msg: String,
    },
    /// Oracle accepted, wasmcm rejected — a false negative in wasmcm.
    WasmcmFalseNegative {
        /// The fixture path.
        path: PathBuf,
        /// Confirmation that the oracle accepted (unit — kept as a
        /// named field for readability in match arms and reports).
        oracle_ok: (),
        /// WasmCM's rejection message.
        wasmcm_err: String,
    },
    /// Oracle rejected, wasmcm accepted — a false positive in wasmcm.
    WasmcmFalsePositive {
        /// The fixture path.
        path: PathBuf,
        /// Oracle's rejection message.
        oracle_err: String,
        /// Confirmation that wasmcm accepted.
        wasmcm_ok: (),
    },
    /// I/O error while reading the fixture.
    IoError {
        /// The fixture path.
        path: PathBuf,
        /// String form of the underlying I/O error (kept as a String
        /// so the enum stays `Debug`-friendly and cheaply cloneable
        /// for reports).
        error: String,
    },
}

/// Aggregate totals for a corpus sweep.
#[derive(Debug, Default, Clone, Copy)]
pub struct CorpusTotals {
    /// Files where both sides accepted.
    pub accept: usize,
    /// Files where both sides rejected outside an `expect-reject/`
    /// path segment.
    pub reject: usize,
    /// Files where both sides rejected under an `expect-reject/` path
    /// segment (the intended outcome for negative fixtures).
    pub expected_reject: usize,
    /// Oracle-accept, wasmcm-reject count.
    pub false_neg: usize,
    /// Oracle-reject, wasmcm-accept count.
    pub false_pos: usize,
    /// Files that could not be read.
    pub io: usize,
}

/// Full report returned by [`run_corpus`]: totals plus the actual
/// disagreement records for triage. Agreements are only summarised in
/// totals — keeping them out of `disagreements` keeps the report small
/// on very large corpora.
#[derive(Debug, Default)]
pub struct CorpusReport {
    /// Rolled-up counts.
    pub totals: CorpusTotals,
    /// Every non-agreeing verdict, in walk order. Includes false
    /// negatives, false positives, and I/O errors. Agreements
    /// (accept, incidental reject, expected reject) are counted in
    /// `totals` but not stored here.
    pub disagreements: Vec<CorpusVerdict>,
}

/// Walk `root` recursively, comparing every `.wasm` file with the
/// oracle, and return a categorised report.
///
/// `expect-reject/` path segments are treated as negative fixtures:
/// a `both rejected` outcome for such files is counted as
/// `expected_reject` rather than `reject`.
///
/// If `root` does not exist or contains no `.wasm` files, the report
/// is returned empty.
#[must_use]
pub fn run_corpus(root: &Path) -> CorpusReport {
    let mut report = CorpusReport::default();
    let mut files = Vec::new();
    walk_wasms_into(root, &mut files);
    // Stable ordering — required for idempotent output across runs.
    files.sort();
    for path in files {
        let expects_reject = has_expect_reject_segment(&path);
        match compare_one(&path) {
            Verdict::AgreedAccept => {
                report.totals.accept += 1;
            }
            Verdict::AgreedReject { .. } => {
                // Agreements are counted in `totals` but not stored in
                // `disagreements` — keeping the report small on very
                // large corpora is the main design constraint.
                if expects_reject {
                    report.totals.expected_reject += 1;
                } else {
                    report.totals.reject += 1;
                }
            }
            Verdict::Disagreed {
                who_accepted,
                rejected_msg,
            } => match who_accepted {
                "oracle" => {
                    report.totals.false_neg += 1;
                    report
                        .disagreements
                        .push(CorpusVerdict::WasmcmFalseNegative {
                            path,
                            oracle_ok: (),
                            wasmcm_err: rejected_msg,
                        });
                }
                "wasmcm" => {
                    report.totals.false_pos += 1;
                    report
                        .disagreements
                        .push(CorpusVerdict::WasmcmFalsePositive {
                            path,
                            oracle_err: rejected_msg,
                            wasmcm_ok: (),
                        });
                }
                _ => unreachable!("compare_one only produces oracle/wasmcm as accepters"),
            },
            Verdict::Io(e) => {
                report.totals.io += 1;
                report.disagreements.push(CorpusVerdict::IoError {
                    path,
                    error: e.to_string(),
                });
            }
        }
    }
    report
}

/// Pretty-print a [`CorpusReport`] for triage. Disagreements of each
/// kind are capped at `cap_per_category` entries so output stays
/// manageable on very large corpora.
#[must_use]
#[allow(clippy::missing_panics_doc)] // writes to a String — infallible
pub fn format_report(report: &CorpusReport, cap_per_category: usize) -> String {
    let t = &report.totals;
    let mut out = String::new();
    let total = t.accept + t.reject + t.expected_reject + t.false_neg + t.false_pos + t.io;
    writeln!(
        out,
        "Corpus totals ({total} files): accept={} reject={} expected_reject={} \
         wasmcm_false_neg={} wasmcm_false_pos={} io={}",
        t.accept, t.reject, t.expected_reject, t.false_neg, t.false_pos, t.io,
    )
    .unwrap();

    let mut false_neg = Vec::new();
    let mut false_pos = Vec::new();
    let mut io_err = Vec::new();
    for v in &report.disagreements {
        match v {
            CorpusVerdict::WasmcmFalseNegative { .. } => false_neg.push(v),
            CorpusVerdict::WasmcmFalsePositive { .. } => false_pos.push(v),
            CorpusVerdict::IoError { .. } => io_err.push(v),
            // Agreements are not stored in `disagreements`; the arms
            // exist so exhaustiveness is enforced at compile time.
            CorpusVerdict::AgreedAccept { .. }
            | CorpusVerdict::AgreedReject { .. }
            | CorpusVerdict::AgreedRejectExpected { .. } => {}
        }
    }

    write_category(
        &mut out,
        "wasmcm false negatives (oracle accepts, wasmcm rejects)",
        &false_neg,
        cap_per_category,
    );
    write_category(
        &mut out,
        "wasmcm false positives (oracle rejects, wasmcm accepts)",
        &false_pos,
        cap_per_category,
    );
    write_category(&mut out, "I/O errors", &io_err, cap_per_category);
    out
}

fn write_category(out: &mut String, heading: &str, entries: &[&CorpusVerdict], cap: usize) {
    if entries.is_empty() {
        return;
    }
    writeln!(
        out,
        "\n{heading}: {} entr{}",
        entries.len(),
        if entries.len() == 1 { "y" } else { "ies" }
    )
    .unwrap();
    for v in entries.iter().take(cap) {
        match v {
            CorpusVerdict::WasmcmFalseNegative {
                path, wasmcm_err, ..
            } => {
                writeln!(out, "  - {}\n      wasmcm: {}", path.display(), wasmcm_err).unwrap();
            }
            CorpusVerdict::WasmcmFalsePositive {
                path, oracle_err, ..
            } => {
                writeln!(out, "  - {}\n      oracle: {}", path.display(), oracle_err).unwrap();
            }
            CorpusVerdict::IoError { path, error } => {
                writeln!(out, "  - {}: {}", path.display(), error).unwrap();
            }
            CorpusVerdict::AgreedAccept { .. }
            | CorpusVerdict::AgreedReject { .. }
            | CorpusVerdict::AgreedRejectExpected { .. } => {}
        }
    }
    if entries.len() > cap {
        writeln!(out, "  ... {} more elided", entries.len() - cap).unwrap();
    }
}

/// True if any path segment is exactly `expect-reject` (case-sensitive
/// — negative fixtures should always be named that way).
fn has_expect_reject_segment(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str() == std::ffi::OsStr::new("expect-reject"))
}

fn walk_wasms_into(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_wasms_into(&p, out);
        } else if p.extension().is_some_and(|x| x == "wasm") {
            out.push(p);
        }
    }
}

// -----------------------------------------------------------------------------
// M4 execution-parity harness.
//
// Separate from the M1 parse/validate parity above: this compares the
// *runtime output* of wasmcm-runtime + adapters/wasmtime-core against
// the wasmtime Component-API oracle in [`oracle`]. M3 covered only
// scalar Component-Model value types; M4 extends the vocabulary to the
// aggregate value types the canonical-ABI layer handles end-to-end
// (`string`, `list<T>`, `record`, `tuple`, `flags`, `enum`, `variant`,
// `option`, `result`). The wasmcm side still routes every call through
// [`RuntimeInstance::call_scalar_export`], so aggregate-signatured
// fixtures currently surface as `Disagreed` — the harness reports the
// mismatch verbatim rather than trying to fix it (that's a review-agent
// task, per the M4 milestone plan).
// -----------------------------------------------------------------------------

/// Verdict for a single call in [`execute_parity`].
///
/// Distinct from [`Verdict`] on purpose — parse/validate parity is a
/// boolean accept/reject question, execution parity has three arms
/// (agreed-ok, agreed-error, disagreed) and needs to carry the actual
/// values on the agree side so callers can pattern-match on them.
#[derive(Debug)]
pub enum ParityVerdict {
    /// Both sides ran the call to completion and produced the same
    /// scalar results, compared bit-exactly (float NaN payloads and
    /// integer bit patterns must match).
    AgreedResults {
        /// The values both sides returned. Only stored once —
        /// `AgreedResults` implies oracle == wasmcm on this vector.
        values: Vec<oracle::WitValue>,
    },
    /// Both sides errored. Error *messages* may differ (each side has
    /// its own error taxonomy) — this variant reports the pair without
    /// asserting textual equality.
    AgreedError {
        /// Oracle's error message.
        oracle_msg: String,
        /// WasmCM's error message.
        wasmcm_msg: String,
    },
    /// The two sides disagreed. Either one succeeded and the other
    /// errored, or both succeeded with different value vectors.
    Disagreed {
        /// Oracle outcome — `Ok(values)` or `Err(message)`.
        oracle: Result<Vec<oracle::WitValue>, String>,
        /// WasmCM outcome — `Ok(values)` or `Err(message)`.
        wasmcm: Result<Vec<oracle::WitValue>, String>,
    },
}

/// A fixture the M4 differential sweep runs end-to-end.
///
/// Adding a fixture is one entry in [`M4_EXECUTION_FIXTURES`] below.
/// Args and `expected` are supplied as owned `Vec` on the fly (rather
/// than `&'static`) so aggregate `WitValue`s — which allocate — can be
/// registered without unlocking an interior-mutable global. The
/// [`WitFixture::args`] / [`WitFixture::expected`] fields are boxed
/// closures returning a fresh clone per call, keeping the const table
/// itself allocation-free while the values it produces are as complex
/// as any Component-Model type.
pub struct WitFixture {
    /// Directory name under `tests/fixtures/`.
    pub fixture: &'static str,
    /// The component export to call.
    pub export: &'static str,
    /// Builder for the argument list. Called at test time so aggregate
    /// values can allocate freshly per iteration.
    pub args: fn() -> Vec<oracle::WitValue>,
    /// Builder for the expected result vector. `None` means the test
    /// only asserts oracle/wasmcm agreement (no reference-value pin);
    /// `Some(f)` runs the closure and pins the result bit-exactly.
    pub expected: Option<fn() -> Vec<oracle::WitValue>>,
    /// Known-failing M4 fixtures. `Some(reason)` means the sweep is
    /// aware this fixture disagrees today; the sweep records the
    /// disagreement but does not fail the test. Fixture flips to
    /// `None` once the underlying runtime bug is fixed and the sweep
    /// is expected to see `AgreedResults`.
    pub known_failing: Option<&'static str>,
}

/// The M4 execution differential set.
///
/// Ordering matches `tests/fixtures/`; entries labeled `scalar` reach
/// `call_scalar_export` end-to-end today, entries labeled `aggregate`
/// currently surface as `Disagreed` because the runtime rejects
/// aggregate signatures with `Unsupported` at M3+. Those disagreements
/// are the whole point of running the sweep — they mark the fixtures
/// that will "just start working" the moment `RuntimeInstance` gains
/// an aggregate-capable call path.
///
/// Fixtures deliberately NOT included:
///  * 00-empty — no exports to call.
///  * 11-two-modules — both scalar exports are covered below; the
///    fixture itself is registered under its own two entries.
pub const M4_EXECUTION_FIXTURES: &[WitFixture] = &[
    // ---- scalar coverage (should agree today) --------------------------
    // 01-scalar: `add: func(u32, u32) -> u32`. Baseline. 2 + 3 = 5.
    WitFixture {
        fixture: "01-scalar",
        export: "add",
        args: || vec![oracle::WitValue::U32(2), oracle::WitValue::U32(3)],
        expected: Some(|| vec![oracle::WitValue::U32(5)]),
        known_failing: None,
    },
    // 01-scalar: overflow / wraparound — u32::MAX + 1 wraps to 0. In
    // signed two's complement this is (-1) + 1 = 0, so the same
    // bit-level operation covers the "negative-signed" case the M3 P2
    // review flagged (only fixture available at M4 that admits this
    // shape is the u32 one).
    WitFixture {
        fixture: "01-scalar",
        export: "add",
        args: || vec![oracle::WitValue::U32(u32::MAX), oracle::WitValue::U32(1)],
        expected: Some(|| vec![oracle::WitValue::U32(0)]),
        known_failing: None,
    },
    // 01-scalar: signed-representation coverage. -5 + 3 = -2 as
    // signed; expressed here through the bit-equivalent u32 pattern
    // because the fixture signature is u32.
    WitFixture {
        fixture: "01-scalar",
        export: "add",
        args: || {
            vec![
                oracle::WitValue::U32((-5_i32).cast_unsigned()),
                oracle::WitValue::U32(3),
            ]
        },
        expected: Some(|| vec![oracle::WitValue::U32((-2_i32).cast_unsigned())]),
        known_failing: None,
    },
    // 02-multi-param: `sum9: func(9 * u32) -> u32`. 1+2+…+9 = 45.
    WitFixture {
        fixture: "02-multi-param",
        export: "sum9",
        args: || {
            vec![
                oracle::WitValue::U32(1),
                oracle::WitValue::U32(2),
                oracle::WitValue::U32(3),
                oracle::WitValue::U32(4),
                oracle::WitValue::U32(5),
                oracle::WitValue::U32(6),
                oracle::WitValue::U32(7),
                oracle::WitValue::U32(8),
                oracle::WitValue::U32(9),
            ]
        },
        expected: Some(|| vec![oracle::WitValue::U32(45)]),
        known_failing: None,
    },
    // 11-two-modules: `compute: func() -> u32`. The core body is
    // `i32.const 42`. Exercises a second core module living alongside
    // the primary one — the wasmcm side has to keep both instance
    // handles alive and resolve the export against the correct one.
    WitFixture {
        fixture: "11-two-modules",
        export: "compute",
        args: Vec::new,
        expected: Some(|| vec![oracle::WitValue::U32(42)]),
        known_failing: None,
    },
    // 11-two-modules: `increment: func(n: u32) -> u32`. Lifts through
    // the second module. 7 + 1 = 8.
    WitFixture {
        fixture: "11-two-modules",
        export: "increment",
        args: || vec![oracle::WitValue::U32(7)],
        expected: Some(|| vec![oracle::WitValue::U32(8)]),
        known_failing: None,
    },
    // ---- aggregate coverage (currently DISAGREE at M4) ---------------
    // 03-string-in: `log: func(msg: string)`. Guest body is nop, no
    // results. The oracle lowers "hello" through cabi_realloc + memory.
    // Wasmcm will Unsupported until aggregate lift/lower lands.
    WitFixture {
        fixture: "03-string-in",
        export: "log",
        args: || vec![oracle::WitValue::Str("hello".into())],
        expected: None,
        known_failing: None,
    },
    // 04-string-out: `hello: func() -> string`. Guest returns i32.const 0
    // and reads a (ptr, len) pair from zeroed memory, so the oracle
    // sees an empty string. post-return runs after the lift.
    WitFixture {
        fixture: "04-string-out",
        export: "hello",
        args: Vec::new,
        expected: Some(|| vec![oracle::WitValue::Str(String::new())]),
        known_failing: None,
    },
    // 05-list: `sum: func(xs: list<u32>) -> u32`. Guest ignores the
    // list and returns 0 — we assert only that oracle and wasmcm agree
    // on that shape, not on any real "sum" semantics.
    WitFixture {
        fixture: "05-list",
        export: "sum",
        args: || {
            vec![oracle::WitValue::List(vec![
                oracle::WitValue::U32(1),
                oracle::WitValue::U32(2),
                oracle::WitValue::U32(3),
            ])]
        },
        expected: Some(|| vec![oracle::WitValue::U32(0)]),
        known_failing: None,
    },
    // 06-record: `translate: func(p: point) -> point`. Guest returns
    // an i32 pointer to zeroed memory; the record round-trips as
    // {x: 0.0, y: 0.0}. Field order tracks the declared order.
    WitFixture {
        fixture: "06-record",
        export: "translate",
        args: || {
            vec![oracle::WitValue::Record(vec![
                ("x".into(), oracle::WitValue::F32(1.0)),
                ("y".into(), oracle::WitValue::F32(2.0)),
            ])]
        },
        expected: Some(|| {
            vec![oracle::WitValue::Record(vec![
                ("x".into(), oracle::WitValue::F32(0.0)),
                ("y".into(), oracle::WitValue::F32(0.0)),
            ])]
        }),
        known_failing: None,
    },
    // 07-tuple: `swap: func(t: tuple<u32, string>) -> tuple<string, u32>`.
    // Guest returns a pointer into zeroed memory; result is
    // Tuple(Str(""), U32(0)).
    WitFixture {
        fixture: "07-tuple",
        export: "swap",
        args: || {
            vec![oracle::WitValue::Tuple(vec![
                oracle::WitValue::U32(42),
                oracle::WitValue::Str("hi".into()),
            ])]
        },
        expected: Some(|| {
            vec![oracle::WitValue::Tuple(vec![
                oracle::WitValue::Str(String::new()),
                oracle::WitValue::U32(0),
            ])]
        }),
        known_failing: None,
    },
    // 08-variant-option-result:
    // `process: func(s: status, hint: option<u32>) -> result<string, u32>`.
    // Guest returns pointer to zeroed memory. Discriminant 0 means the
    // ok arm, and the string reads as empty.
    WitFixture {
        fixture: "08-variant-option-result",
        export: "process",
        args: || {
            vec![
                oracle::WitValue::Variant {
                    case: "ok".into(),
                    payload: None,
                },
                oracle::WitValue::Option(None),
            ]
        },
        expected: Some(|| {
            vec![oracle::WitValue::Result(Ok(Some(Box::new(
                oracle::WitValue::Str(String::new()),
            ))))]
        }),
        known_failing: None,
    },
    // 09-flags-enum: `set-perm: func(p: perm)`. `perm` has `read`,
    // `write`, `exec`. Guest is nop, no result.
    WitFixture {
        fixture: "09-flags-enum",
        export: "set-perm",
        args: || vec![oracle::WitValue::Flags(vec!["read".into(), "write".into()])],
        expected: Some(Vec::new),
        known_failing: None,
    },
    // 09-flags-enum: `set-color: func(c: color)`. `color` has `red`,
    // `green`, `blue`. Guest is nop, no result.
    WitFixture {
        fixture: "09-flags-enum",
        export: "set-color",
        args: || vec![oracle::WitValue::Enum("green".into())],
        expected: Some(Vec::new),
        known_failing: None,
    },
    // 10-nested-records: `process: func(items: list<outer>)`. Exercises
    // record-in-record round trip on the param side (result is void).
    WitFixture {
        fixture: "10-nested-records",
        export: "process",
        args: || {
            vec![oracle::WitValue::List(vec![oracle::WitValue::Record(
                vec![
                    ("id".into(), oracle::WitValue::U32(1)),
                    (
                        "payload".into(),
                        oracle::WitValue::Record(vec![
                            ("a".into(), oracle::WitValue::U32(2)),
                            ("b".into(), oracle::WitValue::U32(3)),
                        ]),
                    ),
                ],
            )])]
        },
        expected: Some(Vec::new),
        known_failing: None,
    },
    // 13-composition: `use-greet: func() -> string`. The outer
    // component wraps a producer and consumer nested component and
    // wires the producer's `greet` export into the consumer's `greet`
    // import via `(with ...)`. The wasmtime oracle instantiates and
    // runs this end-to-end, returning `Str("world")` — that's what
    // the consumer's own core func lays out; the greet-through-consumer
    // canon-lower path is deferred so this fixture stays focused on
    // composition wiring.
    //
    // M7 close: wasmcm now materialises the nested component
    // instances, resolves the outer alias chain, and delegates
    // `use-greet` through the consumer's canon lift, matching the
    // oracle end-to-end.
    WitFixture {
        fixture: "13-composition",
        export: "use-greet",
        args: Vec::new,
        expected: Some(|| vec![oracle::WitValue::Str("world".into())]),
        known_failing: None,
    },
];

/// Run one call through the wasmtime Component-API oracle *and* the
/// wasmcm-runtime + wasmtime-core adapter stack, and classify the
/// pair of outcomes as [`ParityVerdict`].
///
/// Both sides are handed the *same* fixture bytes. The oracle runs
/// wasmtime's native component instantiation; the wasmcm side runs
/// `wasmcm_parser::parse` → `Runtime::instantiate` →
/// `RuntimeInstance::call_scalar_export`.
///
/// `AgreedError` intentionally does not textually compare the two
/// error messages — each side has its own error taxonomy (`OracleError`
/// vs `RuntimeError`) and strict string equality would be too brittle.
/// A finer-grained comparison can layer on top of this API.
///
/// The oracle supports the full M4 aggregate vocabulary (`string`,
/// `list<T>`, `record`, `tuple`, `flags`, `enum`, `variant`, `option`,
/// `result`). The wasmcm side still routes through `call_scalar_export`
/// today, which rejects aggregate signatures with `Unsupported`; those
/// aggregate fixtures currently produce a `Disagreed` verdict. Fixing
/// that is a runtime task, not a harness task.
#[must_use]
pub fn execute_parity(
    component_bytes: &[u8],
    func_name: &str,
    args: &[oracle::WitValue],
) -> ParityVerdict {
    let oracle_result: Result<Vec<oracle::WitValue>, String> =
        oracle::execute_export(component_bytes, func_name, args).map_err(|e| e.to_string());
    let wasmcm_result: Result<Vec<oracle::WitValue>, String> =
        run_wasmcm_call(component_bytes, func_name, args);

    match (&oracle_result, &wasmcm_result) {
        (Ok(o), Ok(w)) => {
            if wit_lists_equal(o, w) {
                ParityVerdict::AgreedResults { values: o.clone() }
            } else {
                ParityVerdict::Disagreed {
                    oracle: oracle_result,
                    wasmcm: wasmcm_result,
                }
            }
        }
        (Err(oe), Err(we)) => ParityVerdict::AgreedError {
            oracle_msg: oe.clone(),
            wasmcm_msg: we.clone(),
        },
        (Ok(_), Err(_)) | (Err(_), Ok(_)) => ParityVerdict::Disagreed {
            oracle: oracle_result,
            wasmcm: wasmcm_result,
        },
    }
}

// ─── Phase 6.8.c — three-way parity with the wasmos-backed provider ─
//
// A parallel oracle on top of `hosts/wasmos` (WasmosComponentRuntime)
// running through `wasmos-runtime-wasmtime-v48`. Cross-checks all
// three of:
//   1. wasmtime-native (via `oracle::execute_export`)
//   2. wasmcm-portable (via `run_wasmcm_call`)
//   3. wasmos-backed (via `run_wasmos_call` — this addition)
//
// The verdict is a superset of `ParityVerdict`. Any two-way
// disagreement records the pair; three-way agreement records the
// vector once.

/// Three-way verdict from [`execute_parity_three_way`]. `Agreed`
/// means all three sides agree (either all Ok with equal values, or
/// all Err); `Disagreed` reports each side's outcome so triage can
/// see which side diverged.
///
/// Currently the wasmos-backed side always uses
/// wasmos-runtime-wasmtime-v48 as its execution backend, so `Ok`
/// disagreements between it and the oracle indicate genuine
/// wasmos-adapter bugs (the underlying wasmtime is the same
/// version). Cross-backend divergence (WAMR, browser) requires
/// separate three-way runs — one per backend — which the
/// `wasmos-backed` feature toggle would gate.
#[cfg(feature = "wasmos-backed")]
#[derive(Debug)]
pub enum TripleParityVerdict {
    /// All three sides ran the call to completion + produced the
    /// same result vector, bit-exactly.
    AgreedResults {
        /// Values all three sides returned.
        values: Vec<oracle::WitValue>,
    },
    /// All three sides errored. Messages may differ across
    /// taxonomies; this variant preserves each side's text.
    AgreedError {
        /// Wasmtime component-API error message.
        oracle_msg: String,
        /// Wasmcm-portable error message.
        wasmcm_msg: String,
        /// Wasmos-backed error message.
        wasmos_msg: String,
    },
    /// At least two sides disagreed. Each field carries that side's
    /// outcome verbatim.
    Disagreed {
        /// Oracle outcome — Ok(values) or Err(message).
        oracle: Result<Vec<oracle::WitValue>, String>,
        /// Wasmcm-portable outcome.
        wasmcm: Result<Vec<oracle::WitValue>, String>,
        /// Wasmos-backed outcome.
        wasmos: Result<Vec<oracle::WitValue>, String>,
    },
}

/// Run one call through all three execution paths (wasmtime-native
/// oracle + wasmcm-portable + wasmos-backed). See
/// [`TripleParityVerdict`] for the outcome shape.
///
/// # Rationale
///
/// The two-way [`execute_parity`] catches wasmcm-portable
/// regressions against the wasmtime oracle. The three-way check
/// also catches wasmos-adapter regressions — the ADR-014 provider
/// backed by `wasmos_runtime_api::Runtime`. When all three agree,
/// the wasmos abstraction preserves correctness across the added
/// indirection; when only wasmos disagrees, the adapter or the
/// underlying wasmos runtime added a bug.
///
/// # Import handling
///
/// Both the wasmos-backed and wasmcm-portable paths run the
/// component with **empty imports** (same as the oracle). Fixtures
/// that import anything error out on all three sides.
#[cfg(feature = "wasmos-backed")]
#[must_use]
pub fn execute_parity_three_way(
    component_bytes: &[u8],
    func_name: &str,
    args: &[oracle::WitValue],
) -> TripleParityVerdict {
    let oracle_result =
        oracle::execute_export(component_bytes, func_name, args).map_err(|e| e.to_string());
    let wasmcm_result = run_wasmcm_call(component_bytes, func_name, args);
    let wasmos_result = run_wasmos_call(component_bytes, func_name, args);

    // Success across all three → check bit-exact value equality.
    if let (Ok(o), Ok(w), Ok(m)) = (&oracle_result, &wasmcm_result, &wasmos_result) {
        if wit_lists_equal(o, w) && wit_lists_equal(o, m) {
            return TripleParityVerdict::AgreedResults { values: o.clone() };
        }
    }

    // Error across all three → agree at the error level (each side
    // has its own taxonomy; we don't compare strings).
    if let (Err(oe), Err(we), Err(me)) = (&oracle_result, &wasmcm_result, &wasmos_result) {
        return TripleParityVerdict::AgreedError {
            oracle_msg: oe.clone(),
            wasmcm_msg: we.clone(),
            wasmos_msg: me.clone(),
        };
    }

    TripleParityVerdict::Disagreed {
        oracle: oracle_result,
        wasmcm: wasmcm_result,
        wasmos: wasmos_result,
    }
}

/// Drive one call through the wasmos-backed provider stack.
///
/// The wasmos-backed path uses:
///   * [`wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime`] as the
///     execution backend — same wasmtime crate the oracle uses, so
///     any divergence between them means the wasmos abstraction
///     itself added a bug (not a runtime backend difference).
///   * [`wasmcm_host_wasmos::WasmosComponentRuntime`] as the ADR-014
///     provider layer — implements
///     `wasmcm_runtime_api::ComponentRuntime` by delegating to the
///     wasmos runtime under the hood.
///
/// The returned message on the error path is prefixed with the
/// stage that failed (`wasmos-setup:`, `wasmos-compile:`,
/// `wasmos-instantiate:`, `wasmos-get-export:`, `wasmos-call:`,
/// `wasmos-convert:`) so triage can see which layer diverged.
#[cfg(feature = "wasmos-backed")]
fn run_wasmos_call(
    bytes: &[u8],
    func_name: &str,
    args: &[oracle::WitValue],
) -> Result<Vec<oracle::WitValue>, String> {
    use wasmcm_host_wasmos::WasmosComponentRuntime;
    use wasmcm_runtime_api::{ComponentRuntime, ComponentValue as ApiValue, ImportBag};
    use wasmos_runtime_api::RuntimeConfig;
    use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

    let backend = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .map_err(|e| format!("wasmos-setup: {e}"))?;
    let mut provider =
        WasmosComponentRuntime::from_runtime(backend).map_err(|e| format!("wasmos-setup: {e}"))?;

    let component = provider
        .compile(bytes)
        .map_err(|e| format!("wasmos-compile: {e}"))?;

    let bag = ImportBag::new();
    let inst = provider
        .instantiate(&component, &bag)
        .map_err(|e| format!("wasmos-instantiate: {e}"))?;

    let f = provider
        .get_export(&inst, func_name)
        .map_err(|e| format!("wasmos-get-export: {e}"))?;

    // Note: uses wasmcm_runtime_api::ComponentValue (23 arms), NOT
    // the wasmcm_canonical::ComponentValue used by run_wasmcm_call.
    // The two share the WIT canonical-ABI shape but differ in
    // wire-level details (e.g. Str vs String, resource-handle
    // representation). Local wit→api converter defined below.
    let cm_args: Vec<ApiValue> = args.iter().map(wit_value_to_api_component_value).collect();
    let results = provider
        .call(&f, cm_args.as_slice())
        .map_err(|e| format!("wasmos-call: {e}"))?;

    results
        .iter()
        .map(|v| api_component_value_to_wit_value(v).map_err(|m| format!("wasmos-convert: {m}")))
        .collect()
}

/// Convert an oracle-side [`oracle::WitValue`] into
/// [`wasmcm_runtime_api::ComponentValue`] (used by the wasmos-backed
/// provider). Sibling to [`wit_value_to_component_value`] which
/// targets [`wasmcm_canonical::ComponentValue`] for the
/// wasmcm-portable path.
///
/// The `Enum` and `Variant` arms fill in `case_index = 0` for the
/// same reason as the canonical converter — the wire value doesn't
/// carry the discriminant number.
#[cfg(feature = "wasmos-backed")]
fn wit_value_to_api_component_value(v: &oracle::WitValue) -> wasmcm_runtime_api::ComponentValue {
    use wasmcm_runtime_api::ComponentValue as A;
    match v {
        oracle::WitValue::Bool(x) => A::Bool(*x),
        oracle::WitValue::S8(x) => A::S8(*x),
        oracle::WitValue::U8(x) => A::U8(*x),
        oracle::WitValue::S16(x) => A::S16(*x),
        oracle::WitValue::U16(x) => A::U16(*x),
        oracle::WitValue::S32(x) => A::S32(*x),
        oracle::WitValue::U32(x) => A::U32(*x),
        oracle::WitValue::S64(x) => A::S64(*x),
        oracle::WitValue::U64(x) => A::U64(*x),
        oracle::WitValue::F32(x) => A::F32(*x),
        oracle::WitValue::F64(x) => A::F64(*x),
        oracle::WitValue::Char(x) => A::Char(*x),
        oracle::WitValue::Str(s) => A::String(s.clone()),
        oracle::WitValue::List(elems) => {
            A::List(elems.iter().map(wit_value_to_api_component_value).collect())
        }
        oracle::WitValue::Record(fields) => A::Record(
            fields
                .iter()
                .map(|(n, v)| (n.clone(), wit_value_to_api_component_value(v)))
                .collect(),
        ),
        oracle::WitValue::Tuple(elems) => {
            A::Tuple(elems.iter().map(wit_value_to_api_component_value).collect())
        }
        oracle::WitValue::Variant { case, payload } => A::Variant {
            case: case.clone(),
            case_index: 0,
            payload: payload
                .as_ref()
                .map(|p| Box::new(wit_value_to_api_component_value(p))),
        },
        oracle::WitValue::Enum(case) => A::Enum {
            case: case.clone(),
            case_index: 0,
        },
        oracle::WitValue::Option(inner) => A::Option(
            inner
                .as_ref()
                .map(|v| Box::new(wit_value_to_api_component_value(v))),
        ),
        oracle::WitValue::Result(res) => A::Result(match res {
            Ok(inner) => Ok(inner
                .as_ref()
                .map(|v| Box::new(wit_value_to_api_component_value(v)))),
            Err(inner) => Err(inner
                .as_ref()
                .map(|v| Box::new(wit_value_to_api_component_value(v)))),
        }),
        oracle::WitValue::Flags(labels) => A::Flags(labels.clone()),
    }
}

/// Convert a [`wasmcm_runtime_api::ComponentValue`] back into an
/// oracle-side [`oracle::WitValue`]. Sibling to
/// [`component_value_to_wit_value`] targeting the canonical
/// ComponentValue. Errors on arms outside the M4 differential
/// vocabulary (resource handles).
#[cfg(feature = "wasmos-backed")]
fn api_component_value_to_wit_value(
    v: &wasmcm_runtime_api::ComponentValue,
) -> Result<oracle::WitValue, String> {
    use wasmcm_runtime_api::ComponentValue as A;
    Ok(match v {
        A::Bool(x) => oracle::WitValue::Bool(*x),
        A::S8(x) => oracle::WitValue::S8(*x),
        A::U8(x) => oracle::WitValue::U8(*x),
        A::S16(x) => oracle::WitValue::S16(*x),
        A::U16(x) => oracle::WitValue::U16(*x),
        A::S32(x) => oracle::WitValue::S32(*x),
        A::U32(x) => oracle::WitValue::U32(*x),
        A::S64(x) => oracle::WitValue::S64(*x),
        A::U64(x) => oracle::WitValue::U64(*x),
        A::F32(x) => oracle::WitValue::F32(*x),
        A::F64(x) => oracle::WitValue::F64(*x),
        A::Char(x) => oracle::WitValue::Char(*x),
        A::String(s) => oracle::WitValue::Str(s.clone()),
        A::List(elems) => oracle::WitValue::List(
            elems
                .iter()
                .map(api_component_value_to_wit_value)
                .collect::<Result<_, _>>()?,
        ),
        A::Record(fields) => oracle::WitValue::Record(
            fields
                .iter()
                .map(|(n, v)| api_component_value_to_wit_value(v).map(|w| (n.clone(), w)))
                .collect::<Result<_, _>>()?,
        ),
        A::Tuple(elems) => oracle::WitValue::Tuple(
            elems
                .iter()
                .map(api_component_value_to_wit_value)
                .collect::<Result<_, _>>()?,
        ),
        A::Variant { case, payload, .. } => oracle::WitValue::Variant {
            case: case.clone(),
            payload: payload
                .as_ref()
                .map(|p| api_component_value_to_wit_value(p).map(Box::new))
                .transpose()?,
        },
        A::Enum { case, .. } => oracle::WitValue::Enum(case.clone()),
        A::Option(inner) => oracle::WitValue::Option(
            inner
                .as_ref()
                .map(|v| api_component_value_to_wit_value(v).map(Box::new))
                .transpose()?,
        ),
        A::Result(res) => oracle::WitValue::Result(match res {
            Ok(inner) => Ok(inner
                .as_ref()
                .map(|v| api_component_value_to_wit_value(v).map(Box::new))
                .transpose()?),
            Err(inner) => Err(inner
                .as_ref()
                .map(|v| api_component_value_to_wit_value(v).map(Box::new))
                .transpose()?),
        }),
        A::Flags(labels) => oracle::WitValue::Flags(labels.clone()),
        A::Own(_) | A::Borrow(_) => {
            return Err(format!(
            "resource-handle ComponentValue arms are outside the M4 differential vocabulary: {}",
            v.kind_str()
        ))
        }
        // ComponentValue is #[non_exhaustive] — future arms
        // (streams, futures, etc.) surface as a converter error
        // rather than silently mismatch.
        _ => {
            return Err(format!(
                "ComponentValue arm `{}` not yet handled by wasmos-side differential converter",
                v.kind_str()
            ))
        }
    })
}

/// Drive one call through wasmcm's own stack. The returned message on
/// the error path is prefixed with the stage that failed
/// (`parse:`, `engine:`, `instantiate:`, `call:`, `convert:`) so
/// triage can see at a glance where the divergence started.
///
/// Aggregate arguments are converted into [`ComponentValue`]s so the
/// runtime *could* accept them the moment its call path grows past
/// scalar-only. Today, `call_scalar_export` rejects aggregate
/// signatures with `Unsupported` before ever consuming the args — the
/// aggregate branches of [`wit_value_to_component_value`] are dead
/// code at runtime but keep the conversion function total.
fn run_wasmcm_call(
    bytes: &[u8],
    func_name: &str,
    args: &[oracle::WitValue],
) -> Result<Vec<oracle::WitValue>, String> {
    let component = wasmcm_parser::parse(bytes).map_err(|e| format!("parse: {e}"))?;
    let engine = WasmtimeCoreEngine::new().map_err(|e| format!("engine: {e}"))?;
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .map_err(|e| format!("instantiate: {e}"))?;
    let cm_args: Vec<ComponentValue> = args.iter().map(wit_value_to_component_value).collect();
    let results = inst
        .call_export(rt.engine_mut(), func_name, &cm_args)
        .map_err(|e| format!("call: {e}"))?;
    results
        .iter()
        .map(|v| component_value_to_wit_value(v).map_err(|m| format!("convert: {m}")))
        .collect()
}

/// Convert an oracle-side [`oracle::WitValue`] into a canonical-ABI
/// [`ComponentValue`]. Total across every M4 arm — the runtime is what
/// draws the "scalar-only for now" line, not the value converter.
///
/// The `Enum` and `Variant` arms fill in `case_index = 0` because the
/// oracle-side value does not carry the discriminant number (wasmtime's
/// `Val::Enum` / `Val::Variant` are string-keyed). This does not
/// affect any test today — call paths that would consume the index
/// are gated behind aggregate signatures the runtime rejects up front.
/// The instant the runtime learns to lower aggregates, this converter
/// will need a type-directed pass to resolve the real index; a
/// review agent will pick that up.
fn wit_value_to_component_value(s: &oracle::WitValue) -> ComponentValue {
    match s {
        oracle::WitValue::Bool(x) => ComponentValue::Bool(*x),
        oracle::WitValue::S8(x) => ComponentValue::S8(*x),
        oracle::WitValue::U8(x) => ComponentValue::U8(*x),
        oracle::WitValue::S16(x) => ComponentValue::S16(*x),
        oracle::WitValue::U16(x) => ComponentValue::U16(*x),
        oracle::WitValue::S32(x) => ComponentValue::S32(*x),
        oracle::WitValue::U32(x) => ComponentValue::U32(*x),
        oracle::WitValue::S64(x) => ComponentValue::S64(*x),
        oracle::WitValue::U64(x) => ComponentValue::U64(*x),
        oracle::WitValue::F32(x) => ComponentValue::F32(*x),
        oracle::WitValue::F64(x) => ComponentValue::F64(*x),
        oracle::WitValue::Char(x) => ComponentValue::Char(*x),
        oracle::WitValue::Str(s) => ComponentValue::Str(s.clone()),
        oracle::WitValue::List(elems) => {
            ComponentValue::List(elems.iter().map(wit_value_to_component_value).collect())
        }
        oracle::WitValue::Record(fields) => ComponentValue::Record(
            fields
                .iter()
                .map(|(n, v)| (n.clone(), wit_value_to_component_value(v)))
                .collect(),
        ),
        oracle::WitValue::Tuple(elems) => {
            ComponentValue::Tuple(elems.iter().map(wit_value_to_component_value).collect())
        }
        oracle::WitValue::Flags(labels) => ComponentValue::Flags(labels.clone()),
        oracle::WitValue::Enum(case) => ComponentValue::Enum {
            case: case.clone(),
            case_index: 0,
        },
        oracle::WitValue::Variant { case, payload } => ComponentValue::Variant {
            case: case.clone(),
            case_index: 0,
            payload: payload
                .as_deref()
                .map(|p| Box::new(wit_value_to_component_value(p))),
        },
        oracle::WitValue::Option(opt) => ComponentValue::Option(
            opt.as_deref()
                .map(|p| Box::new(wit_value_to_component_value(p))),
        ),
        oracle::WitValue::Result(r) => ComponentValue::Result(match r {
            Ok(inner) => Ok(inner
                .as_deref()
                .map(|p| Box::new(wit_value_to_component_value(p)))),
            Err(inner) => Err(inner
                .as_deref()
                .map(|p| Box::new(wit_value_to_component_value(p)))),
        }),
    }
}

/// Convert a wasmcm-side [`ComponentValue`] back into an oracle-side
/// [`oracle::WitValue`]. Returns an error rather than panicking on
/// unrecognised arms — `ComponentValue` is `#[non_exhaustive]` and any
/// arm the harness has not yet learned to translate should surface as
/// a controlled `convert:` failure rather than crashing the sweep.
fn component_value_to_wit_value(v: &ComponentValue) -> Result<oracle::WitValue, String> {
    match v {
        ComponentValue::Bool(x) => Ok(oracle::WitValue::Bool(*x)),
        ComponentValue::S8(x) => Ok(oracle::WitValue::S8(*x)),
        ComponentValue::U8(x) => Ok(oracle::WitValue::U8(*x)),
        ComponentValue::S16(x) => Ok(oracle::WitValue::S16(*x)),
        ComponentValue::U16(x) => Ok(oracle::WitValue::U16(*x)),
        ComponentValue::S32(x) => Ok(oracle::WitValue::S32(*x)),
        ComponentValue::U32(x) => Ok(oracle::WitValue::U32(*x)),
        ComponentValue::S64(x) => Ok(oracle::WitValue::S64(*x)),
        ComponentValue::U64(x) => Ok(oracle::WitValue::U64(*x)),
        ComponentValue::F32(x) => Ok(oracle::WitValue::F32(*x)),
        ComponentValue::F64(x) => Ok(oracle::WitValue::F64(*x)),
        ComponentValue::Char(c) => Ok(oracle::WitValue::Char(*c)),
        ComponentValue::Str(s) => Ok(oracle::WitValue::Str(s.clone())),
        ComponentValue::List(elems) => Ok(oracle::WitValue::List(
            elems
                .iter()
                .map(component_value_to_wit_value)
                .collect::<Result<_, _>>()?,
        )),
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (n, v) in fields {
                out.push((n.clone(), component_value_to_wit_value(v)?));
            }
            Ok(oracle::WitValue::Record(out))
        }
        ComponentValue::Tuple(elems) => Ok(oracle::WitValue::Tuple(
            elems
                .iter()
                .map(component_value_to_wit_value)
                .collect::<Result<_, _>>()?,
        )),
        ComponentValue::Flags(labels) => Ok(oracle::WitValue::Flags(labels.clone())),
        ComponentValue::Enum { case, .. } => Ok(oracle::WitValue::Enum(case.clone())),
        ComponentValue::Variant { case, payload, .. } => Ok(oracle::WitValue::Variant {
            case: case.clone(),
            payload: match payload.as_deref() {
                Some(p) => Some(Box::new(component_value_to_wit_value(p)?)),
                None => None,
            },
        }),
        ComponentValue::Option(opt) => Ok(oracle::WitValue::Option(match opt.as_deref() {
            Some(p) => Some(Box::new(component_value_to_wit_value(p)?)),
            None => None,
        })),
        ComponentValue::Result(r) => Ok(oracle::WitValue::Result(match r {
            Ok(inner) => Ok(match inner.as_deref() {
                Some(p) => Some(Box::new(component_value_to_wit_value(p)?)),
                None => None,
            }),
            Err(inner) => Err(match inner.as_deref() {
                Some(p) => Some(Box::new(component_value_to_wit_value(p)?)),
                None => None,
            }),
        })),
        // #[non_exhaustive]: a ComponentValue arm added after this
        // conversion was last touched (M5's own aggregate additions,
        // for example) is a signal to grow the harness — surface it
        // as a controlled failure rather than crashing the sweep.
        _ => Err(format!(
            "ComponentValue kind {kind:?} not yet mirrored in WitValue",
            kind = v.kind_str(),
        )),
    }
}

/// Bit-exact comparison of two value vectors. Floats compare on
/// `to_bits()` per the NaN-preservation policy shared by
/// [`oracle::WitValue`] and [`ComponentValue`]. Aggregate arms compare
/// structurally, deferring float comparisons to `wit_eq` at the leaf.
fn wit_lists_equal(a: &[oracle::WitValue], b: &[oracle::WitValue]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| wit_eq(x, y))
}

/// Bit-exact value comparison. `WitValue` deliberately does not derive
/// `PartialEq` because float NaN semantics need spelling out (see the
/// type's own doc comment). We compare integer arms with `==`, float
/// arms with `to_bits()`, and aggregate arms structurally by recursing
/// through the same helper.
// The Str/Flags/Enum arms are structurally identical (`x == y` on
// owned data) but each stays a distinct arm because they carry
// meaningfully different types at the semantic level — collapsing them
// into `|` would obscure the intent for anyone doing feature-set
// audits against the M4 vocabulary table.
#[allow(clippy::match_same_arms)]
fn wit_eq(a: &oracle::WitValue, b: &oracle::WitValue) -> bool {
    use oracle::WitValue::{
        Bool, Char, Enum, Flags, List, Option as WOption, Record, Result as WResult, Str, Tuple,
        Variant, F32, F64, S16, S32, S64, S8, U16, U32, U64, U8,
    };
    match (a, b) {
        (Bool(x), Bool(y)) => x == y,
        (S8(x), S8(y)) => x == y,
        (U8(x), U8(y)) => x == y,
        (S16(x), S16(y)) => x == y,
        (U16(x), U16(y)) => x == y,
        (S32(x), S32(y)) => x == y,
        (U32(x), U32(y)) => x == y,
        (S64(x), S64(y)) => x == y,
        (U64(x), U64(y)) => x == y,
        (F32(x), F32(y)) => x.to_bits() == y.to_bits(),
        (F64(x), F64(y)) => x.to_bits() == y.to_bits(),
        (Char(x), Char(y)) => x == y,
        (Str(x), Str(y)) => x == y,
        (List(x), List(y)) | (Tuple(x), Tuple(y)) => wit_lists_equal(x, y),
        (Record(x), Record(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((xn, xv), (yn, yv))| xn == yn && wit_eq(xv, yv))
        }
        (Flags(x), Flags(y)) => x == y,
        (Enum(x), Enum(y)) => x == y,
        (
            Variant {
                case: xc,
                payload: xp,
            },
            Variant {
                case: yc,
                payload: yp,
            },
        ) => xc == yc && wit_opt_eq(xp.as_deref(), yp.as_deref()),
        (WOption(x), WOption(y)) => wit_opt_eq(x.as_deref(), y.as_deref()),
        (WResult(Ok(x)), WResult(Ok(y))) | (WResult(Err(x)), WResult(Err(y))) => {
            wit_opt_eq(x.as_deref(), y.as_deref())
        }
        _ => false,
    }
}

/// Helper: bit-exact equality on an `Option<&WitValue>`. Kept out of
/// `wit_eq` so the option / variant / result arms share one impl and
/// no arm has to remember to recurse the same way twice.
fn wit_opt_eq(a: Option<&oracle::WitValue>, b: Option<&oracle::WitValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => wit_eq(x, y),
        _ => false,
    }
}

/// Render a triage-friendly diff for a [`ParityVerdict::Disagreed`].
/// Kept out of `Display` on `ParityVerdict` on purpose — the enum's
/// derived `Debug` is fine for programmatic inspection; this helper is
/// what a human wants when they need to fix a mismatch.
#[must_use]
#[allow(clippy::missing_panics_doc)] // writes to String — infallible
pub fn format_parity_disagreement(
    fixture: &str,
    func_name: &str,
    args: &[oracle::WitValue],
    oracle_side: &Result<Vec<oracle::WitValue>, String>,
    wasmcm_side: &Result<Vec<oracle::WitValue>, String>,
) -> String {
    let mut out = String::new();
    writeln!(out, "parity disagreement on {fixture}::{func_name}").unwrap();
    writeln!(out, "  args:   {args:?}").unwrap();
    match oracle_side {
        Ok(v) => writeln!(out, "  oracle: Ok({v:?})").unwrap(),
        Err(e) => writeln!(out, "  oracle: Err({e})").unwrap(),
    }
    match wasmcm_side {
        Ok(v) => writeln!(out, "  wasmcm: Ok({v:?})").unwrap(),
        Err(e) => writeln!(out, "  wasmcm: Err({e})").unwrap(),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_fixtures_agree() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("fixtures");
        let mut disagreements = Vec::new();
        let mut files = Vec::new();
        walk_wasms_into(&root, &mut files);
        for entry in files {
            match compare_one(&entry) {
                Verdict::AgreedAccept | Verdict::AgreedReject { .. } => {}
                Verdict::Disagreed {
                    who_accepted,
                    rejected_msg,
                } => {
                    disagreements.push(format!(
                        "{}: {} accepted; other rejected: {}",
                        entry.display(),
                        who_accepted,
                        rejected_msg
                    ));
                }
                Verdict::Io(e) => panic!("io reading {}: {e}", entry.display()),
            }
        }
        assert!(
            disagreements.is_empty(),
            "{} disagreement(s):\n{}",
            disagreements.len(),
            disagreements.join("\n")
        );
    }

    #[test]
    fn external_corpus_agrees() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("corpus");
        // Corpus is an opt-in, out-of-tree drop. If it hasn't been
        // populated (`just fetch-corpus` hasn't been run yet), this
        // test is a no-op — we do NOT want CI to go red just because
        // the vendor directory is missing.
        if !root.exists() {
            return;
        }
        let report = run_corpus(&root);
        // Print totals so `cargo test -- --nocapture` records the
        // sweep numbers alongside the pass/fail signal. Cheap; no
        // per-file spam unless there are disagreements to render.
        let t = &report.totals;
        let total = t.accept + t.reject + t.expected_reject + t.false_neg + t.false_pos + t.io;
        println!(
            "corpus sweep: {total} files — accept={} reject={} expected_reject={} \
             false_neg={} false_pos={} io={}",
            t.accept, t.reject, t.expected_reject, t.false_neg, t.false_pos, t.io,
        );
        let ok = report.totals.false_neg == 0 && report.totals.false_pos == 0;
        assert!(
            ok,
            "external corpus disagreements:\n{}",
            format_report(&report, 20),
        );
    }

    #[test]
    fn run_corpus_on_missing_root_is_empty() {
        let report = run_corpus(Path::new("/definitely/does/not/exist/wasmcm-corpus"));
        assert_eq!(report.totals.accept, 0);
        assert_eq!(report.totals.reject, 0);
        assert_eq!(report.totals.expected_reject, 0);
        assert_eq!(report.totals.false_neg, 0);
        assert_eq!(report.totals.false_pos, 0);
        assert_eq!(report.totals.io, 0);
        assert!(report.disagreements.is_empty());
    }

    #[test]
    fn format_report_smoke() {
        let report = CorpusReport {
            totals: CorpusTotals {
                accept: 3,
                reject: 1,
                expected_reject: 2,
                false_neg: 1,
                false_pos: 1,
                io: 0,
            },
            disagreements: vec![
                CorpusVerdict::WasmcmFalseNegative {
                    path: PathBuf::from("/tmp/a.wasm"),
                    oracle_ok: (),
                    wasmcm_err: "parse: bad section".into(),
                },
                CorpusVerdict::WasmcmFalsePositive {
                    path: PathBuf::from("/tmp/b.wasm"),
                    oracle_err: "type mismatch".into(),
                    wasmcm_ok: (),
                },
            ],
        };
        let s = format_report(&report, 20);
        assert!(s.contains("Corpus totals (8 files)"));
        assert!(s.contains("false negatives"));
        assert!(s.contains("/tmp/a.wasm"));
        assert!(s.contains("false positives"));
        assert!(s.contains("/tmp/b.wasm"));
    }

    /// Resolve `tests/fixtures/<name>/component.wasm` from this
    /// crate's manifest dir. Shared between the M3 execution parity
    /// sweep and any future scalar-fixture test that lands in this
    /// module.
    fn fixture_component_path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("differential crate has a parent (`tests/`)")
            .join("fixtures")
            .join(name)
            .join("component.wasm")
    }

    /// M4 execution-parity sweep. Iterates over every entry in
    /// [`M4_EXECUTION_FIXTURES`], calls the export end-to-end via
    /// [`execute_parity`], and asserts every call agrees.
    ///
    /// This is the execution-parity companion to `all_fixtures_agree`
    /// (which covers M1 parse/validate parity). A `Disagreed` outcome
    /// here is a wasmcm bug — halt, print the diff, and let a review
    /// agent triage before "fixing" anything on either side. Aggregate
    /// fixtures currently disagree because
    /// `RuntimeInstance::call_scalar_export` rejects non-scalar
    /// signatures with `Unsupported`; the harness is what surfaces the
    /// gap, not what closes it.
    #[test]
    fn fixtures_execute_identically_to_oracle() {
        let mut failures: Vec<String> = Vec::new();
        let mut known_failing_count = 0_usize;
        for fix in M4_EXECUTION_FIXTURES {
            let path = fixture_component_path(fix.fixture);
            let bytes = match fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    failures.push(format!(
                        "could not read fixture {p}: {e}",
                        p = path.display()
                    ));
                    continue;
                }
            };
            let args = (fix.args)();
            let verdict = execute_parity(&bytes, fix.export, &args);
            // Fixtures flagged known-failing are recorded but do NOT
            // fail the test. They surface in the eprintln! summary so
            // fix agents / reviewers know exactly which ones remain.
            if let Some(reason) = fix.known_failing {
                known_failing_count += 1;
                eprintln!(
                    "[known-failing] {fixture}::{export}: {reason}",
                    fixture = fix.fixture,
                    export = fix.export,
                );
                if let ParityVerdict::AgreedResults { .. } = &verdict {
                    // A known-failing fixture that started PASSING — the
                    // underlying bug got fixed. Flip its `known_failing`
                    // back to None.
                    failures.push(format!(
                        "{fixture}::{export} was marked known_failing({reason:?}) but \
                         now agrees with the oracle — remove the marker.",
                        fixture = fix.fixture,
                        export = fix.export,
                    ));
                }
                continue;
            }
            match verdict {
                ParityVerdict::AgreedResults { values } => {
                    if let Some(expected_fn) = fix.expected {
                        let expected = expected_fn();
                        if !wit_lists_equal(&values, &expected) {
                            failures.push(format!(
                                "{fixture}::{export} agreed with oracle but both \
                                 returned {values:?}, expected {expected:?} \
                                 (either the fixture or the test expectation is stale)",
                                fixture = fix.fixture,
                                export = fix.export,
                            ));
                        }
                    }
                }
                ParityVerdict::AgreedError {
                    oracle_msg,
                    wasmcm_msg,
                } => {
                    // Fixture registered under M4 with the expectation
                    // both sides can execute it — agreed-error means
                    // the fixture shouldn't be in the set (or wasmtime
                    // itself refused instantiation).
                    failures.push(format!(
                        "{fixture}::{export}: both sides errored — is this \
                         fixture actually executable end-to-end?\n  \
                         oracle: {oracle_msg}\n  wasmcm: {wasmcm_msg}",
                        fixture = fix.fixture,
                        export = fix.export,
                    ));
                }
                ParityVerdict::Disagreed { oracle, wasmcm } => {
                    // Print the ParityVerdict for triage BEFORE we
                    // stash the failure message — `cargo test --
                    // --nocapture` will surface it inline with the
                    // other stdout, in case the final `assert!` panic
                    // truncates. The harness deliberately does NOT try
                    // to reconcile the two sides — that's a review-agent
                    // job per the M4 milestone plan.
                    let rendered = format_parity_disagreement(
                        fix.fixture,
                        fix.export,
                        &args,
                        &oracle,
                        &wasmcm,
                    );
                    eprintln!("{rendered}");
                    failures.push(rendered);
                }
            }
        }
        eprintln!(
            "M4 parity sweep: {agreed} agreed, {known} known-failing, {fail} unexpected failures",
            agreed = M4_EXECUTION_FIXTURES.len() - known_failing_count - failures.len(),
            known = known_failing_count,
            fail = failures.len(),
        );
        assert!(
            failures.is_empty(),
            "M4 execution-parity sweep — {n} unexpected failure(s):\n\n{joined}",
            n = failures.len(),
            joined = failures.join("\n\n"),
        );
    }

    /// Focused unit test on the `AgreedError` arm — asked for the
    /// wrong export name, both sides error, and `execute_parity`
    /// classifies as agreed-error rather than disagreed. Uses the
    /// 01-scalar fixture because it's already read by the sweep.
    #[test]
    fn parity_missing_export_is_agreed_error() {
        let bytes =
            fs::read(fixture_component_path("01-scalar")).expect("read 01-scalar/component.wasm");
        let verdict = execute_parity(&bytes, "definitely-not-an-export", &[]);
        match verdict {
            ParityVerdict::AgreedError {
                oracle_msg,
                wasmcm_msg,
            } => {
                assert!(!oracle_msg.is_empty(), "oracle side must emit a message");
                assert!(!wasmcm_msg.is_empty(), "wasmcm side must emit a message");
            }
            other => panic!("missing export must yield AgreedError; got {other:?}"),
        }
    }

    #[test]
    fn format_parity_disagreement_names_all_fields() {
        let s = format_parity_disagreement(
            "99-fake",
            "do-thing",
            &[oracle::WitValue::U32(7)],
            &Ok(vec![oracle::WitValue::U32(1)]),
            &Err("call: something exploded".to_string()),
        );
        assert!(
            s.contains("99-fake::do-thing"),
            "should name fixture::export"
        );
        assert!(s.contains("U32(7)"), "should print args");
        assert!(s.contains("Ok"), "should print oracle Ok(...)");
        assert!(s.contains("something exploded"), "should print wasmcm err");
    }

    #[test]
    fn wit_eq_treats_nan_bitpatterns_as_distinct() {
        // Two distinct NaN payloads compare unequal — this is the
        // whole reason WitValue doesn't derive PartialEq.
        let a = oracle::WitValue::F32(f32::from_bits(0x7fc0_0001));
        let b = oracle::WitValue::F32(f32::from_bits(0x7fc0_0002));
        assert!(!wit_eq(&a, &b));
        // Same bit pattern (including a NaN payload) compares equal.
        let c = oracle::WitValue::F64(f64::from_bits(0x7ff8_0000_dead_beef));
        let d = oracle::WitValue::F64(f64::from_bits(0x7ff8_0000_dead_beef));
        assert!(wit_eq(&c, &d));
    }

    #[test]
    fn wit_eq_recurses_through_aggregates() {
        // Structural equality on nested records that share a NaN
        // payload at a leaf — the recursion has to keep the NaN
        // bit-pattern policy alive all the way down.
        let build = || {
            oracle::WitValue::Record(vec![(
                "outer".into(),
                oracle::WitValue::List(vec![oracle::WitValue::Tuple(vec![
                    oracle::WitValue::U32(1),
                    oracle::WitValue::F32(f32::from_bits(0x7fc0_1234)),
                ])]),
            )])
        };
        assert!(wit_eq(&build(), &build()));

        // Same shape, different NaN payload at the leaf → not equal.
        let a = build();
        let b = oracle::WitValue::Record(vec![(
            "outer".into(),
            oracle::WitValue::List(vec![oracle::WitValue::Tuple(vec![
                oracle::WitValue::U32(1),
                oracle::WitValue::F32(f32::from_bits(0x7fc0_5678)),
            ])]),
        )]);
        assert!(!wit_eq(&a, &b));
    }

    #[test]
    fn expect_reject_segment_detection() {
        assert!(has_expect_reject_segment(Path::new(
            "tests/corpus/expect-reject/bad.wasm"
        )));
        assert!(has_expect_reject_segment(Path::new(
            "/abs/root/sub/expect-reject/nested/bad.wasm"
        )));
        assert!(!has_expect_reject_segment(Path::new(
            "tests/corpus/accept/good.wasm"
        )));
        // Substring match should NOT trigger — only full segments.
        assert!(!has_expect_reject_segment(Path::new(
            "tests/corpus/expect-reject-not/foo.wasm"
        )));
    }

    // -----------------------------------------------------------------
    // M10 adapter-gen differential test.
    //
    // Pin one aggregate-shape fixture (09-flags-enum) as the wasmtime
    // Component-API oracle and verify that a generated canon-lift
    // adapter for the same signature agrees end-to-end. The fixture's
    // `set-perm` has signature `func(p: perm)` where
    // `perm = flags{read, write, exec}`; its flat form is `(i32) -> ()`.
    //
    // Agreement is defined as:
    //  1. Wasmtime's Component API accepts `set-perm(Flags(["read",
    //     "write"]))` and returns no results.
    //  2. `wasmcm-adapter-gen` synthesizes a validating core-Wasm
    //     module whose exported adapter has signature `(i32) -> ()` —
    //     the same shape wasmtime lowers the flags argument into —
    //     and, when instantiated over a nop mock core target, accepts
    //     the same bit pattern (0b011 for read+write) and returns
    //     cleanly.
    //
    // This is the M10 companion to the M4 execution-parity sweep:
    // that sweep compares runtime output; this test compares generator
    // output against wasmtime's native handling of the same fixture.
    // -----------------------------------------------------------------
    #[test]
    fn adapter_gen_agrees_with_wasmtime_on_flags_fixture() {
        use wasmcm_adapter_gen::{generate_lift_adapter, NoTypeRefs, TypeResolver};
        use wasmcm_canonical::StringEncoding;
        use wasmcm_ir::{DefValType, FuncType, StringTable, TypeIdx, ValType as IrValType};
        use wasmtime::component::{Component, Linker, Val};

        // Hoisted above all `let` bindings to satisfy clippy's
        // `items_after_statements` pedantic lint. Keep it here (rather
        // than inline below) so any future edits to this test don't
        // silently reintroduce the lint failure.
        struct SliceResolver<'a>(&'a [DefValType]);
        impl TypeResolver for SliceResolver<'_> {
            fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
                self.0.get(idx.0 as usize)
            }
        }

        let bytes = fs::read(fixture_component_path("09-flags-enum"))
            .expect("read 09-flags-enum/component.wasm");

        // --- 1. Oracle: wasmtime's Component API executes set-perm.
        let engine = wasmtime::Engine::new(wasmtime::Config::new().wasm_component_model(true))
            .expect("wasmtime engine");
        let component = Component::from_binary(&engine, &bytes).expect("wasmtime accepts fixture");
        let linker: Linker<()> = Linker::new(&engine);
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker
            .instantiate(&mut store, &component)
            .expect("component instantiates");
        let set_perm = instance
            .get_func(&mut store, "set-perm")
            .expect("set-perm export");
        let mut oracle_results: Vec<Val> = Vec::new();
        set_perm
            .call(
                &mut store,
                &[Val::Flags(vec!["read".into(), "write".into()])],
                &mut oracle_results,
            )
            .expect("wasmtime executes set-perm(Flags([read, write]))");
        assert!(
            oracle_results.is_empty(),
            "set-perm signature is `func(p: perm)` — no results"
        );

        // --- 2. Our adapter: same signature, flat-passthrough emission.
        // Construct the FuncType by hand from the known WIT shape
        // (flags { read, write, exec } — 3 labels → single i32 slot).
        let mut strings = StringTable::new();
        let p = strings.intern("p");
        let labels = [
            strings.intern("read"),
            strings.intern("write"),
            strings.intern("exec"),
        ];
        let types = vec![DefValType::Flags(Box::new(labels))];

        let ft = FuncType {
            params: Box::new([(p, IrValType::Ref(TypeIdx(0)))]),
            result: None,
            is_async: false,
        };
        let _ = NoTypeRefs; // documents the resolver alternative
        let adapter_bytes = generate_lift_adapter(
            &ft,
            &SliceResolver(&types),
            0,
            0,
            None,
            0,
            StringEncoding::Utf8,
        )
        .expect("adapter generation succeeds");

        // Validate + instantiate the adapter under wasmtime's core
        // surface (deliberately not the Component API — we want to
        // test the raw core-Wasm output).
        let core_engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&core_engine, &adapter_bytes)
            .expect("wasmtime accepts generated adapter bytes");
        let mut core_store = wasmtime::Store::new(&core_engine, ());
        // Track that the mock core target saw the bit pattern
        // wasmtime lowers `Flags(["read", "write"])` into — that's
        // bit 0 (read) | bit 1 (write) = 0b011 = 3.
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None::<i32>));
        let seen_clone = std::sync::Arc::clone(&seen);
        let mock_target = wasmtime::Func::wrap(&mut core_store, move |b: i32| {
            *seen_clone.lock().unwrap() = Some(b);
        });
        let inst = wasmtime::Instance::new(&mut core_store, &module, &[mock_target.into()])
            .expect("adapter instantiates");
        let adapter_fn = inst
            .get_typed_func::<i32, ()>(&mut core_store, "adapter")
            .expect("adapter export has (i32) -> ()");
        adapter_fn.call(&mut core_store, 0b011).expect("call ok");
        assert_eq!(*seen.lock().unwrap(), Some(0b011));
    }
}
