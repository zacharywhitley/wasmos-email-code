//! Integration tests for `fc issue --dry-run` and `fc delegate
//! --dry-run`.
//!
//! `--dry-run` short-circuits the shipping path just before signing:
//! the JSON is fully parsed and schema-validated, the signer material
//! is still required to load (so an unreadable key surfaces as Config
//! (65) before the CI job discovers it in production), a human-readable
//! summary is written to stdout, and the caller-supplied `--output`
//! path is left untouched.
//!
//! The tests here lock the operator-facing contract:
//!
//! * Happy path — exit 0 and the cookie id shows up on stdout.
//! * `--output` really is ignored — the caller-supplied path stays
//!   nonexistent when the invocation finishes.
//! * Framing failures (bad JSON) still route through
//!   [`fc_cli::ExitCode::Framing`] (64).
//! * Config failures (bad signer material) still route through
//!   [`fc_cli::ExitCode::Config`] (65) — the dry run does NOT skip
//!   signer validation, on purpose.
//!
//! Fixtures are deliberately minimal: one string attribute at most, no
//! components, no delegation constraints beyond the pieces each
//! subcommand's contract requires. Anything more would drag in shape
//! coverage that already lives in `tests/issue.rs` and
//! `tests/delegate.rs`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signer_software::Ed25519Signer;

fn tempdir(name: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn write_file(path: &std::path::Path, contents: &str) {
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(contents.as_bytes()).unwrap();
}

/// Deterministic Ed25519 seeds so failing runs stay diffable.
const ISSUE_SEED: [u8; 32] = [0x33; 32];
const PARENT_SEED: [u8; 32] = [0x44; 32];
const DELEGATE_SEED: [u8; 32] = [0x55; 32];

fn parent_principal() -> Principal {
    Principal::did_web("parent.example.com")
}

fn build_parent_envelope() -> Vec<u8> {
    let signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: parent_principal(),
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &BTreeMap::new(), &signer).unwrap()
}

// ---------------------------------------------------------------------------
// fc issue --dry-run
// ---------------------------------------------------------------------------

