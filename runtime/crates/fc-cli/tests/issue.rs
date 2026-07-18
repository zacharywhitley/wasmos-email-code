//! Integration tests for `fc issue`.
//!
//! The positive test writes a small JSON manifest to a tempdir, runs
//! the `fc` binary against it with a deterministic Ed25519 seed, and
//! then asserts the output bytes:
//!
//! 1. Round-trip through [`fc_artifact::Envelope::parse`] and
//!    [`fc_manifest::Manifest::parse_canonical`], recovering the
//!    same logical manifest.
//! 2. Pass `fc verify` when the corresponding public key is placed in a
//!    trust-store TOML — the same crypto path the reference verifier
//!    exercises.
//!
//! The negative tests cover the two operator-facing failure modes:
//! forgetting `--manifest`, and passing a seed that is not 32 bytes.

use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::Envelope;
use fc_manifest::Manifest;
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use fc_manifest::Principal as ManifestPrincipal;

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

/// Fixed deterministic Ed25519 seed used by every positive-path test.
/// A different bit pattern from any other test in the crate so a stray
/// key-reuse would show up quickly.
const TEST_SEED: [u8; 32] = [
    0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad,
    0xae, 0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba,
    0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0,
];

fn trust_store_toml(host: &str, pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "{host}"
principal = {{ type = "did-web", value = "{host}" }}
algorithm = "EdDSA"
key       = "{pubkey_hex}"
"#,
    )
}

#[test]
fn issue_writes_envelope_that_roundtrips_and_verifies() {
    let dir = tempdir("fc-cli-issue-roundtrip");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    // Minimal JSON manifest — one string attribute, no components, no
    // delegation. Enough to prove the schema flow works end-to-end.
    // `issued = 0` sits at the Unix epoch — always in the past for
    // every wall clock. `expires` omitted so the fixture never ages
    // out; the verifier's timing gate stays out of the way.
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

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    // The stdout wire — pinned so downstream tooling can grep the
    // envelope-size summary. The `example_tail` on the task is a
    // snippet of this line.
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );
    assert!(
        stdout.contains(&output.display().to_string()),
        "expected output path in stdout, got:\n{stdout}",
    );

    // Round-trip: the bytes on disk parse cleanly through
    // fc_artifact::Envelope and the payload canonically decodes back
    // into the same logical manifest.
    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table =
        SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    let manifest =
        Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    assert_eq!(
        manifest.issuer,
        ManifestPrincipal::DidWeb("issuer.example.com".into()),
    );
    assert_eq!(manifest.issued, 0);
    assert!(manifest.expires.is_none());
    assert_eq!(manifest.metadata.len(), 1);

    // The output envelope must pass `fc verify` under a trust store
    // that carries the corresponding Ed25519 public key. Building the
    // Ed25519Signer inline is the shortest path to the public key —
    // we don't need the private half here.
    let signer = Ed25519Signer::from_seed(
        TEST_SEED,
        ManifestPrincipal::DidWeb("issuer.example.com".into()),
    );
    let pubkey_hex = hex::encode(signer.public_key_bytes());
    write_file(
        &trust_store,
        &trust_store_toml("issuer.example.com", &pubkey_hex),
    );

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);
    let verify_stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        verify_stdout.contains("cryptographic"),
        "expected cryptographic note from verify, got:\n{verify_stdout}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_issued_at_flag_overrides_json() {
    // --issued-at wins over the JSON `issued` field. Confirms the
    // override semantics documented in the module docstring: an
    // explicit CLI flag beats a JSON default.
    let dir = tempdir("fc-cli-issue-issued-at");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "a.example.com" },
            "issued": 1000,
            "components": []
        }"#,
    );

    let seed_hex = hex::encode(TEST_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .arg("--issued-at")
        .arg("999999999")
        .assert()
        .code(0);

    let bytes = std::fs::read(&output).unwrap();
    let env = Envelope::parse(&bytes).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let m = Manifest::parse_canonical(&table.payload).unwrap();
    assert_eq!(m.issued, 999_999_999);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_missing_manifest_flag_is_a_clap_usage_error() {
    // clap's own argument parser rejects the invocation before `run`
    // ever sees it. clap uses exit code 2 for usage errors by
    // convention — pinning that catches an accidental switch to a
    // custom bail code.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg("/tmp/does-not-matter.fc")
        .assert()
        .code(2);
}

#[test]
fn issue_bad_seed_length_maps_to_config_exit_code() {
    // A 62-char inline signer is neither a valid 64-char hex string
    // nor an existing file. Because 62 chars doesn't look like an
    // inline seed OR resolve as a path, the load path returns
    // SignerLoadError::Io — which maps to ExitCode::Config (65).
    let dir = tempdir("fc-cli-issue-bad-seed");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "a.example.com" },
             "issued": 0, "components": [] }"#,
    );

    let too_short = "0".repeat(62);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&too_short)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_seed_file_with_wrong_binary_length_maps_to_config() {
    // A 20-byte file is neither valid hex nor a 32-byte raw seed. The
    // load path returns SignerLoadError::BadLength which maps to
    // ExitCode::Config (65). Distinct from the "not a valid path"
    // case above — both surface as 65 by design.
    let dir = tempdir("fc-cli-issue-seed-bad-len");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    let seed_file = dir.join("seed.bin");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "a.example.com" },
             "issued": 0, "components": [] }"#,
    );
    std::fs::write(&seed_file, [0u8; 20]).unwrap();

    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_file)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&seed_file);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_bad_json_maps_to_framing() {
    // Malformed JSON hits load_manifest's serde_json::from_str path
    // and surfaces as IssueError::Framing → ExitCode::Framing (64).
    let dir = tempdir("fc-cli-issue-bad-json");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(&manifest_json, "{ not valid json");

    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}
