//! JSON Schema smoke test for the FC-0019 machine-readable schemas.
//!
//! Wave 16 shipped Draft 2020-12 JSON Schemas under
//! `spec/FC-0019/schemas/` (`fc-issue-manifest.schema.json`,
//! `fc-delegate-manifest.schema.json`, plus a shared
//! `definitions.schema.json`). Nothing at CI time exercises them
//! against real inputs today. This suite closes that gap so a future
//! edit that lets `fc-cli`'s Rust parser diverge from what the JSON
//! Schemas accept trips a CI signal instead of shipping.
//!
//! Two kinds of check run for each fixture:
//!
//! 1. The [`jsonschema`] crate is pointed at the FC-0019 schema and
//!    asked whether the fixture validates. Well-formed fixtures MUST
//!    validate; malformed fixtures (unknown top-level fields, blocked
//!    by `additionalProperties: false`) MUST be rejected.
//! 2. For the minimal well-formed case, `fc issue` / `fc delegate` is
//!    driven via subprocess with the same JSON on stdin (mirroring the
//!    wave-16 `--manifest -` test pattern), and the resulting envelope
//!    is asserted to round-trip through
//!    [`fc_artifact::Envelope::parse`] and
//!    [`fc_manifest::Manifest::parse_canonical`]. If the schema and
//!    the CLI parser ever disagree on this JSON, either the schema
//!    validation or the round-trip trips.
//!
//! The "widening-attempt" fixture deserves a note: FC-0009 § Narrowing
//! constraints only rejects widening at `fc delegate` intersection
//! time, when a proposed constraint vector is compared against a
//! stricter parent. The JSON Schema deliberately does not encode that
//! semantic, so a manifest that looks like a widening attempt is
//! still **shape-valid** at the schema level. This suite pins that
//! contract: schema-accept, semantic-reject-elsewhere.

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use fc_artifact::{Envelope, ENVELOPE_VERSION_1};
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use jsonschema::{Registry, Resource, Validator};
use serde_json::Value;

/// Load a schema file from `spec/FC-0019/schemas/` by name.
///
/// `fc-cli` lives at `runtime/crates/fc-cli/`; the schemas live at
/// `spec/FC-0019/schemas/` under the repo root. Three `..` segments
/// climb from `CARGO_MANIFEST_DIR` back to the root.
fn load_schema(name: &str) -> Value {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../../../spec/FC-0019/schemas");
    path.push(name);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|err| panic!("parse {}: {err}", path.display()))
}

/// Build a `jsonschema` [`Validator`] for one of the FC-0019 root
/// schemas.
///
/// The root schemas — `fc-issue-manifest.schema.json` and
/// `fc-delegate-manifest.schema.json` — reference the shared
/// sub-schemas via
/// `"$ref": "definitions.schema.json#/$defs/…"`. That's a relative
/// URI resolved against the referring schema's own `$id`, which
/// yields the canonical
/// `https://fortunecookie.dev/schemas/fc-0019/definitions.schema.json`.
///
/// The `jsonschema` crate resolves external `$ref`s through a
/// [`referencing::Registry`] (re-exported here as [`Registry`]). We
/// pre-register the definitions document under its canonical URI so
/// the resolver never needs to reach for a network / filesystem
/// retriever — the dev-dep is compiled without default features
/// precisely so that no HTTP layer is dragged into the build. The
/// pattern is:
///
/// 1. Wrap the definitions JSON in a [`Resource`]. `Resource::from_contents`
///    auto-detects the Draft 2020-12 flavour declared by the `$schema`
///    field.
/// 2. Feed `(uri, resource)` to `Registry::new().add(...).prepare()`.
/// 3. Hand the built [`Registry`] to
///    `jsonschema::options().with_registry(&registry).build(&root)`.
fn make_validator(root_schema: Value, definitions: Value) -> Validator {
    const DEFINITIONS_URI: &str =
        "https://fortunecookie.dev/schemas/fc-0019/definitions.schema.json";

    let registry = Registry::new()
        .add(DEFINITIONS_URI, Resource::from_contents(definitions))
        .expect("valid definitions URI")
        .prepare()
        .expect("registry prepares");

    jsonschema::options()
        .with_registry(&registry)
        .build(&root_schema)
        .expect("root schema compiles")
}

fn parse(s: &str) -> Value {
    serde_json::from_str(s).expect("test fixture parses as JSON")
}

/// Collect a validator's error strings for a fixture — handy when a
/// well-formed fixture is unexpectedly rejected so the assert output
/// names the specific keyword that failed.
fn error_strings(validator: &Validator, doc: &Value) -> Vec<String> {
    validator.iter_errors(doc).map(|e| e.to_string()).collect()
}

// ─── fc issue fixtures ───────────────────────────────────────────────

