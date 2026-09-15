//! Integration tests for `fc delegate`.
//!
//! The positive tests build a parent envelope directly through
//! `fc_issuer::issue` (the same shape `tests/verify.rs` uses for its
//! delegation fixtures), then drive the `fc` binary against a JSON
//! delegation spec plus a fresh signing key. The child envelope is
//! asserted to:
//!
//! 1. Round-trip through [`fc_artifact::Envelope::parse`] and
//!    [`fc_manifest::Manifest::parse_canonical`], recovering the same
//!    logical delegate manifest (with the correct parent cookie id and
//!    depth).
//! 2. Pass `fc verify --parent-envelope <parent> --trust-config <toml>`
//!    when a trust store lists both the parent's and the delegate's
//!    Ed25519 public keys.
//!
//! The negative tests cover the three operator-facing failure modes
//! called out on the wave-11 task: `expires` exceeds parent (Framing),
//! `--algorithm` unknown (clap usage exit 2), and `--parent` missing
//! (clap usage exit 2).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::{Envelope, ENVELOPE_VERSION_1};
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signature::SignatureTable;
use fc_signer_software::{Ed25519Signer, Es256Signer, Es384Signer, RsaPssSigner};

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

fn parent_principal() -> Principal {
    Principal::did_web("parent.example.com")
}

fn delegate_principal() -> Principal {
    Principal::did_web("delegate.example.com")
}

/// Build a minimal root envelope signed by `signer`. No components,
/// no `expires` bound so the fixture never ages out.
fn build_parent_envelope(signer: &Ed25519Signer, expires: Option<i64>) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: parent_principal(),
        issued: 0,
        not_before: None,
        expires,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &BTreeMap::new(), signer).unwrap()
}

/// Deterministic Ed25519 seeds so the CI logs stay diffable.
const PARENT_SEED: [u8; 32] = [0x11; 32];
const DELEGATE_SEED: [u8; 32] = [0x22; 32];

fn two_row_trust_config_toml(parent_pk_hex: &str, delegate_pk_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "parent.example.com"
principal = {{ type = "did-web", value = "parent.example.com" }}
algorithm = "EdDSA"
key       = "{parent_pk_hex}"

[[signer]]
label     = "delegate.example.com"
principal = {{ type = "did-web", value = "delegate.example.com" }}
algorithm = "EdDSA"
key       = "{delegate_pk_hex}"
"#,
    )
}

/// Trust config for a delegate signed with a non-Ed25519 algorithm.
/// The parent stays on Ed25519 (its key material is baked into the
/// deterministic PARENT_SEED); only the delegate's row switches
/// algorithm.
fn two_row_trust_config_mixed_alg(
    parent_pk_hex: &str,
    delegate_alg: &str,
    delegate_pk_hex: &str,
) -> String {
    format!(
        r#"
[[signer]]
label     = "parent.example.com"
principal = {{ type = "did-web", value = "parent.example.com" }}
algorithm = "EdDSA"
key       = "{parent_pk_hex}"

[[signer]]
label     = "delegate.example.com"
principal = {{ type = "did-web", value = "delegate.example.com" }}
algorithm = "{delegate_alg}"
key       = "{delegate_pk_hex}"
"#,
    )
}

