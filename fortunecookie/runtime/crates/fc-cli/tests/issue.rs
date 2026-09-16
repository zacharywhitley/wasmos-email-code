//! Integration tests for `fc issue`.
//!
//! The positive tests write a small JSON manifest to a tempdir, run
//! the `fc` binary against it with a deterministic signing key, and
//! then assert the output bytes:
//!
//! 1. Round-trip through [`fc_artifact::Envelope::parse`] and
//!    [`fc_manifest::Manifest::parse_canonical`], recovering the
//!    same logical manifest.
//! 2. Pass `fc verify` when the corresponding public key is placed in a
//!    trust-store TOML — the same crypto path the reference verifier
//!    exercises. For PS256 (whose RSA-PSS key shape is not yet in the
//!    trust store) the round-trip terminates one layer down at
//!    [`fc_signature::SignatureTable::verify`] instead.
//!
//! The negative tests cover the operator-facing failure modes:
//! forgetting `--manifest`, passing a seed that is not 32 bytes, and
//! each algorithm's wrong-length / unknown-value paths.

use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::{external_aad, Envelope, ENVELOPE_VERSION_1};
use fc_manifest::Manifest;
use fc_manifest::Principal as ManifestPrincipal;
use fc_signature::{PublicKey, SignatureTable};
use fc_signer_software::{Ed25519Signer, RsaPssWidth};

mod common;
use common::*;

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
    0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xb0,
    0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0,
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
    let table = SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    assert_eq!(
        manifest.issuer,
        ManifestPrincipal::did_web("issuer.example.com"),
    );
    assert_eq!(manifest.issued, 0);
    assert!(manifest.expires.is_none());
    assert_eq!(manifest.metadata.len(), 1);

    // The output envelope must pass `fc verify` under a trust store
    // that carries the corresponding Ed25519 public key. Building the
    // Ed25519Signer inline is the shortest path to the public key —
    // we don't need the private half here.
    let signer =
        Ed25519Signer::from_seed(TEST_SEED, ManifestPrincipal::did_web("issuer.example.com"));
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
fn issue_security_model_flag_populates_manifest_field() {
    // FC-0031 §6: `--security-model <hex>` overrides whatever the
    // JSON declared and lands on `Manifest.security_model_id`.
    // Round-trips through envelope framing back to the same 32
    // bytes.
    let dir = tempdir("fc-cli-issue-security-model");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "a.example.com" },
            "issued": 0,
            "components": []
        }"#,
    );
    let seed_hex = hex::encode(TEST_SEED);
    let model_hex = "ab".repeat(32);

    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .arg("--security-model")
        .arg(&model_hex)
        .assert()
        .code(0);

    let bytes = std::fs::read(&output).unwrap();
    let env = Envelope::parse(&bytes).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let m = Manifest::parse_canonical(&table.payload).unwrap();
    let id = m.security_model_id.expect("id was set by --security-model");
    assert_eq!(id.0, [0xab; 32]);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_security_model_bad_length_maps_to_config() {
    // A 30-char hex value is neither the 64-char id shape nor a
    // valid path. Must surface as Config (65).
    let dir = tempdir("fc-cli-issue-security-model-bad");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "a.example.com" },
            "issued": 0,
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
        .arg("--security-model")
        .arg("abcd")
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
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

// ─── --algorithm coverage ───────────────────────────────────────────
//
// Each algorithm has: (a) a round-trip positive test, (b) a wrong-
// length negative test. There is also one shared negative test for
// an unknown --algorithm value (rejected by clap as exit 2 — its
// help text enumerates the accepted values).

/// Deterministic P-256 test scalar. The final `0x02` is the smallest
/// non-trivial scalar; matches the fixtures used by `fc-signer-
/// software`'s own ES256 tests so a mismatch here would show up as
/// two failing suites, not one.
const TEST_ES256_SCALAR: [u8; 32] = {
    let mut s = [0u8; 32];
    s[31] = 0x02;
    s
};

/// Deterministic P-384 test scalar.
const TEST_ES384_SCALAR: [u8; 48] = {
    let mut s = [0u8; 48];
    s[47] = 0x05;
    s
};

