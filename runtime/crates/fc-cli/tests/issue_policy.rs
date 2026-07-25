//! Integration tests for `fc issue policy`.
//!
//! Cover the operator-facing surface:
//!
//! * Valid `--menu` + `--anchor-key` produces an envelope that parses
//!   back into a manifest carrying the menu's grants and the FC-issuer
//!   principal on `metadata`.
//! * Missing `--menu` surfaces as a clap usage error (exit 2).
//! * A malformed menu JSON surfaces as a framing-class exit (64).

use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::Envelope;
use fc_manifest::{Manifest, MetadataValue, Principal};
use fc_signature::SignatureTable;

const ANCHOR_SEED: [u8; 32] = [
    0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f,
    0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x4b, 0x4c,
    0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x52,
];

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

const SAMPLE_MENU: &str = r#"{
    "issuer": "did:web:wasmos-a.example",
    "grants": [
        {
            "interface": "wasmos:storage/read@0.1.0",
            "operations": ["read", "stat"],
            "constraints": [
                { "kind": "string", "key": "root", "value": "/allowed" }
            ]
        },
        {
            "interface": "wasmos:network/connect@0.1.0",
            "operations": ["send"]
        }
    ]
}"#;

#[test]
fn issue_policy_end_to_end_produces_valid_envelope() {
    let dir = tempdir("fc-cli-issue-policy-e2e");
    let menu = dir.join("menu.json");
    let out = dir.join("policy.fc");
    write_file(&menu, SAMPLE_MENU);

    let seed_hex = hex::encode(ANCHOR_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("policy")
        .arg("--menu")
        .arg(&menu)
        .arg("--anchor-key")
        .arg(&seed_hex)
        .arg("--issuer-principal")
        .arg("did:key:z6MkExampleIssuer")
        .arg("--expires")
        .arg("2000000000")
        .arg("--issued-at")
        .arg("1700000000")
        .arg("--out")
        .arg(&out)
        .assert()
        .code(0);

    // The output envelope parses back into a manifest carrying the
    // menu grants and the FC-issuer principal on `metadata`.
    let bytes = std::fs::read(&out).expect("envelope written");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)
        .expect("signature table parses");
    let manifest = Manifest::parse_canonical(&table.payload)
        .expect("manifest canonical");
    assert_eq!(manifest.issuer, Principal::did_web("wasmos-a.example"));
    assert_eq!(manifest.issued, 1_700_000_000);
    assert_eq!(manifest.expires, Some(2_000_000_000));
    assert!(manifest.delegation.is_none(), "policy cookie is root");
    assert_eq!(manifest.delegation_constraints.len(), 2);
    let issuer_meta = manifest
        .metadata
        .get("wasmos.issuer-principal")
        .expect("issuer-principal metadata carried");
    assert_eq!(
        issuer_meta,
        &MetadataValue::Text("did:key:z6MkExampleIssuer".to_string()),
    );

    let _ = std::fs::remove_file(&menu);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_policy_missing_menu_flag_is_a_clap_usage_error() {
    // clap's argument parser rejects the invocation before `run` ever
    // sees it. clap uses exit code 2 for usage errors by convention.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("policy")
        .arg("--anchor-key")
        .arg(hex::encode(ANCHOR_SEED))
        .arg("--issuer-principal")
        .arg("did:key:z6MkExampleIssuer")
        .arg("--expires")
        .arg("2000000000")
        .arg("--out")
        .arg("/tmp/does-not-matter.fc")
        .assert()
        .code(2);
}

#[test]
fn issue_policy_malformed_menu_json_is_framing_class() {
    // A menu whose JSON is malformed (unquoted-looking string where an
    // array is expected) surfaces as ExitCode::Framing (64).
    let dir = tempdir("fc-cli-issue-policy-malformed");
    let menu = dir.join("menu.json");
    let out = dir.join("policy.fc");
    write_file(
        &menu,
        r#"{ "issuer": "did:web:x.example", "grants": not-json }"#,
    );

    let seed_hex = hex::encode(ANCHOR_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("policy")
        .arg("--menu")
        .arg(&menu)
        .arg("--anchor-key")
        .arg(&seed_hex)
        .arg("--issuer-principal")
        .arg("did:key:z6MkExampleIssuer")
        .arg("--expires")
        .arg("2000000000")
        .arg("--out")
        .arg(&out)
        .assert()
        .code(64);

    assert!(!out.exists(), "no envelope written on framing error");

    let _ = std::fs::remove_file(&menu);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_policy_output_is_inspectable() {
    // Sanity check the manual-verification path from the task: run
    // `fc issue policy ...`, then confirm `fc inspect` opens the
    // resulting envelope cleanly and prints the wasmos issuer /
    // expiry the operator asked for. `fc inspect` does not currently
    // render `delegation_constraints`, so the deeper menu-vs-envelope
    // equality check lives in `issue_policy_end_to_end_produces_valid_envelope`.
    let dir = tempdir("fc-cli-issue-policy-inspect");
    let menu = dir.join("menu.json");
    let out = dir.join("policy.fc");
    write_file(&menu, SAMPLE_MENU);

    let seed_hex = hex::encode(ANCHOR_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("policy")
        .arg("--menu")
        .arg(&menu)
        .arg("--anchor-key")
        .arg(&seed_hex)
        .arg("--issuer-principal")
        .arg("did:key:z6MkExampleIssuer")
        .arg("--expires")
        .arg("2000000000")
        .arg("--out")
        .arg(&out)
        .assert()
        .code(0);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("inspect")
        .arg(&out)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wasmos-a.example"),
        "expected issuer in inspect output, got:\n{stdout}",
    );
    assert!(
        stdout.contains("2000000000"),
        "expected expiry in inspect output, got:\n{stdout}",
    );

    let _ = std::fs::remove_file(&menu);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_dir(&dir);
}