/// Positive round-trip: parent → JSON delegation spec → `fc delegate`
/// → envelope → `fc verify` with `--parent-envelope`.
#[test]
fn delegate_writes_envelope_that_roundtrips_and_verifies() {
    let dir = tempdir("fc-cli-delegate-roundtrip");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Minimal delegation spec: one attribute, no components,
    // depth=1 (direct delegate of a root parent).
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "attributes": [
                { "key": "fc.audience",
                  "value": { "kind": "string", "value": "internal-docs" } }
            ],
            "components": [],
            "depth": 1
        }"#,
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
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
    assert!(
        stdout.contains("wrote") && stdout.contains(&output.display().to_string()),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Round-trip: the bytes on disk parse cleanly through
    // fc_artifact::Envelope and the payload canonically decodes back
    // into a delegate manifest carrying the parent cookie id at
    // depth 1.
    let bytes = std::fs::read(&output).expect("delegate envelope readable");
    let env = Envelope::parse(&bytes).expect("envelope parses");
    assert_eq!(env.version, ENVELOPE_VERSION_1);
    let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload).expect("delegate manifest canonical");
    let record = manifest.delegation.expect("carries delegation");
    // Parent cookie id must be the parent envelope's SHA-256 signed
    // payload.
    let expected_parent_id = {
        use sha2::{Digest, Sha256};
        let parent_env = Envelope::parse(&parent_bytes).unwrap();
        let parent_table = SignatureTable::parse(&parent_env.cose_sign_bytes).unwrap();
        let mut h = Sha256::new();
        h.update(&parent_table.payload);
        let d: [u8; 32] = h.finalize().into();
        d
    };
    assert_eq!(record.parent, expected_parent_id);
    assert_eq!(record.depth, Some(1));

    // fc verify round-trip: with both trusted keys and the parent
    // envelope handed in, the delegate must pass end-to-end.
    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_signer = Ed25519Signer::from_seed(DELEGATE_SEED, delegate_principal());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    write_file(
        &trust_store,
        &two_row_trust_config_toml(&parent_pk_hex, &delegate_pk_hex),
    );

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&output)
        .assert()
        .code(0);
    let verify_stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        verify_stdout.contains("cryptographic"),
        "expected cryptographic verification note, got:\n{verify_stdout}",
    );
    assert!(
        verify_stdout.contains("delegation-depth : 1"),
        "expected delegation-depth 1, got:\n{verify_stdout}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// ES256-signed delegate. Reuses the same Ed25519 parent (the parent
/// envelope's signing algorithm is orthogonal to the child's; each
/// signer only signs its own cookie).
#[test]
fn delegate_es256_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-delegate-es256");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1
        }"#,
    );

    // Deterministic P-256 scalar. Same shape used by `fc issue`'s
    // wave-11 test suite.
    let mut scalar = [0u8; 32];
    scalar[31] = 0x03;
    let delegate_signer =
        Es256Signer::from_scalar(scalar, delegate_principal()).expect("valid P-256 scalar");
    let pkcs8_hex = {
        use p256::pkcs8::EncodePrivateKey;
        let secret = p256::SecretKey::from_slice(&scalar).unwrap();
        hex::encode(secret.to_pkcs8_der().unwrap().as_bytes())
    };

    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--algorithm")
        .arg("ES256")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    // Verify round-trip. Trust store lists parent as Ed25519 and
    // delegate as ES256.
    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_sec1());
    write_file(
        &trust_store,
        &two_row_trust_config_mixed_alg(&parent_pk_hex, "ES256", &delegate_pk_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// ES384-signed delegate. Same shape as the ES256 test, different
/// curve.
#[test]
fn delegate_es384_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-delegate-es384");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1
        }"#,
    );

    let mut scalar = [0u8; 48];
    scalar[47] = 0x07;
    let delegate_signer =
        Es384Signer::from_scalar(scalar, delegate_principal()).expect("valid P-384 scalar");
    let pkcs8_hex = {
        use p384::pkcs8::EncodePrivateKey;
        let secret = p384::SecretKey::from_slice(&scalar).unwrap();
        hex::encode(secret.to_pkcs8_der().unwrap().as_bytes())
    };

    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--algorithm")
        .arg("es384")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_sec1());
    write_file(
        &trust_store,
        &two_row_trust_config_mixed_alg(&parent_pk_hex, "ES384", &delegate_pk_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// Delegate `expires` MUST NOT exceed the parent's. The CLI rejects
/// the mismatch as [`ExitCode::Framing`] before signing.
#[test]
fn delegate_expires_exceeds_parent_maps_to_framing() {
    let dir = tempdir("fc-cli-delegate-widens");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    // Parent expires at 1_000_000. Child asks for 2_000_000.
    let parent_bytes = build_parent_envelope(&parent_signer, Some(1_000_000));
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "expires": 2000000,
            "components": [],
            "depth": 1
        }"#,
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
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

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("exceeds parent") && stderr.contains("FC-0007"),
        "expected attenuation diagnostic on stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Delegate `expires` equal to parent's is accepted (no widening).
/// Guards against an off-by-one that treated the boundary as widening.
#[test]
fn delegate_expires_equal_to_parent_is_accepted() {
    let dir = tempdir("fc-cli-delegate-boundary");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, Some(9_999_999_999_i64));
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "expires": 9999999999,
            "components": [],
            "depth": 1
        }"#,
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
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

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Unknown `--algorithm` value: clap rejects the invocation before
/// `run` is reached, at its usage-error exit code (2). The error text
/// enumerates the accepted values.
#[test]
fn delegate_unknown_algorithm_maps_to_clap_usage_error() {
    let dir = tempdir("fc-cli-delegate-unknown-alg");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0, "components": [], "depth": 1 }"#,
    );

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--algorithm")
        .arg("mayfly-dsa")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(DELEGATE_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(2);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    for name in ["eddsa", "es256", "es384", "ps256"] {
        assert!(
            stderr.contains(name),
            "expected `{name}` in clap error, got:\n{stderr}",
        );
    }

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Missing `--parent` flag: clap rejects the invocation before `run`.
#[test]
fn delegate_missing_parent_flag_is_a_clap_usage_error() {
    let dir = tempdir("fc-cli-delegate-missing-parent");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0, "components": [], "depth": 1 }"#,
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(DELEGATE_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(2);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// A malformed parent envelope surfaces as Framing.
#[test]
fn delegate_bad_parent_envelope_maps_to_framing() {
    let dir = tempdir("fc-cli-delegate-bad-parent");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    // Garbage bytes — not a valid FC-0002 frame.
    std::fs::write(&parent_path, [0u8; 8]).unwrap();
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0, "components": [], "depth": 1 }"#,
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(DELEGATE_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Malformed JSON delegation spec: surfaces as Framing.
#[test]
fn delegate_bad_json_maps_to_framing() {
    let dir = tempdir("fc-cli-delegate-bad-json");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    write_file(&manifest_json, "{ not valid json");

    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(DELEGATE_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Signer that fails to load (62-char inline seed — neither a valid
/// 64-char hex string nor an existing file) surfaces as Config.
#[test]
fn delegate_bad_seed_length_maps_to_config() {
    let dir = tempdir("fc-cli-delegate-bad-seed");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0, "components": [], "depth": 1 }"#,
    );

    let too_short = "0".repeat(62);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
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

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

// ---------------------------------------------------------------------------
// PS256 round-trip.
// ---------------------------------------------------------------------------

/// Build a two-row PS256 trust config. The parent and delegate share
/// key material (same RSA-3072 modulus + exponent) but sit under
/// distinct principals so a `fc.signer` structural match still walks
/// through both trust entries correctly.
fn two_row_trust_config_ps256(modulus_hex: &str, exponent_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "parent.example.com"
principal = {{ type = "did-web", value = "parent.example.com" }}
algorithm = "PS256"
modulus   = "{modulus_hex}"
exponent  = "{exponent_hex}"

[[signer]]
label     = "delegate.example.com"
principal = {{ type = "did-web", value = "delegate.example.com" }}
algorithm = "PS256"
modulus   = "{modulus_hex}"
exponent  = "{exponent_hex}"
"#,
    )
}

/// Build a minimal root envelope signed by an RSA-PSS signer. Mirror
/// of [`build_parent_envelope`] but takes an [`RsaPssSigner`] instead
/// of [`Ed25519Signer`].
fn build_parent_envelope_ps256(signer: &RsaPssSigner, expires: Option<i64>) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: parent_principal(),
        issued: 0,
        not_before: None,
        expires,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),

        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &BTreeMap::new(), signer).unwrap()
}

/// PS256 round-trip: an RSA-3072 parent envelope, `fc delegate
/// --algorithm ps256` producing an RSA-3072 delegate envelope, and
/// `fc verify --parent-envelope <parent> --trust-config <toml>`
/// walking both signatures against a trust store carrying the same
/// PS256 modulus + exponent under two distinct principals. Locks in
/// the wave-12 fc-trust-store PS256 schema (`algorithm = "PS256"`,
/// `modulus`, `exponent`) end-to-end through the delegate producer
/// path.
///
/// Parent and delegate share the same RSA key material (different
/// principals) so the test carries a single compiled-in PKCS#8 DER
/// fixture; a fresh RSA-3072 keygen takes >2 min in debug mode.
#[test]
fn delegate_ps256_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-delegate-ps256");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");
    let signer_file = dir.join("signer.pkcs8.hex");

    // Parent signer — the shared RSA key with the parent principal.
    let parent_signer = deterministic_rsa3072_signer(parent_principal());
    let parent_bytes = build_parent_envelope_ps256(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Delegate signer — same key, delegate principal. Used only to
    // extract the matching public key components for the trust store;
    // the CLI itself reads the private key from `signer_file`.
    let delegate_signer = deterministic_rsa3072_signer(delegate_principal());

    // Minimal delegation spec — same shape as the Ed25519 positive
    // path uses, but the delegate principal will be signed with PS256.
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1
        }"#,
    );

    // The CLI accepts the signer material as a file path (a file
    // whose contents are hex-decoded to PKCS#8 DER, per
    // `read_signer_material` in signing_common.rs). 3072-bit PKCS#8
    // DER hex is ~3600 chars — too long for a comfortable command
    // line on some shells, so we route through a file.
    write_file(&signer_file, TEST_PS256_PKCS8_DER_HEX);

    // Invoke `fc delegate --algorithm ps256`.
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--algorithm")
        .arg("ps256")
        .arg("--parent")
        .arg(&parent_path)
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
        stdout.contains("wrote") && stdout.contains(&output.display().to_string()),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Sanity-check the two signers really do share the RSA public key,
    // then splice its shared (modulus, exponent) into the wave-12
    // fc-trust-store PS256 rows via the shared `common` helpers.
    assert_eq!(
        parent_signer.public_key_components(),
        delegate_signer.public_key_components(),
    );
    write_file(
        &trust_store,
        &two_row_trust_config_ps256(rsa3072_public_modulus_hex(), rsa3072_public_exponent_hex()),
    );

    // `fc verify --parent-envelope <parent> --trust-config <toml>`
    // must accept the RSA-PSS-signed delegate. Exit code 0 is the
    // smoke assertion this test locks in.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_file(&signer_file);
    let _ = std::fs::remove_dir(&dir);
}