/// Build a PKCS#8 DER-encoded P-256 private key from a deterministic
/// scalar. The result is exactly the wire form
/// [`p256::SecretKey::from_pkcs8_der`] accepts, so the CLI is
/// exercised through its canonical form.
fn make_es256_pkcs8_der(scalar: [u8; 32]) -> Vec<u8> {
    use p256::pkcs8::EncodePrivateKey;
    let secret = p256::SecretKey::from_slice(&scalar).expect("valid P-256 scalar");
    secret
        .to_pkcs8_der()
        .expect("PKCS#8 DER encode")
        .as_bytes()
        .to_vec()
}

fn make_es384_pkcs8_der(scalar: [u8; 48]) -> Vec<u8> {
    use p384::pkcs8::EncodePrivateKey;
    let secret = p384::SecretKey::from_slice(&scalar).expect("valid P-384 scalar");
    secret
        .to_pkcs8_der()
        .expect("PKCS#8 DER encode")
        .as_bytes()
        .to_vec()
}

/// PKCS#8 DER-encoded RSA private key for the CLI to consume. Thin
/// wrapper around the shared fixture in `tests/common/mod.rs`.
fn make_ps256_pkcs8_der() -> Vec<u8> {
    test_ps256_pkcs8_der().to_vec()
}

fn trust_store_toml_for(host: &str, algorithm: &str, pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "{host}"
principal = {{ type = "did-web", value = "{host}" }}
algorithm = "{algorithm}"
key       = "{pubkey_hex}"
"#,
    )
}

fn write_manifest(dir: &std::path::Path, host: &str) -> PathBuf {
    let manifest_json = dir.join("manifest.json");
    write_file(
        &manifest_json,
        &format!(
            r#"{{
                "issuer": {{ "kind": "did-web", "value": "{host}" }},
                "issued": 0,
                "attributes": [
                    {{ "key": "fc.audience",
                       "value": {{ "kind": "string", "value": "internal-docs" }} }}
                ],
                "components": []
            }}"#,
        ),
    );
    manifest_json
}

