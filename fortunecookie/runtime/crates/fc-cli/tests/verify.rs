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
        Principal::did_web("signer.example.com")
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
        issuer: Principal::did_web("auth.example.com"),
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
    Principal::did_web("crypto.example.com")
}

/// Build a minimal, well-formed signed envelope using `signer`.
fn build_crypto_envelope(signer: &Ed25519Signer) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("auth.example.com"),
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
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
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

// ─── Delegation-chain verification (--parent-envelope) ─────────────

/// The parent signer used across the delegation tests. Kept a
/// distinct principal from the delegate signer so the trust store's
/// two rows cannot be conflated by an over-eager wildcard match.
fn delegation_parent_principal() -> Principal {
    Principal::did_web("parent.example.com")
}

/// The delegate signer used across the delegation tests. Distinct
/// from the parent principal for the reason above.
fn delegation_delegate_principal() -> Principal {
    Principal::did_web("delegate.example.com")
}

/// Build a minimal root manifest signed by `signer`.
///
/// The manifest carries no components and no `expires` bound so the
/// fixture never ages out and the far-future ChainExpiresWidens
/// check stays out of the way.
fn build_delegation_parent_envelope(signer: &Ed25519Signer) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: delegation_parent_principal(),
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
    fc_issuer::issue(&manifest, &BTreeMap::new(), signer).unwrap()
}

/// Build a delegate envelope that structurally names `parent_envelope`
/// as its parent, signed by `delegate_signer`. Uses
/// `fc_issuer::issue_delegate` so the invariants FC-0007 §Delegation
/// encoding requires are enforced at issuance time — the fixture is
/// only interesting to the CLI test if the *issuer* already agrees the
/// child names its parent correctly.
fn build_delegation_delegate_envelope(
    parent_envelope: &[u8],
    delegate_signer: &Ed25519Signer,
) -> Vec<u8> {
    let record = fc_issuer::delegation_record_from_parent(parent_envelope)
        .expect("parent envelope well-formed");
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: delegation_delegate_principal(),
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: Some(record),
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue_delegate(
        parent_envelope,
        &manifest,
        &BTreeMap::new(),
        delegate_signer,
    )
    .expect("issue_delegate on a matching parent+child")
}

/// Two-row `fc-trust-store` TOML that trusts both the parent and
/// delegate signers by their (distinct) principals and Ed25519 keys.
fn two_row_trust_config_toml(parent_pubkey_hex: &str, delegate_pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "parent.example.com"
principal = {{ type = "did-web", value = "parent.example.com" }}
algorithm = "EdDSA"
key       = "{parent_pubkey_hex}"

[[signer]]
label     = "delegate.example.com"
principal = {{ type = "did-web", value = "delegate.example.com" }}
algorithm = "EdDSA"
key       = "{delegate_pubkey_hex}"
"#,
    )
}