/// Minimal well-formed `fc issue` manifest. One string attribute, no
/// components. Shape-mirrors the wave-16 stdin fixture in
/// `tests/issue.rs::issue_stdin_dash_reads_from_pipe`.
const ISSUE_MINIMAL_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "issuer.example.com" },
    "issued": 0,
    "attributes": [
        { "key": "fc.audience",
          "value": { "kind": "string", "value": "internal-docs" } }
    ],
    "components": []
}"#;

/// Root cookie with a non-empty `delegation_constraints[]`. Locks in
/// that FC-0009 pre-narrowed constraints are shape-accepted by the
/// schema. Mirrors `tests/issue.rs::issue_with_delegation_constraints
/// _round_trips`.
const ISSUE_DELEGATION_CONSTRAINTS_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "issuer.example.com" },
    "issued": 0,
    "components": [],
    "delegation_constraints": [
        {
            "interface": "wasi:filesystem/types@0.2.3",
            "constraints": [
                { "key": "root",
                  "value": { "kind": "string", "value": "/allowed" } }
            ]
        }
    ]
}"#;

/// Delegation constraints populated with a list-string value — the
/// shape a semantic "widening" would take at `fc delegate` time.
/// `fc issue` has no parent to widen from, so the shape check passes.
/// The semantic reject lives in FC-0009 § Narrowing constraints and
/// is exercised by `fc delegate`, not the JSON Schema.
const ISSUE_WIDENING_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "issuer.example.com" },
    "issued": 0,
    "components": [],
    "delegation_constraints": [
        {
            "interface": "wasi:filesystem/types@0.2.3",
            "constraints": [
                { "key": "operations",
                  "value": { "kind": "list-string",
                             "value": ["read", "write"] } }
            ]
        }
    ]
}"#;

/// Malformed: unknown top-level field. The FC-0019 root schema pins
/// `additionalProperties: false` on the object, so `"banana"` is a
/// hard reject.
const ISSUE_UNKNOWN_FIELD_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "issuer.example.com" },
    "issued": 0,
    "components": [],
    "banana": true
}"#;

// ─── fc delegate fixtures ────────────────────────────────────────────

/// Minimal well-formed `fc delegate` manifest. Depth 1 — direct child
/// of a root parent — and one string attribute.
const DELEGATE_MINIMAL_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "delegate.example.com" },
    "issued": 0,
    "attributes": [
        { "key": "fc.audience",
          "value": { "kind": "string", "value": "internal-docs" } }
    ],
    "components": [],
    "depth": 1
}"#;

/// Delegate with delegation_constraints[] populated. Same interface as
/// the issue fixture, different constraint key so a naive copy-paste
/// mistake later shows up as two failing asserts rather than one.
const DELEGATE_CONSTRAINTS_JSON: &str = r#"{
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
}"#;

/// Delegate widening attempt (same semantic reasoning as
/// `ISSUE_WIDENING_JSON`) — shape-valid, semantic reject lives in
/// `fc delegate`'s intersection code.
const DELEGATE_WIDENING_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "delegate.example.com" },
    "issued": 0,
    "components": [],
    "depth": 1,
    "delegation_constraints": [
        {
            "interface": "wasi:filesystem/types@0.2.3",
            "constraints": [
                { "key": "root",
                  "value": { "kind": "string", "value": "/wider" } }
            ]
        }
    ]
}"#;

/// Delegate malformed — unknown top-level field, blocked by
/// `additionalProperties: false`.
const DELEGATE_UNKNOWN_FIELD_JSON: &str = r#"{
    "issuer": { "kind": "did-web", "value": "delegate.example.com" },
    "issued": 0,
    "components": [],
    "depth": 1,
    "orange": 42
}"#;

// ─── JSON Schema validation tests ────────────────────────────────────

/// Every accepted `fc issue` fixture validates against the FC-0019
/// root schema; the malformed one is rejected. Guards the JSON side
/// of the parser/schema contract.
#[test]
fn fc_issue_schema_accepts_and_rejects_fixtures() {
    let root = load_schema("fc-issue-manifest.schema.json");
    let defs = load_schema("definitions.schema.json");
    let validator = make_validator(root, defs);

    for (label, json) in [
        ("minimal", ISSUE_MINIMAL_JSON),
        ("delegation-constraints", ISSUE_DELEGATION_CONSTRAINTS_JSON),
        ("widening-attempt", ISSUE_WIDENING_JSON),
    ] {
        let doc = parse(json);
        assert!(
            validator.is_valid(&doc),
            "fc-issue-manifest schema rejected the {label} fixture; errors:\n{}",
            error_strings(&validator, &doc).join("\n"),
        );
    }

    let bad = parse(ISSUE_UNKNOWN_FIELD_JSON);
    assert!(
        !validator.is_valid(&bad),
        "fc-issue-manifest schema accepted an unknown top-level field; \
         schema drift — check `additionalProperties: false` on the root",
    );
}

