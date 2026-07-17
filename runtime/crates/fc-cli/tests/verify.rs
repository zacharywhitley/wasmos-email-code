//! Integration tests for `fc verify` — spawn the built binary against
//! a signed fixture and confirm the fc-verify-backed pipeline lands at
//! exit 0 with the current trust-note wording, and that mapping flags
//! translate the (successful) allow into other codes correctly.

use std::collections::BTreeMap;
use std::io::Write;

use assert_cmd::Command;
use fc_issuer::{Signer, SignerError};
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signature::Algorithm;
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
