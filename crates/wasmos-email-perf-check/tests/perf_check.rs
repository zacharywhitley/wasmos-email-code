//! CI perf regression check.
//!
//! Runs short micro-benches of each phase's critical path and
//! compares against `conformance/perf-thresholds.toml`. Fails with
//! a list of regressions if any measured run exceeds the baseline
//! by more than the configured percentage.
//!
//! The thresholds file lives in `~/git/wasmos-email/`; this test
//! resolves it via the `WASMOS_EMAIL_DOCS_ROOT` env var or, by
//! default, assumes the sibling checkout at `../../wasmos-email`.

use std::path::PathBuf;
use std::time::Instant;

use wasmos_email_mime::{
    BodySpec, MailBuilderFrontend, MailParserFrontend, MessageSpec, NoopSanitizer, ParseMode,
    Parser, ResourceLimits,
};
use wasmos_email_perf_check::{fail_on_any_regression, Thresholds, Verdict};
use wasmos_email_types::{Address, EmailAddress};

fn docs_root() -> PathBuf {
    if let Ok(p) = std::env::var("WASMOS_EMAIL_DOCS_ROOT") {
        return PathBuf::from(p);
    }
    // Default: sibling checkout one level up from the wasmos repo.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.join("wasmos-email"))
        .unwrap()
}

fn addr(local: &str, domain: &str) -> Address {
    Address {
        display_name: None,
        email: EmailAddress {
            local_part: local.to_owned(),
            domain: domain.to_owned(),
        },
    }
}

fn bench_plaintext_parse() -> u64 {
    let raw = b"From: a@example.com\r\nTo: b@example.com\r\nSubject: s\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nhello body\r\n";
    let mut parser = MailParserFrontend::new();
    // Warmup.
    let _ = parser.parse(raw, ParseMode::Tolerant, &ResourceLimits::DEFAULT).unwrap();
    let iters = 200;
    let start = Instant::now();
    for _ in 0..iters {
        let _ = parser.parse(raw, ParseMode::Tolerant, &ResourceLimits::DEFAULT).unwrap();
    }
    let elapsed_us = start.elapsed().as_micros() / iters;
    (elapsed_us as u64).max(1) / 1000 + 1
}

fn bench_plaintext_build() -> u64 {
    let spec = MessageSpec::plain(
        addr("a", "example.com"),
        addr("b", "example.com"),
        "hello",
        "body",
    );
    let mb = MailBuilderFrontend::new();
    let _ = mb.try_build(&spec, &NoopSanitizer).unwrap();
    let iters = 200;
    let start = Instant::now();
    for _ in 0..iters {
        let _ = mb.try_build(&spec, &NoopSanitizer).unwrap();
    }
    let elapsed_us = start.elapsed().as_micros() / iters;
    (elapsed_us as u64).max(1) / 1000 + 1
}

#[test]
fn thresholds_loaded_and_shape_sane() {
    let root = docs_root();
    assert!(
        root.join("conformance").join("perf-thresholds.toml").exists(),
        "thresholds file missing — expected at {:?}",
        root
    );
    let t = Thresholds::load_from_root(&root).unwrap();
    assert!(t.limits.max_regression_pct >= 10);
    assert!(t.phases.contains_key("e1_mime"));
    assert!(t.phases.contains_key("e2_store"));
}

#[test]
fn perf_within_budget_or_known_regression() {
    let root = docs_root();
    let t = Thresholds::load_from_root(&root).unwrap();

    let mut verdicts = Vec::new();
    let parse_ms = bench_plaintext_parse();
    verdicts.push((
        "e1_mime.plaintext_parse_ms".into(),
        t.verdict("e1_mime", "plaintext_parse_ms", parse_ms),
    ));
    let build_ms = bench_plaintext_build();
    verdicts.push((
        "e1_mime.plaintext_build_ms".into(),
        t.verdict("e1_mime", "plaintext_build_ms", build_ms),
    ));

    eprintln!("perf-check verdicts:");
    for (k, v) in &verdicts {
        eprintln!("  {}: {:?}", k, v);
    }

    // Policy: UnknownMetric is a failure too (prevents silent drift
    // when the TOML and the bench suite disagree).
    for (k, v) in &verdicts {
        assert!(
            !matches!(v, Verdict::UnknownMetric),
            "unknown threshold for {}",
            k
        );
    }
    if let Err(msg) = fail_on_any_regression(&verdicts) {
        panic!("perf regression:\n{}", msg);
    }
}

#[test]
fn verdict_math_rejects_bad_runs_in_the_abstract() {
    let root = docs_root();
    let t = Thresholds::load_from_root(&root).unwrap();
    // A run 10× the baseline is a regression regardless of budget.
    let baseline = t
        .lookup("e1_mime", "plaintext_parse_ms")
        .unwrap_or(1);
    let v = t.verdict("e1_mime", "plaintext_parse_ms", baseline * 10);
    assert!(matches!(v, Verdict::Regression { .. }));

    // A run at 1× the baseline is within budget.
    let v2 = t.verdict("e1_mime", "plaintext_parse_ms", baseline);
    assert!(matches!(v2, Verdict::WithinBudget { .. }));
}
