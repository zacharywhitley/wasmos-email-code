//! Integration tests for `fc delegate --manifest ... delegation_constraints`.
//!
//! These verify the end-to-end wave-12 wire shape: a parent envelope
//! that already carries `Manifest.delegation_constraints` narrowing
//! `wasi:filesystem/types@0.2.3.root = /allowed`, and a child JSON
//! spec that either
//!
//! (a) adds a further constraint (`operations = ["read"]`) — the child
//!     envelope's manifest MUST carry the intersection of both, and
//! (b) attempts to widen the parent's constraint (`root = /other`) —
//!     `fc delegate` MUST reject with the Framing exit code (64).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::Envelope;
use fc_manifest::{Constraint, InterfaceId, Manifest, Principal, MANIFEST_VERSION};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;

/// Deterministic seed for reproducible CI logs. Independent from the
/// existing tests/delegate.rs seed so the two suites do not share
/// signing material across fixtures.
const PARENT_SEED: [u8; 32] = [0x51; 32];
const DELEGATE_SEED: [u8; 32] = [0x52; 32];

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

fn wasi_fs_iface() -> InterfaceId {
    InterfaceId::new("wasi", "filesystem", "types", "0.2.3")
}

/// Build a root parent envelope whose manifest already narrows
/// `wasi:filesystem/types.root = /allowed`. Downstream tests slice
/// child specs on top of this parent.
fn build_parent_envelope_with_root_constraint(signer: &Ed25519Signer) -> Vec<u8> {
    let mut delegation_constraints = BTreeMap::new();
    delegation_constraints.insert(
        wasi_fs_iface(),
        vec![Constraint::StringValue("root".into(), "/allowed".into())],
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: parent_principal(),
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        // Root cookie — delegation record is `None`. Root manifests
        // can still carry `delegation_constraints` to bound what any
        // delegate may materialise (FC-0009 §Narrowing constraints).
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints,
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &BTreeMap::new(), signer).unwrap()
}

