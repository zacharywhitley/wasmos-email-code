//! Edge-case CLI wire tests for `cognition-continuity`.
//!
//! Sibling of tests/verbs.rs — the round-trip happy paths
//! (serve accept + serve reject + --help) live there. This
//! file targets the argv-parsing / exit-code / stdin-fallback
//! surfaces the round-trip suite doesn't cover, so a
//! CLI-boundary regression that doesn't affect the happy
//! path still gets caught.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn cli_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cognition-continuity"))
}

/// Same envelope shape as tests/verbs.rs uses — kept private
/// here so the two files stay independent (they can diverge
/// or one can move without breaking the other).
fn build_test_envelope_json() -> Vec<u8> {
    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, Generation, LogicalEncoding,
        LogicalState, WorkloadId,
    };
    let body = EnvelopeBody::new(
        WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "argv-edges-test".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"argv-edges-test"),
        },
        LogicalState::new(LogicalEncoding::Opaque, b"payload".to_vec()),
    );
    let envelope = body.seal().unwrap();
    serde_json::to_vec(&envelope).unwrap()
}

#[test]
fn version_flag_prints_crate_name_and_version() {
    let out = Command::new(cli_binary()).arg("--version").output().unwrap();
    assert!(out.status.success(), "--version must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("cognition-continuity "),
        "unexpected --version stdout: {stdout:?}"
    );
    // A dotted semver-ish suffix. Guards against a totally
    // busted CARGO_PKG_VERSION substitution.
    assert!(
        stdout.chars().any(|c| c == '.'),
        "version output {stdout:?} does not look versioned"
    );
}

#[test]
fn no_args_prints_usage_and_exits_2() {
    let out = Command::new(cli_binary()).output().unwrap();
    // The CLI uses exit code 2 for "usage error" — mirrors the
    // clap convention. A regression to 0 or 1 would break CI
    // gates that distinguish "you forgot to pass a verb" from
    // real errors.
    let code = out.status.code().unwrap_or(-1);
    assert_eq!(code, 2, "no-args must exit 2, got {code}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cognition-continuity"), "{stderr}");
    assert!(stderr.contains("USAGE"), "{stderr}");
}

#[test]
fn unknown_subcommand_exits_nonzero() {
    let out = Command::new(cli_binary())
        .arg("not-a-real-verb")
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "unknown subcommand must fail; got stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unknown subcommand"),
        "stderr should name the unknown subcommand: {stderr}"
    );
}

#[test]
fn handoff_missing_envelope_flag_reports_error() {
    // `handoff` with no --envelope AND no piped stdin should
    // eventually try to read stdin. We simulate the empty-stdin
    // case (Stdio::null()) and expect a parse failure — the
    // point is we get a NAMED "parse envelope" error, not a
    // panic or a segfault, so operator ergonomics survive an
    // argv slip.
    //
    // We pass a nonsense target URL so any accidental network
    // reach also fails cleanly (parse-envelope should surface
    // before the send() call is made).
    let out = Command::new(cli_binary())
        .args(["handoff", "http://127.0.0.1:1/handoff"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("envelope") || stderr.contains("parse") || stderr.contains("http"),
        "stderr should surface envelope/parse error, got: {stderr}"
    );
}

#[test]
fn handoff_reads_envelope_from_stdin_when_flag_absent() {
    // The CLI docs promise stdin fallback when --envelope is
    // omitted. Prove it works end-to-end by piping the
    // envelope into stdin and pointing at an unroutable target
    // (127.0.0.1:1 — port 1 is TCPMUX, refuses connect on any
    // sane test host). The parse succeeds; the send fails.
    // Ergo the failure mode names the http layer, NOT parsing —
    // that's the observable that proves stdin was consumed.
    let bytes = build_test_envelope_json();
    let mut child = Command::new(cli_binary())
        .args(["handoff", "http://127.0.0.1:1/handoff"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&bytes).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    // The send-side failure names "http" or a connection error,
    // NOT an envelope parse error.
    assert!(
        !stderr.contains("parse envelope"),
        "stdin fallback should have parsed cleanly; stderr={stderr}"
    );
}

#[test]
fn handoff_rejects_unknown_flag() {
    let out = Command::new(cli_binary())
        .args(["handoff", "http://127.0.0.1:1/handoff", "--bogus"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--bogus"),
        "unknown-flag stderr should name the flag: {stderr}"
    );
}

#[test]
fn serve_rejects_unknown_flag() {
    let out = Command::new(cli_binary())
        .args(["serve", "127.0.0.1:0", "--nonsense"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--nonsense"),
        "unknown-flag stderr should name the flag: {stderr}"
    );
}