/// Happy path: `--dry-run` parses the manifest, echoes the derived
/// cookie id on stdout, and exits 0 without producing an envelope.
#[test]
fn issue_dry_run_prints_cookie_id_and_exits_zero() {
    let dir = tempdir("fc-cli-issue-dry-run-happy");
    let manifest_json = dir.join("manifest.json");
    // The output path is passed on the command line so the flag parser
    // is happy, but the dry-run branch MUST NOT create it. That
    // invariant is asserted below.
    let output = dir.join("cookie.fc");

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "issuer.example.com" },
            "issued": 0,
            "attributes": [
                { "key": "fc.audience",
                  "value": { "kind": "string", "value": "internal-docs" } }
            ],
            "components": []
        }"#,
    );

    let seed_hex = hex::encode(ISSUE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--dry-run")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    // The dry-run summary is line-per-field so `cookie_id` shows up
    // as a label. The exact hex depends on wall-clock-free defaults;
    // asserting the label + a 64-hex-char stretch keeps the test
    // stable while still proving a cookie id was emitted.
    assert!(
        stdout.contains("cookie_id"),
        "expected cookie_id label on stdout, got:\n{stdout}",
    );
    // A rough regex-free "cookie_id line contains 64 hex chars" check.
    let cookie_line = stdout
        .lines()
        .find(|l| l.contains("cookie_id"))
        .expect("cookie_id line present");
    let hex_run: String = cookie_line
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    assert!(
        hex_run.len() >= 64,
        "expected cookie_id to render at least 64 hex chars, got {hex_run}",
    );
    // Manifest-shape facts must also be echoed so an operator can grep
    // for a specific value (e.g. the issuer host) in CI logs.
    assert!(
        stdout.contains("issuer.example.com"),
        "expected issuer host on stdout, got:\n{stdout}",
    );
    assert!(
        stdout.contains("eddsa"),
        "expected signer algorithm on stdout, got:\n{stdout}",
    );
    // The envelope MUST NOT have been written — that is the whole
    // point of a dry run.
    assert!(!output.exists(), "envelope must not exist after --dry-run");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// `--output` is required by clap on this subcommand, but a `--dry-run`
/// invocation MUST NOT actually write to it. The path stays
/// nonexistent and the CLI notes the ignore on stderr.
#[test]
fn issue_dry_run_ignores_output_flag() {
    let dir = tempdir("fc-cli-issue-dry-run-ignores-output");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "issuer.example.com" },
            "issued": 0,
            "components": []
        }"#,
    );

    let seed_hex = hex::encode(ISSUE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--dry-run")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    // The stderr diagnostic MUST name the ignored path so the
    // operator learns which flag they can drop in CI.
    assert!(
        stderr.contains(&output.display().to_string()),
        "expected ignored --output path on stderr, got:\n{stderr}",
    );
    assert!(
        stderr.contains("--dry-run") && stderr.contains("ignoring"),
        "expected dry-run + ignore wording on stderr, got:\n{stderr}",
    );
    assert!(
        !output.exists(),
        "envelope must not be written on --dry-run"
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// Bad JSON still surfaces as Framing (64) — a dry run does not
/// magically accept malformed input.
#[test]
fn issue_dry_run_bad_json_fails_framing() {
    let dir = tempdir("fc-cli-issue-dry-run-bad-json");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(&manifest_json, "{ not valid json");

    let seed_hex = hex::encode(ISSUE_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--dry-run")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);
    assert!(!output.exists(), "no envelope on Framing failure");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// Unreadable signer material MUST still fail with Config (65) — a
/// dry run deliberately does not skip signer validation, since
/// operators want to know at CI time that the key material is
/// loadable, not just that the manifest parses.
#[test]
fn issue_dry_run_bad_signer_material_fails_config() {
    let dir = tempdir("fc-cli-issue-dry-run-bad-signer");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "issuer.example.com" },
             "issued": 0, "components": [] }"#,
    );

    // 62 hex chars: not 64 (would-be inline seed), not an existing
    // file — the loader surfaces `SignerLoadError::Io` → Config (65).
    let too_short = "0".repeat(62);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--dry-run")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&too_short)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);
    assert!(!output.exists(), "no envelope on Config failure");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

// ---------------------------------------------------------------------------
// fc delegate --dry-run
// ---------------------------------------------------------------------------

/// Happy path: `--dry-run` parses the parent envelope and the JSON
/// delegation spec, previews the constraint intersection, prints the
/// child cookie id, and exits 0.
#[test]
fn delegate_dry_run_prints_cookie_id_and_exits_zero() {
    let dir = tempdir("fc-cli-delegate-dry-run-happy");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    std::fs::write(&parent_path, build_parent_envelope()).unwrap();
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1
        }"#,
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--dry-run")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    // Child cookie id must land on stdout — grep target for CI.
    assert!(
        stdout.contains("child cookie_id"),
        "expected child cookie_id label on stdout, got:\n{stdout}",
    );
    let cookie_line = stdout
        .lines()
        .find(|l| l.contains("child cookie_id"))
        .expect("child cookie_id line present");
    let hex_run: String = cookie_line
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    assert!(
        hex_run.len() >= 64,
        "expected child cookie_id to render at least 64 hex chars, got {hex_run}",
    );
    // Delegation depth must be echoed so the operator learns the
    // structure of the child cookie without decoding the (missing)
    // envelope.
    assert!(
        stdout.contains("delegation depth"),
        "expected delegation depth on stdout, got:\n{stdout}",
    );
    // Intersection preview should be reported (neither parent nor
    // child declared constraints in this fixture, so `NoOp` reads as
    // the terse "no constraints" wording).
    assert!(
        stdout.contains("constraint intersection"),
        "expected constraint-intersection label on stdout, got:\n{stdout}",
    );
    assert!(!output.exists(), "delegate must not exist after --dry-run");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// `--output` is ignored — the caller-supplied path stays nonexistent
/// and the CLI notes the ignore on stderr.
#[test]
fn delegate_dry_run_ignores_output_flag() {
    let dir = tempdir("fc-cli-delegate-dry-run-ignores-output");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    std::fs::write(&parent_path, build_parent_envelope()).unwrap();
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1
        }"#,
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--dry-run")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains(&output.display().to_string()),
        "expected ignored --output path on stderr, got:\n{stderr}",
    );
    assert!(
        stderr.contains("--dry-run") && stderr.contains("ignoring"),
        "expected dry-run + ignore wording on stderr, got:\n{stderr}",
    );
    assert!(
        !output.exists(),
        "delegate must not be written on --dry-run"
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Bad JSON still surfaces as Framing (64).
#[test]
fn delegate_dry_run_bad_json_fails_framing() {
    let dir = tempdir("fc-cli-delegate-dry-run-bad-json");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    std::fs::write(&parent_path, build_parent_envelope()).unwrap();
    write_file(&manifest_json, "{ not valid json");

    let seed_hex = hex::encode(DELEGATE_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--dry-run")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);
    assert!(!output.exists(), "no delegate on Framing failure");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Unreadable signer material still fails with Config (65).
#[test]
fn delegate_dry_run_bad_signer_material_fails_config() {
    let dir = tempdir("fc-cli-delegate-dry-run-bad-signer");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    std::fs::write(&parent_path, build_parent_envelope()).unwrap();
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0, "components": [], "depth": 1 }"#,
    );

    let too_short = "0".repeat(62);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--dry-run")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&too_short)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);
    assert!(!output.exists(), "no delegate on Config failure");

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}