/// End-to-end: PKCS#8 DER on the CLI → issued envelope → `fc verify`
/// against a trust store carrying the ES256 public key. Locks the
/// wire encoding of `fc.signer` for P-256 as well as the CLI's
/// PKCS#8 → scalar decoding.
#[test]
fn issue_es256_pkcs8_der_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-issue-es256");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    let pkcs8_hex = hex::encode(make_es256_pkcs8_der(TEST_ES256_SCALAR));
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ES256") // case-insensitive; smoke-test the mixed case.
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote") && stdout.contains(&output.display().to_string()),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Build the corresponding public key from the same scalar and
    // hand it to the trust store.
    let signer = fc_signer_software::Es256Signer::from_scalar(
        TEST_ES256_SCALAR,
        ManifestPrincipal::did_web(host),
    )
    .expect("valid scalar");
    let pubkey_hex = hex::encode(signer.public_key_sec1());
    write_file(
        &trust_store,
        &trust_store_toml_for(host, "ES256", &pubkey_hex),
    );

    let verify = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);
    let verify_stdout = String::from_utf8(verify.get_output().stdout.clone()).unwrap();
    assert!(
        verify_stdout.contains("cryptographic"),
        "expected cryptographic note from verify, got:\n{verify_stdout}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// ES384 counterpart. Same shape as the ES256 test — different curve,
/// different scalar length.
#[test]
fn issue_es384_pkcs8_der_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-issue-es384");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    let pkcs8_hex = hex::encode(make_es384_pkcs8_der(TEST_ES384_SCALAR));
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es384")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    let signer = fc_signer_software::Es384Signer::from_scalar(
        TEST_ES384_SCALAR,
        ManifestPrincipal::did_web(host),
    )
    .expect("valid scalar");
    let pubkey_hex = hex::encode(signer.public_key_sec1());
    write_file(
        &trust_store,
        &trust_store_toml_for(host, "ES384", &pubkey_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// PS256 round-trip. `fc-trust-store` does not yet accept RSA-PSS
/// keys (an operator-facing shape decision for how to spell modulus +
/// exponent in TOML — deferred to a follow-on wave), so this test
/// verifies at the `fc-signature` layer directly: the envelope is
/// parsed, the signature table is extracted, and the single entry is
/// verified against the deterministic RSA public key. That closes the
/// same wire-format loop `fc verify` would close for an EdDSA / ES256
/// / ES384 envelope, minus the TOML config surface.
#[test]
fn issue_ps256_pkcs8_der_roundtrips_through_fc_signature() {
    use rsa::traits::PublicKeyParts;

    let dir = tempdir("fc-cli-issue-ps256");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");

    let pkcs8_hex = hex::encode(make_ps256_pkcs8_der());
    // 3072-bit PKCS#8 DER hex is ~3600 chars — too long for a
    // comfortable command line on some shells (macOS `execve` in
    // particular caps ARG_MAX at 256 KiB, still enough for us, but
    // keeping the test's shape close to the ES256 / ES384 case makes
    // the tempdir cleanup simpler). We write to a file for
    // consistency instead.
    let signer_file = dir.join("signer.pkcs8.hex");
    write_file(&signer_file, &pkcs8_hex);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ps256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&signer_file)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Verify at the fc-signature layer directly. The signer produced
    // an RSA-3072 public key; wire it into fc-signature's PublicKey
    // shape and verify the single COSE signature entry.
    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    assert_eq!(table.entries.len(), 1);

    // Rebuild an RsaPssSigner from the shared RSA-3072 fixture so we
    // can pull out the matching public key. Everything up to
    // `.public_key()` is deterministic given the cached RSA key.
    let signer = deterministic_rsa3072_signer(ManifestPrincipal::did_web(host));
    assert_eq!(signer.width(), RsaPssWidth::Rsa3072);

    let aad = external_aad(ENVELOPE_VERSION_1);
    table
        .verify(&table.entries[0], &aad, &signer.public_key())
        .expect("PS256 signature must verify against the signer's own key");

    // Sanity-check the modulus width matches the RSA key we
    // generated. Guards against the width-inference machinery
    // silently accepting a smaller modulus.
    let expected_modulus_bytes = cached_rsa3072_key().n().bits() / 8;
    match signer.public_key() {
        PublicKey::Rsa3072Pss { n_be, .. } => {
            assert_eq!(n_be.len(), expected_modulus_bytes);
        }
        other => panic!("expected Rsa3072Pss public key, got {other:?}"),
    }

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&signer_file);
    let _ = std::fs::remove_dir(&dir);
}