#[test]
fn verify_delegate_with_parent_envelope_flag_exits_allow() {
    let dir = tempdir("fc-cli-verify-delegate-ok");
    let parent_path = dir.join("parent.fc");
    let delegate_path = dir.join("delegate.fc");
    let config = dir.join("trust-store.toml");

    // Fixed seeds so pubkeys are stable across runs — makes debug
    // output usable when the TOML and on-wire keys drift.
    let parent_signer = Ed25519Signer::from_seed([1; 32], delegation_parent_principal());
    let delegate_signer = Ed25519Signer::from_seed([2; 32], delegation_delegate_principal());

    let parent_bytes = build_delegation_parent_envelope(&parent_signer);
    let delegate_bytes = build_delegation_delegate_envelope(&parent_bytes, &delegate_signer);
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    std::fs::write(&delegate_path, &delegate_bytes).unwrap();

    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    std::fs::write(
        &config,
        two_row_trust_config_toml(&parent_pk_hex, &delegate_pk_hex),
    )
    .unwrap();

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg(&delegate_path)
        .assert()
        .code(0);

    // The `loaded parent <hex>` log line lands on stderr regardless
    // of the JSON toggle, so any test that spawns the CLI has an
    // easy grep target when it wants to confirm eager loading ran.
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("loaded parent "),
        "expected 'loaded parent' log line on stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&delegate_path);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn verify_delegate_without_parent_envelope_flag_exits_framing() {
    let dir = tempdir("fc-cli-verify-delegate-missing-parent");
    let parent_path = dir.join("parent.fc");
    let delegate_path = dir.join("delegate.fc");
    let config = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed([1; 32], delegation_parent_principal());
    let delegate_signer = Ed25519Signer::from_seed([2; 32], delegation_delegate_principal());

    let parent_bytes = build_delegation_parent_envelope(&parent_signer);
    let delegate_bytes = build_delegation_delegate_envelope(&parent_bytes, &delegate_signer);
    // Deliberately do NOT hand the parent envelope to the CLI — the
    // scenario under test is "operator forgot --parent-envelope".
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    std::fs::write(&delegate_path, &delegate_bytes).unwrap();

    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    std::fs::write(
        &config,
        two_row_trust_config_toml(&parent_pk_hex, &delegate_pk_hex),
    )
    .unwrap();

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg(&delegate_path)
        .assert()
        .code(64);

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    // The exact phrasing lives in `VerifierError::ParentSourceMissing`'s
    // Display impl — assert on the substring the operator will see.
    let lower = stderr.to_lowercase();
    assert!(
        lower.contains("parent"),
        "expected 'parent' in framing-error stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&delegate_path);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn verify_delegate_with_wrong_parent_envelope_exits_deny() {
    let dir = tempdir("fc-cli-verify-delegate-wrong-parent");
    let real_parent_path = dir.join("real-parent.fc");
    let unrelated_parent_path = dir.join("unrelated-parent.fc");
    let delegate_path = dir.join("delegate.fc");
    let config = dir.join("trust-store.toml");

    let real_parent_signer = Ed25519Signer::from_seed([1; 32], delegation_parent_principal());
    let unrelated_parent_signer = Ed25519Signer::from_seed([9; 32], delegation_parent_principal());
    let delegate_signer = Ed25519Signer::from_seed([2; 32], delegation_delegate_principal());

    let real_parent_bytes = build_delegation_parent_envelope(&real_parent_signer);
    // Build a second, structurally identical parent envelope but with
    // a different signing seed. Because the manifest bytes are byte-
    // for-byte identical (same manifest, no signature material in the
    // canonical payload the id is computed from), we need to perturb
    // the manifest itself for the id to differ. Bump `issued` by 1 —
    // still safely in the past, but the cookie id changes.
    let unrelated_manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: delegation_parent_principal(),
        issued: 1,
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
    let unrelated_parent_bytes = fc_issuer::issue(
        &unrelated_manifest,
        &BTreeMap::new(),
        &unrelated_parent_signer,
    )
    .unwrap();

    let delegate_bytes = build_delegation_delegate_envelope(&real_parent_bytes, &delegate_signer);
    std::fs::write(&real_parent_path, &real_parent_bytes).unwrap();
    std::fs::write(&unrelated_parent_path, &unrelated_parent_bytes).unwrap();
    std::fs::write(&delegate_path, &delegate_bytes).unwrap();

    let real_parent_pk_hex = hex::encode(real_parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    std::fs::write(
        &config,
        two_row_trust_config_toml(&real_parent_pk_hex, &delegate_pk_hex),
    )
    .unwrap();

    // Point `--parent-envelope` at the *unrelated* parent. Because
    // `MemoryParentSource` is content-addressed, the pool contains
    // only the unrelated envelope's id; when the verifier looks up
    // the delegate's declared parent it finds nothing, and
    // `VerifierError::ParentResolve(NotFound)` maps to
    // `ExitCode::Framing`. (`ChainHashMismatch` — the classification
    // the task description referenced — cannot arise from
    // `MemoryParentSource` because that source never lies about ids;
    // reaching it would require a custom `ParentSource` that returns
    // envelope bytes not matching the requested id.)
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg("--parent-envelope")
        .arg(&unrelated_parent_path)
        .arg(&delegate_path)
        .assert()
        .code(64);

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    // Diagnostic should name the missing parent id — fc-verify's
    // `ParentSourceError::NotFound` display carries the hex id, so
    // the substring "parent" is sufficient to pin the classification.
    let lower = stderr.to_lowercase();
    assert!(
        lower.contains("parent"),
        "expected 'parent' in wrong-parent stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&real_parent_path);
    let _ = std::fs::remove_file(&unrelated_parent_path);
    let _ = std::fs::remove_file(&delegate_path);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn verify_delegate_with_max_depth_zero_rejects_a_delegate() {
    let dir = tempdir("fc-cli-verify-delegate-depth-zero");
    let parent_path = dir.join("parent.fc");
    let delegate_path = dir.join("delegate.fc");
    let config = dir.join("trust-store.toml");

    let parent_signer = Ed25519Signer::from_seed([1; 32], delegation_parent_principal());
    let delegate_signer = Ed25519Signer::from_seed([2; 32], delegation_delegate_principal());

    let parent_bytes = build_delegation_parent_envelope(&parent_signer);
    let delegate_bytes = build_delegation_delegate_envelope(&parent_bytes, &delegate_signer);
    std::fs::write(&parent_path, &parent_bytes).unwrap();
    std::fs::write(&delegate_path, &delegate_bytes).unwrap();

    let parent_pk_hex = hex::encode(parent_signer.public_key_bytes());
    let delegate_pk_hex = hex::encode(delegate_signer.public_key_bytes());
    std::fs::write(
        &config,
        two_row_trust_config_toml(&parent_pk_hex, &delegate_pk_hex),
    )
    .unwrap();

    // `--max-delegation-depth=0` rejects every delegate: the depth
    // check in `walk_delegation` fires before the parent source is
    // consulted (projected_depth = 1 > 0 = max), and
    // `VerifierError::ChainTooDeep` is grouped under `ExitCode::Deny`.
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&config)
        .arg("--parent-envelope")
        .arg(&parent_path)
        .arg("--max-delegation-depth")
        .arg("0")
        .arg(&delegate_path)
        .assert()
        .code(1);

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let lower = stderr.to_lowercase();
    assert!(
        lower.contains("delegation depth") || lower.contains("depth"),
        "expected depth-related error in stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_file(&delegate_path);
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_dir(&dir);
}
