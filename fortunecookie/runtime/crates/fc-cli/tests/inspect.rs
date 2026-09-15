//! Integration tests for `fc inspect` — spawn the built binary, feed
//! it a signed envelope produced inline via `fc-issuer`, and assert
//! the JSON dump contains the expected cookie-id and issuer fields.

use std::collections::BTreeMap;
use std::io::Write;

use assert_cmd::Command;
use fc_issuer::{Signer, SignerError};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
};
use fc_signature::Algorithm;
use sha2::{Digest, Sha256};

/// A minimal deterministic Signer for tests. `sign` returns SHA-256
/// of the message; the exact bytes don't matter because `fc inspect`
/// does not verify.
struct StubSigner {
    principal: Principal,
    kid: Vec<u8>,
}

impl Signer for StubSigner {
    fn algorithm(&self) -> Algorithm {
        Algorithm::EdDSA
    }
    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }
    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        let mut h = Sha256::new();
        h.update(message);
        Ok(h.finalize().to_vec())
    }
}

fn write_fixture(path: &std::path::Path) -> ([u8; 32], String) {
    let component_bytes = b"component-A".to_vec();
    let id = fc_artifact::component_id(&component_bytes);

    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("auth.example.com"),
        issued: 1_789_430_400,
        not_before: None,
        expires: Some(1_789_516_800),
        nonce: None,
        components: vec![ComponentDecl {
            id,
            name: "policy".into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        }],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    let cookie_id = manifest.cookie_id();

    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(id, component_bytes);

    let signer = StubSigner {
        principal: Principal::did_web("signer.example.com"),
        kid: b"kid-fixture".to_vec(),
    };
    let bytes = fc_issuer::issue(&manifest, &bag, &signer).expect("issue");

    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&bytes).unwrap();

    let cookie_hex = cookie_id.iter().fold(String::new(), |mut acc, b| {
        acc.push_str(&format!("{:02x}", b));
        acc
    });
    (cookie_id, cookie_hex)
}

#[test]
fn inspect_json_contains_cookie_id_and_issuer() {
    let dir = tempdir_named("fc-cli-inspect-json");
    let artifact = dir.join("cookie.fc");
    let (_cid, cookie_hex) = write_fixture(&artifact);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("inspect")
        .arg("--json")
        .arg(&artifact)
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(parsed["cookie_id"].as_str().unwrap(), cookie_hex);
    assert_eq!(parsed["envelope_version"].as_u64().unwrap(), 0x01);
    assert_eq!(parsed["issuer"]["type"].as_str().unwrap(), "did:web");
    assert_eq!(
        parsed["issuer"]["value"].as_str().unwrap(),
        "auth.example.com"
    );
    // Signer distinct from issuer, verifying the CLI keeps them apart.
    let signers = parsed["signers"].as_array().unwrap();
    assert_eq!(signers.len(), 1);
    assert_eq!(signers[0]["algorithm"].as_str().unwrap(), "EdDSA");
    assert_eq!(signers[0]["principal"]["type"].as_str().unwrap(), "did:web");
    assert_eq!(
        signers[0]["principal"]["value"].as_str().unwrap(),
        "signer.example.com"
    );

    let comps = parsed["components"].as_array().unwrap();
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0]["name"].as_str().unwrap(), "policy");
    assert_eq!(comps[0]["role"].as_str().unwrap(), "verify");
    assert_eq!(comps[0]["source"].as_str().unwrap(), "embedded");

    // Cleanup.
    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn inspect_human_output_names_cookie_id() {
    let dir = tempdir_named("fc-cli-inspect-human");
    let artifact = dir.join("cookie.fc");
    let (_cid, cookie_hex) = write_fixture(&artifact);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("inspect")
        .arg(&artifact)
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains(&cookie_hex),
        "cookie-id in stdout: {stdout}"
    );
    assert!(stdout.contains("did:web:auth.example.com"));

    let _ = std::fs::remove_file(&artifact);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn inspect_missing_file_exits_framing() {
    Command::cargo_bin("fc")
        .unwrap()
        .arg("inspect")
        .arg("/definitely/not/a/real/path/cookie.fc")
        .assert()
        .code(64);
}

/// A modest tempdir helper — we don't need the full `tempfile` crate
/// contract for the two files we write. Named directory so a manual
/// re-run doesn't collide.
fn tempdir_named(name: &str) -> std::path::PathBuf {
    let mut base = std::env::temp_dir();
    // Use PID + nanos to keep parallel test runs from stepping on
    // each other.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}