/// Every accepted `fc delegate` fixture validates against the FC-0019
/// delegate schema; the malformed one is rejected.
#[test]
fn fc_delegate_schema_accepts_and_rejects_fixtures() {
    let root = load_schema("fc-delegate-manifest.schema.json");
    let defs = load_schema("definitions.schema.json");
    let validator = make_validator(root, defs);

    for (label, json) in [
        ("minimal", DELEGATE_MINIMAL_JSON),
        ("delegation-constraints", DELEGATE_CONSTRAINTS_JSON),
        ("widening-attempt", DELEGATE_WIDENING_JSON),
    ] {
        let doc = parse(json);
        assert!(
            validator.is_valid(&doc),
            "fc-delegate-manifest schema rejected the {label} fixture; errors:\n{}",
            error_strings(&validator, &doc).join("\n"),
        );
    }

    let bad = parse(DELEGATE_UNKNOWN_FIELD_JSON);
    assert!(
        !validator.is_valid(&bad),
        "fc-delegate-manifest schema accepted an unknown top-level field; \
         schema drift — check `additionalProperties: false` on the root",
    );
}

// ─── Subprocess round-trip: fc issue ────────────────────────────────

/// Deterministic Ed25519 seed for the issue subprocess round-trip.
/// Bit pattern chosen to be distinct from every other seed in the
/// crate so a key-reuse leak would show up quickly.
const ISSUE_SEED: [u8; 32] = [0x33; 32];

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

/// The minimal `fc issue` fixture is fed to the CLI via
/// `--manifest -` (stdin) and the resulting envelope is asserted to
/// round-trip through `fc_artifact::Envelope::parse` and
/// `Manifest::parse_canonical`. If the schema and the CLI parser
/// ever disagree on this JSON — schema accepts but CLI rejects, or
/// vice versa — either this test or the schema test above trips.
#[test]
fn fc_issue_minimal_fixture_roundtrips_through_cli() {
    let dir = tempdir("fc-cli-jsonschema-issue");
    let output = dir.join("cookie.fc");

    let seed_hex = hex::encode(ISSUE_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .write_stdin(ISSUE_MINIMAL_JSON)
        .assert()
        .code(0);

    // Sanity-check the stdout wire so a later CLI edit that silently
    // dropped the size line trips this test too.
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let env = Envelope::parse(&bytes).expect("envelope parses");
    assert_eq!(env.version, ENVELOPE_VERSION_1);
    let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
    let manifest =
        Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    assert_eq!(
        manifest.issuer,
        Principal::DidWeb("issuer.example.com".into()),
        "issuer must round-trip from the JSON fixture through the envelope",
    );
    assert_eq!(manifest.issued, 0);
    assert_eq!(
        manifest.metadata.len(),
        1,
        "the single `fc.audience` attribute must survive the round-trip",
    );

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

// ─── Subprocess round-trip: fc delegate ─────────────────────────────

/// Deterministic Ed25519 seeds for the delegate subprocess
/// round-trip. Distinct from every other seed in the crate.
const PARENT_SEED: [u8; 32] = [0x44; 32];
const DELEGATE_SEED: [u8; 32] = [0x55; 32];

/// Build a minimal Ed25519-signed root envelope for the delegate
/// subprocess to attach to. Mirrors the helper in
/// `tests/delegate.rs::build_parent_envelope`.
fn build_parent_envelope() -> Vec<u8> {
    let parent = Principal::DidWeb("delegate-parent.example.com".into());
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: parent.clone(),
        issued: 0,
        not_before: None,
        expires: None,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
    };
    let signer = Ed25519Signer::from_seed(PARENT_SEED, parent);
    fc_issuer::issue(&manifest, &BTreeMap::new(), &signer).unwrap()
}

/// The minimal `fc delegate` fixture goes through the CLI end-to-end
/// on the same `--manifest -` path and the resulting envelope
/// round-trips through `fc_artifact::Envelope` and
/// `Manifest::parse_canonical`. Locks the same drift signal in for
/// the delegate side of the CLI.
#[test]
fn fc_delegate_minimal_fixture_roundtrips_through_cli() {
    let dir = tempdir("fc-cli-jsonschema-delegate");
    let parent_path = dir.join("parent.fc");
    let output = dir.join("delegate.fc");

    let parent = build_parent_envelope();
    std::fs::write(&parent_path, &parent).unwrap();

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
        .write_stdin(DELEGATE_MINIMAL_JSON)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    let bytes = std::fs::read(&output).expect("delegate envelope readable");
    let env = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
    let manifest = Manifest::parse_canonical(&table.payload)
        .expect("delegate manifest canonical");
    let record = manifest
        .delegation
        .expect("delegate envelope carries a delegation record");
    assert_eq!(
        record.depth,
        Some(1),
        "depth must round-trip from the JSON fixture through the envelope",
    );
    assert_eq!(
        manifest.issuer,
        Principal::DidWeb("delegate.example.com".into()),
        "issuer must round-trip from the JSON fixture through the envelope",
    );

    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&parent_path);
    let _ = std::fs::remove_dir(&dir);
}