/// ES256 negative: a 30-byte scalar (60 hex chars) is neither valid
/// PKCS#8 DER nor a 32-byte P-256 scalar; the loader surfaces
/// `BadKey → ExitCode::Config`.
#[test]
fn issue_es256_wrong_length_scalar_maps_to_config() {
    let dir = tempdir("fc-cli-issue-es256-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let bad = hex::encode([0x11u8; 30]); // 60 hex chars, 30 bytes.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// ES384 negative: 46-byte input is neither PKCS#8 nor a 48-byte
/// scalar. Same Config exit as ES256.
#[test]
fn issue_es384_wrong_length_scalar_maps_to_config() {
    let dir = tempdir("fc-cli-issue-es384-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let bad = hex::encode([0x22u8; 46]);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es384")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// PS256 negative: garbage bytes fail the PKCS#8 parse; loader
/// returns `BadKey → ExitCode::Config`.
#[test]
fn issue_ps256_bad_pkcs8_maps_to_config() {
    let dir = tempdir("fc-cli-issue-ps256-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    // A short all-zero byte string is not valid PKCS#8 DER.
    let bad = hex::encode([0u8; 20]);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ps256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// Unknown --algorithm value: clap rejects it before `run` is
/// reached. clap's own error path exits with code 2 by convention;
/// the help/error text enumerates the accepted values ("eddsa",
/// "es256", "es384", "ps256") so an operator learns the supported
/// set from a single failed invocation.
#[test]
fn issue_unknown_algorithm_maps_to_clap_usage_error() {
    let dir = tempdir("fc-cli-issue-unknown-alg");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("mayfly-dsa")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(2);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    // The error text should name each accepted value. clap 4 prints
    // `[possible values: eddsa, es256, es384, ps256]` in its usage
    // block; assert the four canonical names surface so an operator
    // learns the set without reading the source.
    for name in ["eddsa", "es256", "es384", "ps256"] {
        assert!(
            stderr.contains(name),
            "expected `{name}` in clap error, got:\n{stderr}",
        );
    }

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

// ─── delegation_constraints[] on the root cookie ─────────────────────
//
// FC-0009 §Narrowing constraints lets a root cookie ship pre-narrowed.
// The `fc issue` JSON schema exposes the same `delegation_constraints[]`
// shape that `fc delegate` accepts; the CLI only enforces schema shape
// on this surface because a root cookie has no parent to widen from.

/// Round-trip: a `fc issue` JSON manifest with a non-empty
/// `delegation_constraints[]` entry produces an envelope whose
/// canonical manifest carries the same constraint under the same
/// canonical interface id.
#[test]
fn issue_with_delegation_constraints_round_trips() {
    use fc_manifest::{Constraint, InterfaceId};

    let dir = tempdir("fc-cli-issue-delegation-constraints");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");

    // Root manifest with a single string constraint under
    // `wasi:filesystem/types@0.2.6`. `issued = 0` sits at the Unix
    // epoch and `expires` is omitted so the fixture never ages out.
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "issuer.example.com" },
            "issued": 0,
            "components": [],
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.6",
                    "constraints": [
                        { "key":   "root",
                          "value": { "kind": "string", "value": "/allowed" } }
                    ]
                }
            ]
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
        .assert()
        .code(0);

    // Round-trip through fc_manifest::parse and confirm the constraint
    // survived the canonical CBOR encoding path.
    let bytes = std::fs::read(&output).expect("envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
    let list = manifest
        .delegation_constraints
        .get(&iface)
        .expect("wasi:filesystem/types@0.2.6 present on root cookie");
    assert!(
        list.iter().any(|c| matches!(
            c,
            Constraint::StringValue(k, v) if k == "root" && v == "/allowed",
        )),
        "expected root=/allowed constraint on wasi:filesystem/types@0.2.6, got {list:?}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

// ─── `--manifest -` reads JSON from stdin ────────────────────────────
//
// FC-0012 §fc issue documents `-` as the stdin sentinel: a producer
// like `terraform show -json …` can hand the manifest off through a
// pipe without touching disk. The payload is capped at 8 MiB
// (fc-cli/src/signing_common.rs::STDIN_MANIFEST_CAP); anything larger
// is refused as Framing (64) with a diagnostic naming the cap.

/// Positive: `fc issue --manifest -` reads a valid JSON manifest from
/// stdin and produces an envelope that round-trips through
/// `fc verify`. Locks in the pipeline shape the wave-15 UX improvement
/// unlocks.
#[test]
fn issue_stdin_dash_reads_from_pipe() {
    let dir = tempdir("fc-cli-issue-stdin-dash");
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    // The same minimal manifest the on-disk round-trip test uses,
    // handed to the CLI via stdin instead of `--manifest <path>`.
    let manifest_json = r#"{
        "issuer": { "kind": "did-web", "value": "issuer.example.com" },
        "issued": 0,
        "attributes": [
            { "key": "fc.audience",
              "value": { "kind": "string", "value": "internal-docs" } }
        ],
        "components": []
    }"#;

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin(manifest_json)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Round-trip the envelope through the same fc verify path the
    // disk-based test exercises. Same trust-store shape; the key
    // material is the deterministic TEST_SEED.
    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    assert_eq!(
        manifest.issuer,
        ManifestPrincipal::did_web("issuer.example.com"),
    );
    assert_eq!(manifest.issued, 0);

    let signer =
        Ed25519Signer::from_seed(TEST_SEED, ManifestPrincipal::did_web("issuer.example.com"));
    let pubkey_hex = hex::encode(signer.public_key_bytes());
    write_file(
        &trust_store,
        &trust_store_toml("issuer.example.com", &pubkey_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: piping more than the 8 MiB cap surfaces as Framing (64)
/// with a diagnostic that names the cap AND the observed byte count
/// (`seen`) so the operator knows why the pipeline was refused, how
/// much room the CLI gave them, and roughly how far past that room the
/// producer got before the reader bailed. FC-0020 §The
/// `ManifestReadError` enum pins both fields.
#[test]
fn issue_stdin_too_large_returns_framing() {
    let dir = tempdir("fc-cli-issue-stdin-too-large");
    let output = dir.join("cookie.fc");

    // Build a payload just over the 8 MiB cap. The exact bytes are
    // uninteresting — the reader bails before any JSON parse runs.
    // A JSON-shaped prefix keeps the diagnostic honest: even if the
    // reader accidentally started parsing, it would still be rejected
    // as Framing.
    let cap = 8 * 1024 * 1024;
    let padding_len = cap + 128;
    let mut payload = String::with_capacity(padding_len + 128);
    payload.push_str(r#"{ "issuer": { "kind": "did-web", "value": ""#);
    payload.push_str(&"a".repeat(padding_len));
    payload.push_str(r#"" }, "issued": 0, "components": [] }"#);
    assert!(payload.len() > cap);

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin(payload)
        .assert()
        .code(64);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("cap") || stderr.contains("exceeded"),
        "expected cap diagnostic on stderr, got:\n{stderr}",
    );
    assert!(
        stderr.contains(&format!("{cap}")),
        "expected explicit cap byte count in stderr, got:\n{stderr}",
    );
    // FC-0020 v0.2 pins the `seen` field on the diagnostic: with a
    // Read::take(cap + 1) sentinel the observed byte count lands at
    // cap + 1, so the diagnostic must spell out that specific value.
    let seen = cap + 1;
    assert!(
        stderr.contains(&format!("{seen}")),
        "expected seen byte-count ({seen}) in stderr, got:\n{stderr}",
    );
    assert!(
        stderr.contains("seen"),
        "expected `seen` label in stderr, got:\n{stderr}",
    );
    // The output envelope must not have been produced.
    assert!(!output.exists(), "envelope must not be written on failure");

    let _ = std::fs::remove_dir(&dir);
}

/// Negative: an empty stdin (the writer closed without sending
/// anything) surfaces as Framing (64) with a diagnostic that names
/// stdin as the source, so the operator learns which end of the
/// pipeline is broken. Mirrors the same shape a `: | fc issue
/// --manifest -` accident would produce at the shell.
#[test]
fn issue_stdin_empty_returns_framing() {
    let dir = tempdir("fc-cli-issue-stdin-empty");
    let output = dir.join("cookie.fc");

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin("") // nothing on the pipe.
        .assert()
        .code(64);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("stdin"),
        "expected stdin in diagnostic, got:\n{stderr}",
    );
    assert!(
        stderr.contains("empty"),
        "expected `empty` diagnostic on stderr, got:\n{stderr}",
    );
    assert!(
        !output.exists(),
        "envelope must not be written when stdin is empty",
    );

    let _ = std::fs::remove_dir(&dir);
}

/// Negative: a `delegation_constraints[]` entry whose `interface` field
/// is not in the canonical `namespace:package/interface@version` form
/// is rejected as Framing (exit 64) by `fc issue`.
#[test]
fn issue_delegation_constraints_malformed_json() {
    let dir = tempdir("fc-cli-issue-delegation-constraints-bad");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");

    // `interface` missing the `@version` suffix. The InterfaceId parser
    // rejects it and the CLI surfaces Framing (64).
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "issuer.example.com" },
            "issued": 0,
            "components": [],
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types",
                    "constraints": []
                }
            ]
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
        .code(64);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("interface"),
        "expected interface-parse diagnostic on stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

// ─── `--manifest-cap` overrides the 8 MiB default ────────────────────
//
// FC-0020 v0.2 §The 8 MiB payload cap documents the flag: a positive
// integer number of bytes, valid range (0, 1 GiB], out-of-range values
// project onto `ExitCode::Config` (65). Applied only when `--manifest`
// is `-`; ignored for path-sourced manifests. The trio below locks the
// three operator-facing shapes: legitimate override, floor rejection,
// ceiling rejection.

/// Positive: a `--manifest-cap 16777216` (16 MiB) lets the CLI accept
/// a 12 MiB stdin payload that would otherwise trip the 8 MiB default.
/// The envelope is written successfully.
///
/// The stdin payload is a legitimate FC-0019 root manifest padded with
/// a large `fc.padding` string attribute so we cross the 8 MiB
/// boundary without tripping the JSON schema layer.
#[test]
fn issue_stdin_manifest_cap_override_accepts_larger_payload() {
    let dir = tempdir("fc-cli-issue-manifest-cap-override");
    let output = dir.join("cookie.fc");

    // 12 MiB of padding is comfortably above the 8 MiB default but
    // well under the 16 MiB override we hand to the flag. The
    // surrounding JSON braces + attribute keys add a handful of bytes
    // on either side; the whole payload sits at ~12 MiB and passes.
    let padding_len = 12 * 1024 * 1024;
    let mut payload = String::with_capacity(padding_len + 256);
    payload.push_str(
        r#"{ "issuer": { "kind": "did-web", "value": "issuer.example.com" },
             "issued": 0,
             "attributes": [
               { "key": "fc.padding",
                 "value": { "kind": "string", "value": ""#,
    );
    payload.push_str(&"a".repeat(padding_len));
    payload.push_str(
        r#"" } }
             ],
             "components": [] }"#,
    );
    let default_cap = 8 * 1024 * 1024;
    assert!(
        payload.len() > default_cap,
        "test payload must exceed the default cap to be meaningful",
    );

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--manifest-cap")
        .arg("16777216") // 16 MiB
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin(payload)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );
    assert!(
        output.exists(),
        "envelope must be written when payload fits"
    );

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: `--manifest-cap 0` is a floor violation and surfaces as
/// `ExitCode::Config` (65) with a diagnostic that names both the
/// flag and the constraint (`greater than 0`). Runs before the manifest
/// read, so no manifest source needs to exist.
#[test]
fn issue_stdin_manifest_cap_zero_returns_config() {
    let dir = tempdir("fc-cli-issue-manifest-cap-zero");
    let output = dir.join("cookie.fc");

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--manifest-cap")
        .arg("0")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin("{}")
        .assert()
        .code(65);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("--manifest-cap"),
        "expected --manifest-cap in diagnostic, got:\n{stderr}",
    );
    assert!(
        stderr.contains("greater than 0"),
        "expected floor-violation diagnostic, got:\n{stderr}",
    );
    assert!(
        !output.exists(),
        "envelope must not be written on Config failure"
    );

    let _ = std::fs::remove_dir(&dir);
}

/// Negative: `--manifest-cap 1073741825` (1 GiB + 1) is over the
/// FC-0020 sanity ceiling and surfaces as `ExitCode::Config` (65). The
/// diagnostic names the offending value AND the ceiling so an operator
/// learns the boundary from a single failed invocation.
#[test]
fn issue_stdin_manifest_cap_too_large_returns_config() {
    let dir = tempdir("fc-cli-issue-manifest-cap-too-large");
    let output = dir.join("cookie.fc");

    let seed_hex = hex::encode(TEST_SEED);
    let over = 1024_usize * 1024 * 1024 + 1; // 1 GiB + 1.
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--manifest-cap")
        .arg(&over.to_string())
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin("{}")
        .assert()
        .code(65);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("--manifest-cap"),
        "expected --manifest-cap in diagnostic, got:\n{stderr}",
    );
    assert!(
        stderr.contains(&over.to_string()),
        "expected offending value in diagnostic, got:\n{stderr}",
    );
    let ceiling = 1024_usize * 1024 * 1024;
    assert!(
        stderr.contains(&ceiling.to_string()),
        "expected ceiling ({ceiling}) in diagnostic, got:\n{stderr}",
    );
    assert!(
        !output.exists(),
        "envelope must not be written on Config failure"
    );

    let _ = std::fs::remove_dir(&dir);
}
