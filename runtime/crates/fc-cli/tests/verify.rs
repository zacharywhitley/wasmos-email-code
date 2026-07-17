//! Integration tests for `fc verify` — spawn the built binary against
//! a signed fixture and confirm the fc-verify-backed pipeline lands at
//! exit 0 with the current trust-note wording, and that mapping flags
//! translate the (successful) allow into other codes correctly.
//!
//! The `--trust-config` variant tests exercise the crypto path end to
//! end: build a signed fixture with a real Ed25519 key via
//! `fc-signer-software`, write a matching TOML trust store, and assert
//! that the correct key produces exit 0 with the "cryptographic" note
//! while a mismatched key produces exit 1 (Deny).

use std::collections::BTreeMap;
use std::io::Write;

use assert_cmd::Command;
use fc_issuer::{Signer, SignerError};
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signature::Algorithm;
use fc_signer_software::Ed25519Signer;
use sha2::{Digest, Sha256};

struct StubSigner;

impl Signer for StubSigner {
    fn algorithm(&self) -> Algorithm {
        Algorithm::EdDSA
    }
    fn kid(&self) -> Vec<u8> {
        vec![]
    }
    fn signer_principal(&self) -> Principal {
        Principal::DidWeb("signer.example.com".into())
    }
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        let mut h = Sha256::new();
        h.update(message);
        Ok(h.finalize().to_vec())
    }
}

fn write_empty_fixture(path: &std::path::Path) {
    // `issued = 0` sits at the Unix epoch — always in the past, no
    // stale-fixture drift over time. `expires = None` so the artifact
    // never expires.
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::DidWeb("auth.example.com".into()),
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
    };
    let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &StubSigner).unwrap();
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&bytes).unwrap();
}

fn tempdir(name: &str) -> std::path::PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

#[test]
fn verify_fc_verify_backed_exits_allow() {
    let dir = tempdir("fc-cli-verify-allow");
    let artifact = dir.join("cookie.fc");
    write_empty_fixture(&artifact);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg(&artifact)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("no trust policy configured"),
        "expected trust-note substring, got:\n{stdout}",
    );

    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn verify_missing_file_exits_framing() {
    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("/definitely/not/a/real/path/cookie.fc")
        .assert()
        .code(64);
}

#[test]
fn verify_garbage_input_exits_framing() {
    let dir = tempdir("fc-cli-verify-framing");
    let artifact = dir.join("garbage.fc");
    let mut f = std::fs::File::create(&artifact).unwrap();
    f.write_all(b"not-a-real-artifact").unwrap();
    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg(&artifact)
        .assert()
        .code(64);
    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_dir(&dir);
}

// ─── --trust-config crypto path ──────────────────────────────────

/// The signer principal used for both crypto tests. Kept as a helper so
/// the artifact-issuing signer and the trust-config row cannot drift.
fn crypto_signer_principal() -> Principal {
    Principal::DidWeb("crypto.example.com".into())
}

/// Build a minimal, well-formed signed envelope using `signer`.
fn build_crypto_envelope(signer: &Ed25519Signer) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::DidWeb("auth.example.com".into()),
        // `issued = 0` is safely in the past for every wall clock; no
        // expires bound means the fixture never ages out.
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
    };
    fc_issuer::issue(&manifest, &BTreeMap::new(), signer).unwrap()
}

/// Render a `[[signer]]` block for the Ed25519 principal in
/// `crypto_signer_principal`, using `pubkey_hex` as the key material.
fn trust_config_toml(pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "crypto.example.com"
principal = {{ type = "did-web", value = "crypto.example.com" }}
algorithm = "EdDSA"
key       = "{pubkey_hex}"
"#,
    )
}

#[test]
fn verify_with_matching_trust_config_exits_allow_and_reports_cryptographic() {
    let dir = tempdir("fc-cli-verify-trust-ok");
    let artifact = dir.join("cookie.fc");
    let config = dir.join("trust-store.toml");

    // Fixed seed so the pubkey hex is stable across runs (helps when
    // the test fails: the value in the TOML matches the value on the
    // wire).
    let signer = Ed25519Signer::from_seed([7; 32], crypto_signer_principal());
    let bytes = build_crypto_envelope(&signer);
    std::fs::write(&artifact, bytes).unwrap();

    let pubkey_hex = hex::encode(signer.public_key_bytes());
    std::fs::write(&config, trust_config_toml(&pubkey_hex)).unwrap();

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg(&artifact)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("cryptographic"),
        "expected 'cryptographic' in verify stdout, got:\n{stdout}",
    );

    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn verify_with_wrong_key_in_trust_config_exits_deny() {
    let dir = tempdir("fc-cli-verify-trust-wrong-key");
    let artifact = dir.join("cookie.fc");
    let config = dir.join("trust-store.toml");

    // Sign with seed A; hand the CLI the pubkey that corresponds to
    // seed B. Principal matches (structural filter passes), but the
    // crypto verify fails and fc-verify aggregates to
    // NoVerifiedSignature, which the CLI maps to exit 1 (Deny).
    let signer = Ed25519Signer::from_seed([7; 32], crypto_signer_principal());
    let attacker = Ed25519Signer::from_seed([8; 32], crypto_signer_principal());
    let bytes = build_crypto_envelope(&signer);
    std::fs::write(&artifact, bytes).unwrap();

    let wrong_pubkey_hex = hex::encode(attacker.public_key_bytes());
    std::fs::write(&config, trust_config_toml(&wrong_pubkey_hex)).unwrap();

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg(&artifact)
        .assert()
        .code(1);

    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}