/// Positive: child adds a fresh (interface, key) constraint. The
/// delegate envelope's manifest MUST carry the intersection of the
/// parent's `root = /allowed` and the child's
/// `operations = ["read"]`.
#[test]
fn delegate_intersects_parent_and_child_delegation_constraints() {
    let dir = tempdir("fc-cli-delegate-constraints-intersect");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope_with_root_constraint(&parent_signer);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Child spec: add a subset-narrowing operations list. The child's
    // root sub-key would be redundant here (parent already pins root
    // to /allowed and the child inherits it via the intersection).
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1,
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.3",
                    "constraints": [
                        { "key": "operations",
                          "value": { "kind": "list-string", "value": ["read"] } }
                    ]
                }
            ]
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

    // Round-trip: pull the delegate manifest back out and prove the
    // constraint set is the intersection (parent's root + child's
    // operations).
    let bytes = std::fs::read(&output).expect("delegate envelope readable");
    let env = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
    let child_manifest =
        Manifest::parse_canonical(&table.payload).expect("delegate manifest canonical");

    let iface = wasi_fs_iface();
    let list = child_manifest
        .delegation_constraints
        .get(&iface)
        .expect("filesystem interface preserved on child");
    // Parent's `root = /allowed` inherited.
    assert!(
        list.iter().any(|c| matches!(
            c,
            Constraint::StringValue(k, v) if k == "root" && v == "/allowed",
        )),
        "expected inherited root=/allowed, got {list:?}",
    );
    // Child's `operations = ["read"]` added.
    assert!(
        list.iter().any(|c| matches!(
            c,
            Constraint::ListStringValue(k, v)
                if k == "operations" && v == &["read".to_string()],
        )),
        "expected child-added operations=[\"read\"], got {list:?}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Positive: child re-declares a narrower value for the parent's
/// same `(interface, key)` and it MUST override the parent's for the
/// on-wire delegate manifest.
#[test]
fn delegate_child_narrower_root_overrides_parent() {
    let dir = tempdir("fc-cli-delegate-constraints-override");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope_with_root_constraint(&parent_signer);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Child sets root=/allowed/sub — this narrows the parent's
    // /allowed anchor.
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1,
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.3",
                    "constraints": [
                        { "key": "root",
                          "value": { "kind": "string", "value": "/allowed/sub" } }
                    ]
                }
            ]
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

    let bytes = std::fs::read(&output).unwrap();
    let env = Envelope::parse(&bytes).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let child_manifest = Manifest::parse_canonical(&table.payload).unwrap();
    let list = child_manifest
        .delegation_constraints
        .get(&wasi_fs_iface())
        .expect("filesystem constraints present");
    // The intersected value is the child's tighter path.
    assert!(
        list.iter().any(|c| matches!(
            c,
            Constraint::StringValue(k, v) if k == "root" && v == "/allowed/sub",
        )),
        "expected narrowed root=/allowed/sub, got {list:?}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: child attempts to widen the parent's `root = /allowed`
/// by asking for `/other` — `fc delegate` MUST reject with Framing
/// (64) before signing.
#[test]
fn delegate_widening_child_root_maps_to_framing() {
    let dir = tempdir("fc-cli-delegate-constraints-widen");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes = build_parent_envelope_with_root_constraint(&parent_signer);
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1,
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.3",
                    "constraints": [
                        { "key": "root",
                          "value": { "kind": "string", "value": "/other" } }
                    ]
                }
            ]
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
        stderr.contains("widen") || stderr.contains("root"),
        "expected constraint-widening diagnostic on stderr, got:\n{stderr}",
    );

    // The output envelope must NOT have been written — the CLI
    // errors out before signing.
    assert!(
        !output.exists(),
        "delegate envelope should not be written on widening rejection",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// Negative: child tries a list-subset widening
/// (parent operations=["read","stat"], child operations=["write"]).
/// `fc delegate` MUST reject with Framing.
#[test]
fn delegate_widening_operations_list_maps_to_framing() {
    let dir = tempdir("fc-cli-delegate-constraints-list-widen");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    // Parent has operations = ["read", "stat"] on the filesystem
    // interface.
    let mut delegation_constraints = BTreeMap::new();
    delegation_constraints.insert(
        wasi_fs_iface(),
        vec![Constraint::ListStringValue(
            "operations".into(),
            vec!["read".into(), "stat".into()],
        )],
    );
    let parent_manifest = Manifest {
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
        delegation_constraints,
        static_grants: None,
        security_model_id: None,
    };
    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes =
        fc_issuer::issue(&parent_manifest, &BTreeMap::new(), &parent_signer).unwrap();
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    // Child asks for operations = ["write"] — "write" is NOT in the
    // parent's set, so this is a widening.
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1,
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.3",
                    "constraints": [
                        { "key": "operations",
                          "value": { "kind": "list-string", "value": ["write"] } }
                    ]
                }
            ]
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
        stderr.contains("widen") || stderr.contains("operations"),
        "expected list widening diagnostic on stderr, got:\n{stderr}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}

/// A parent with no `delegation_constraints` accepts a child that
/// adds arbitrary constraints — every child-only constraint is
/// tautologically a narrowing of an unbounded parent.
#[test]
fn delegate_child_only_constraints_when_parent_has_none() {
    let dir = tempdir("fc-cli-delegate-constraints-child-only");
    let parent_path = dir.join("parent.fc");
    let manifest_json = dir.join("delegate.json");
    let output = dir.join("delegate.fc");

    // Parent has NO delegation_constraints at all.
    let parent_manifest = Manifest {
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
    let parent_signer = Ed25519Signer::from_seed(PARENT_SEED, parent_principal());
    let parent_bytes =
        fc_issuer::issue(&parent_manifest, &BTreeMap::new(), &parent_signer).unwrap();
    std::fs::write(&parent_path, &parent_bytes).unwrap();

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "delegate.example.com" },
            "issued": 0,
            "components": [],
            "depth": 1,
            "delegation_constraints": [
                {
                    "interface": "wasi:filesystem/types@0.2.3",
                    "constraints": [
                        { "key": "root", "value": { "kind": "string", "value": "/x" } },
                        { "key": "follow-symlinks",
                          "value": { "kind": "boolean", "value": false } }
                    ]
                }
            ]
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

    let bytes = std::fs::read(&output).unwrap();
    let env = Envelope::parse(&bytes).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let child_manifest = Manifest::parse_canonical(&table.payload).unwrap();
    let list = child_manifest
        .delegation_constraints
        .get(&wasi_fs_iface())
        .expect("filesystem constraints present");
    assert_eq!(list.len(), 2);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}