// ─── `--manifest -` reads JSON from stdin ────────────────────────────
//
// FC-0012 §fc delegate documents `-` as the stdin sentinel — the same
// UX improvement the wave-15 landing added to `fc issue`, applied to
// the delegate producer path. The payload is capped at 8 MiB
// (fc-cli/src/signing_common.rs::STDIN_MANIFEST_CAP); anything larger
// is refused as Framing (64).

/// Positive: `fc delegate --manifest -` reads the JSON delegation
/// spec from stdin and produces a delegate envelope that round-trips
/// through `fc verify --parent-envelope <parent>`.
#[test]
fn delegate_stdin_dash_reads_from_pipe() {
    let dir = tempdir("fc-cli-delegate-stdin-dash");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Delegation spec handed to the CLI via stdin instead of
    // `--manifest <path>`. Minimal shape: no attributes, no
    // components, depth 1.
    let manifest_json = r#"{
        "issuer": { "kind": "did-web", "value": "delegate.example.com" },
        "issued": 0,
        "components": [],
        "depth": 1
    }"#;

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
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

    // The delegate envelope must round-trip through `fc verify` with
    // the parent envelope handed in; identical trust posture to the
    // on-disk round-trip test.
    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_signer = Ed25519Signer::from_seed(DELEGATE_SEED, delegate_principal());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    write_file(
        &trust_store,
        &two_row_trust_config_toml(&parent_pk_hex, &delegate_pk_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: piping more than the 8 MiB cap surfaces as Framing (64)
/// with a diagnostic that names the cap AND the observed byte count
/// (`seen`). Locks the same UX contract as the `fc issue` counterpart
/// per FC-0020 §The `ManifestReadError` enum.
#[test]
fn delegate_stdin_too_large_returns_framing() {
    let dir = tempdir("fc-cli-delegate-stdin-too-large");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    let cap = 8 * 1024 * 1024;
    let padding_len = cap + 128;
    let mut payload = String::with_capacity(padding_len + 128);
    payload.push_str(r#"{ "issuer": { "kind": "did-web", "value": ""#);
    payload.push_str(&"a".repeat(padding_len));
    payload.push_str(r#"" }, "issued": 0, "components": [], "depth": 1 }"#);
    assert!(payload.len() > cap);

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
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
    assert!(!output.exists(), "delegate must not be written on failure");

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: an empty stdin (writer closed without sending anything)
/// surfaces as Framing (64) with a diagnostic that names stdin, so
/// the operator learns which half of the pipeline is broken.
#[test]
fn delegate_stdin_empty_returns_framing() {
    let dir = tempdir("fc-cli-delegate-stdin-empty");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin("")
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
        "delegate must not be written on empty stdin"
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

// ─── `--manifest-cap` overrides the 8 MiB default ────────────────────
//
// FC-0020 v0.2 §The 8 MiB payload cap documents the flag: a positive
// integer number of bytes, valid range (0, 1 GiB], out-of-range values
// project onto `ExitCode::Config` (65). Mirror of the `fc issue`
// trio — kept in step so an operator learning one subcommand's
// override behaviour learns both.

/// Positive: a `--manifest-cap 16777216` (16 MiB) lets `fc delegate`
/// accept a 12 MiB stdin payload that would otherwise trip the 8 MiB
/// default. The delegate envelope is written successfully.
#[test]
fn delegate_stdin_manifest_cap_override_accepts_larger_payload() {
    let dir = tempdir("fc-cli-delegate-manifest-cap-override");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // 12 MiB of padding on a delegation spec. Same shape as the
    // `fc issue` override test but with the extra `depth: 1` field
    // FC-0019 §Delegation schema requires.
    let padding_len = 12 * 1024 * 1024;
    let mut payload = String::with_capacity(padding_len + 256);
    payload.push_str(
        r#"{ "issuer": { "kind": "did-web", "value": "delegate.example.com" },
             "issued": 0,
             "attributes": [
               { "key": "fc.padding",
                 "value": { "kind": "string", "value": ""#,
    );
    payload.push_str(&"a".repeat(padding_len));
    payload.push_str(
        r#"" } }
             ],
             "components": [],
             "depth": 1 }"#,
    );
    let default_cap = 8 * 1024 * 1024;
    assert!(
        payload.len() > default_cap,
        "test payload must exceed the default cap to be meaningful",
    );

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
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
        "delegate must be written when payload fits"
    );

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: `--manifest-cap 0` is a floor violation and surfaces as
/// `ExitCode::Config` (65). The range check runs before the parent
/// envelope is even opened.
#[test]
fn delegate_stdin_manifest_cap_zero_returns_config() {
    let dir = tempdir("fc-cli-delegate-manifest-cap-zero");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    let seed_hex = hex::encode(DELEGATE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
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
        "delegate must not be written on Config failure"
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: `--manifest-cap 1073741825` (1 GiB + 1) is over the
/// FC-0020 sanity ceiling and surfaces as `ExitCode::Config` (65).
#[test]
fn delegate_stdin_manifest_cap_too_large_returns_config() {
    let dir = tempdir("fc-cli-delegate-manifest-cap-too-large");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    let seed_hex = hex::encode(DELEGATE_SEED);
    let over = 1024_usize * 1024 * 1024 + 1; // 1 GiB + 1.
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("delegate")
        .arg("--parent")
        .arg(&parent_path)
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
        "delegate must not be written on Config failure"
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}
