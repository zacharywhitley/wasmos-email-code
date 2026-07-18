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
    Principal::DidWeb("parent.example.com".into())
}

fn delegate_principal() -> Principal {
    Principal::DidWeb("delegate.example.com".into())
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

    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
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
    let table =
        SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload)
        .expect("delegate manifest canonical");
    let record = manifest.delegation.expect("carries delegation");
    // Parent cookie id must be the parent envelope's SHA-256 signed
    // payload.
    let expected_parent_id = {
        use sha2::{Digest, Sha256};
        let parent_env = Envelope::parse(&parent_bytes).unwrap();
        let parent_table =
            SignatureTable::parse(&parent_env.cose_sign_bytes).unwrap();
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
    let delegate_signer = Es256Signer::from_scalar(scalar, delegate_principal())
        .expect("valid P-256 scalar");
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
    let delegate_signer = Es384Signer::from_scalar(scalar, delegate_principal())
        .expect("valid P-384 scalar");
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
    let parent_bytes =
        build_parent_envelope(&parent_signer, Some(9_999_999_999_i64));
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

/// Deterministic RSA-3072 PKCS#8 DER, hex-encoded. Byte-identical to
/// the fixture `tests/issue.rs` uses so anyone cross-referencing the
/// PS256 tests across the two files sees the same key material.
/// Compiled in (rather than regenerated per test run) because a fresh
/// 3072-bit RSA keygen takes ~1 s in release mode and >2 min in debug
/// mode — the same "compile the fixture, don't regenerate it"
/// trade-off the issue tests document at length. Regenerate with:
///
/// ```ignore
/// use rand_chacha::rand_core::SeedableRng;
/// use rsa::pkcs8::EncodePrivateKey;
/// let mut rng = rand_chacha::ChaCha20Rng::from_seed([0xC3u8; 32]);
/// let key = rsa::RsaPrivateKey::new(&mut rng, 3072).unwrap();
/// let der = key.to_pkcs8_der().unwrap();
/// println!("{}", hex::encode(der.as_bytes()));
/// ```
const DELEGATE_PS256_PKCS8_DER_HEX: &str = concat!(
    "308206fd020100300d06092a864886f70d0101010500048206e7308206e30201000282018100",
    "deb432249e80ca9dd61eefcfd43f79c7842227f13cf6f7d5c4e4d1cc58e8a4fcb958a975f20a",
    "e377ec32caac2b1d4454f5b9bc13f48bc0b0e5f6510957ebe6500c7064225826f30129afb241",
    "dee089ca51ed61e4a54b5c85d3021cc1208073098f9f79acbcb521f695ff4c230ec8c0b9b3f9",
    "a20554c8cae7c4709304405f47a9d94391784ce3a4f3f27397bf4468be360a7cec456d893367",
    "ba0424e02ba246695dc5d443896dc5abdb0eee6045897697933faf4857bac05371c14dfca0b2",
    "d69e8e30729fff239880f4f7c3b99878fa5b8c960dedc3fcc1c6fc5592d87e8e264ff3ac2d7f",
    "3a4646dac865c08420aa07085b19af79d5e1fec9075d2f63ba45303d28959b1aea7c9382e057",
    "63227fb26ccaca4ee83974aee62eb8834a1a993527e8545320260e1ca4a0b56521f7027d1c59",
    "3a7ad5731920a04b470086ee91da0019b922a19ab2930a17b0d48c9316487a6cf5ed7398eae5",
    "6dd4f24816bdc64f5aac0a778b8bf5e47c94bc77f7c32567247e39a18221dee806cd849f430a",
    "654ecc7302030100010282018017d14bbf90d8135358100cf3bc2e61b6cdd1dd55b6806f3704",
    "8cb8475386e60645484f2f570885155144895a6a6e01ddd83dd9f88461e1e4c963537d5d52d4",
    "59e14aafdae074a1ee90e7c277baff669d25afee95467c4dd3de224eb2f4e7e7e5b0df8c62c5",
    "f7d53f0b01b7c1d415f24eaa09dba3185335281e612fc7f79e790a983adab6f3fa30ad0a5404",
    "79a7365089750bb13527a6d1c1992a524b4b3f5aaa7025f53297e30e8df7aa9c21ddadfae9f1",
    "0c91917a1875f336aa46cdeaddd58802646a03c25ae3c7b733bd0cc79b01d0c498dd17a66637",
    "7b7868fd889150bd7fb28ffc665533803e5a0396466bf2398ea68e3e33578b16019fc07fa1a3",
    "b37ada80559b431cc927a514ad015afab61f7c4758ecca22c936132669c5cb28c3b81d6ec0ff",
    "38c750f76da14df5252605237a9f114dbdb89f78313532c75b44c30336d7494dde1b564ab3bf",
    "47d1e8477d87f26337ce866d4f7e2c70fc96360568975da7aad129b3cf863af37f64a2241684",
    "0f65ec1dd185bbbad6fa3eacc3ade5e7f90281c100e1f3b74294394fb139a1b4cf1de240813b",
    "85dfdc43a3878b462a06d96e7ad9532be589046b2840994f13b037a4a175dd52e585737a1c45",
    "1298e5e5a4e02395f96790c443d3c82d02c1543d1bdc38d354d8c1e918f3d30b8ab7c7d6e51e",
    "2ce8961d7e25c4c1479b456f56241ee2ef908d2a5324bd4cca530cb19368bd2af58f68f40c9a",
    "5d7520b7e0d4fef7007e62ef5b950836728a83e222a30853392831d956492417547d8bae7df6",
    "ebb2a244e1173a8909d23021c6ac96e16ea0759b1f67950281c100fc51e6b68f73d4a43b567c",
    "c33a46e796f3517f3e55e01ddd7b7eb71328223efb894b4cfdf24be20763fe1556bd637e9e43",
    "3b2f8e21193346d251c370a41b723c0a5b2949432e85c1be703ef90333af36f1e8984ef10344",
    "e08ae838b2feabbc3ab27cf478a7f85419af7bb5603517846d8de959992fad3c99e16f249e9b",
    "1356a766bcf0818886bca529cb184a42a7cd08b7577f2d77de83c5ead7a0112d7cea557636e5",
    "e5fc27c9a6f195782b8d680f501bd899c981549ca0274fca45371dc1e70281c011d0743f648e",
    "4c312dd908f75764d22f1e3144e009d927c39c498df6b09630f234c0c917b7171a58bbfa5267",
    "60ac762d77eeaea1d71bc97a58e1af445b8392bc7224e0c4743b11096992a9aabba7234a4a38",
    "a797170a299bcb378f42cb2941412c9c188035b8de8e0fe41bbeefa7719f1f9a248864388369",
    "b9ca64749da174a812adb7b1ec9d22c23028d5f28d0461d8b79c4926a8b3132e25ea6f1d4f84",
    "f69cadf1918150d0a5763af48445f4e6463d90365d02fc76bc7ebcd14b075aae942d0281c100",
    "b310b4b92ec937496e4b0cb3c831f5bd2ce4d376bb9f17d2cd07ba893fdc3df269172586bb63",
    "9aff3fb95c0f78cc99595bc12f18a0e8af793d5d8563f532fd391ae8633e790d1523d030fc9f",
    "dfe3d81f1842c7848e8a9161017398797f3f05906a873f40398484bacdccef855d6859351e97",
    "525ce2770120fbd9d29534dcde8c62df079805fa08faf5d40a62f936f8cd8cbfeda3a9042364",
    "5c2bb68f3a47024eb05c797f641a2083f7c2e9cb8ec920c4eb5e2695d8d0e16ecf37530717fc",
    "68550281c072bce850e304a1e96e1a3fb34c6b6effa701119a2bf7fc192b88a7819b742629fc",
    "a8a926f5cbbdc4c1df6db5b1bb4548e3718ec258ac1e599005531473f980b2183fe82083b822",
    "58c335c71b7af316bbe8b349e8fd8db41fcab6263674f6acd94a8befcb694aa545c51890dafb",
    "9d4bb3a2c6da28ffae2bbb2cd7d27aef165a7f2e063860beaba9529b70a5a645a6533ad5d2fd",
    "08dcfce7b148238e34920f3fdcc1223b85fe19ff4db9a47cb87e4208c592affca172011b6deb",
    "308fdc3ddfe162",
);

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
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;

    let dir = tempdir("fc-cli-delegate-ps256");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");
    let trust_store = dir.join("trust-store.toml");
    let signer_file = dir.join("signer.pkcs8.hex");

    // Decode the compiled-in fixture once — cheap even in debug mode.
    let pkcs8_der = hex::decode(DELEGATE_PS256_PKCS8_DER_HEX).expect("hex fixture");
    let rsa_key = rsa::RsaPrivateKey::from_pkcs8_der(&pkcs8_der).expect("pkcs8 parses");
    // Route through PKCS#1 DER so `RsaPssSigner::from_pkcs1_der`'s
    // width-inference path is the one that sets the signer's width.
    let pkcs1_der = rsa_key.to_pkcs1_der().expect("pkcs1 re-encode");

    // Parent signer — the RSA key with the parent principal.
    let parent_signer = RsaPssSigner::from_pkcs1_der(
        pkcs1_der.as_bytes(),
        parent_principal(),
        Vec::new(),
    )
    .expect("RsaPssSigner from parent key material");
    let parent_bytes = build_parent_envelope_ps256(&parent_signer, None);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Delegate signer — same key, delegate principal. Used only to
    // extract the matching public key components for the trust store;
    // the CLI itself reads the private key from `signer_file`.
    let delegate_signer = RsaPssSigner::from_pkcs1_der(
        pkcs1_der.as_bytes(),
        delegate_principal(),
        Vec::new(),
    )
    .expect("RsaPssSigner from delegate key material");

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
    write_file(&signer_file, DELEGATE_PS256_PKCS8_DER_HEX);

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

    // Extract the RSA public-key components in the exact shape the
    // wave-12 fc-trust-store PS256 schema expects — hex-encoded
    // big-endian modulus and exponent.
    let (parent_modulus, parent_exponent) = parent_signer.public_key_components();
    let (delegate_modulus, delegate_exponent) = delegate_signer.public_key_components();
    // Same key material in both signers — sanity-check before we
    // stamp the two rows.
    assert_eq!(parent_modulus, delegate_modulus);
    assert_eq!(parent_exponent, delegate_exponent);
    let modulus_hex = hex::encode(&parent_modulus);
    let exponent_hex = hex::encode(&parent_exponent);
    write_file(
        &trust_store,
        &two_row_trust_config_ps256(&modulus_hex, &exponent_hex),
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
