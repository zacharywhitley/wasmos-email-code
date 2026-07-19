//! Deterministic fixture generator for the FC-0023 conformance suite's
//! `grants`, `constraints`, and `attributes` categories.
//!
//! Emits twelve `<category>/<name>.fc` + twelve `<category>/<name>.expected.toml`
//! pairs under `spec/conformance/fixtures/`. Every fixture is byte-
//! deterministic — Ed25519 seeds and issued/expires timestamps are fixed
//! constants — so re-running the generator against a clean tree produces
//! the exact same file bytes.
//!
//! # Usage
//!
//! ```text
//! cargo run -p fc-conformance --bin gen_grants_constraints_attributes
//! ```
//!
//! By default the binary writes into the workspace's
//! `spec/conformance/fixtures/` directory (resolved from the crate's own
//! `CARGO_MANIFEST_DIR`). Pass a directory argument to override:
//!
//! ```text
//! cargo run -p fc-conformance --bin gen_grants_constraints_attributes \
//!     -- /tmp/fixtures
//! ```
//!
//! # Shared conventions
//!
//! * Category → Ed25519 seed byte:
//!   `grants` = `0x0a`, `constraints` = `0x0b`, `attributes` = `0x0c`.
//!   The 32-byte seed is `[0xFC, category_byte, 0, ...]`.
//! * Signer principal: `did:web:signer.example.com`.
//! * Issuer principal: `did:web:auth.example.com`.
//! * Issued: `1_700_000_000`; expires: `1_800_000_000`.
//! * Every guest built through [`Phase6GuestBuilder`] is byte-
//!   deterministic (see the crate's docs), so combined with the fixed
//!   signer seed the resulting envelope bytes never drift across runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fc_context::{AttributeValue, Explanation};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, MetadataValue, Principal,
};
use fc_signer_software::Ed25519Signer;
use fc_testing::{
    GuestConstraint, InterfaceIdSpec, ManifestBuilder, Phase6GuestBuilder, RequestedGrantSpec,
};

// ─── Shared constants ────────────────────────────────────────────────────

/// Category-byte tags used to derive the per-category Ed25519 seed.
const CATEGORY_GRANTS: u8 = 0x0a;
/// Category tag for the `constraints/` fixture family.
const CATEGORY_CONSTRAINTS: u8 = 0x0b;
/// Category tag for the `attributes/` fixture family.
const CATEGORY_ATTRIBUTES: u8 = 0x0c;

/// Frozen `issued` timestamp for every fixture in every category.
const ISSUED: i64 = 1_700_000_000;
/// Frozen `expires` timestamp for every fixture in every category.
const EXPIRES: i64 = 1_800_000_000;

/// Canonical FC-0002 32-byte component id used everywhere the fixture
/// author wants to name the component-instance a grant applies to.
///
/// Pinned as `[0xA5; 32]` for parity with the sibling
/// `Phase6GuestBuilder::authorize_ok`-driven integration tests in
/// `fc-testing` and `fc-runtime-wasmtime`.
const GRANT_COMPONENT_ID: [u8; 32] = [0xA5; 32];

fn signer_seed(category_byte: u8) -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[0] = 0xFC;
    seed[1] = category_byte;
    seed
}

fn signer_principal() -> Principal {
    Principal::did_web("signer.example.com")
}

fn issuer_principal() -> Principal {
    Principal::did_web("auth.example.com")
}

fn ed25519_signer(category_byte: u8) -> Ed25519Signer {
    Ed25519Signer::from_seed(signer_seed(category_byte), signer_principal())
}

// ─── Expected-outcome projection ─────────────────────────────────────────

/// Runtime-observable outcome the fixture pins in its `.expected.toml`
/// sibling.
///
/// Every field mirrors the shared TOML schema documented in the
/// per-agent brief and in `spec/FC-0023-conformance-suite.md`:
///
/// * `decision` — aggregated verify decision (`Allow` / `Deny` /
///   `Abstain` / `Challenge`). Fixtures in this generator never carry a
///   verify component so every emitted outcome is `Abstain` — the
///   identity element under [`fc_context::aggregate_decision`].
/// * `trusted_signature_count` / `verified_signature_count` — filled in
///   by a real runtime; the generator hard-codes `1` for both because
///   every fixture is signed by a single `Ed25519Signer` pinned via
///   `VerifierBuilder::trusted_signer_key`.
/// * `signature` — a fixed one-entry table describing the signer.
/// * `grants` / `manifest_attributes` / `produced_attributes` — the
///   category-specific arrays.
#[derive(Debug)]
struct Expected {
    decision: &'static str,
    trusted_signature_count: usize,
    verified_signature_count: usize,
    signature: SignatureExpectation,
    grants: Vec<GrantExpectation>,
    manifest_attributes: Vec<AttributeExpectation>,
    produced_attributes: Vec<AttributeExpectation>,
}

#[derive(Debug)]
struct SignatureExpectation {
    algorithm: &'static str,
    principal_type: &'static str,
    principal_value: &'static str,
    trusted: bool,
    verified: bool,
}

fn default_signature() -> SignatureExpectation {
    SignatureExpectation {
        algorithm: "EdDSA",
        principal_type: "did:web",
        principal_value: "signer.example.com",
        trusted: true,
        verified: true,
    }
}

#[derive(Debug)]
struct GrantExpectation {
    interface: &'static str,
    resource: Option<&'static str>,
    operations: Vec<&'static str>,
    constraints: Vec<ConstraintExpectation>,
}

#[derive(Debug)]
struct ConstraintExpectation {
    key: &'static str,
    kind: &'static str,
    value: ConstraintValue,
}

/// TOML-serialisable projection of a constraint value.
#[derive(Debug)]
enum ConstraintValue {
    String(&'static str),
    Integer(i64),
    Boolean(bool),
    ListString(Vec<&'static str>),
}

#[derive(Debug)]
struct AttributeExpectation {
    key: &'static str,
    kind: &'static str,
    value: AttributeExpValue,
}

#[derive(Debug)]
enum AttributeExpValue {
    String(&'static str),
    Integer(i64),
    Boolean(bool),
}

// ─── TOML writer ─────────────────────────────────────────────────────────

fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_string_list(items: &[&str]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&escape_toml_string(s));
    }
    out.push(']');
    out
}

fn render_expected_toml(expected: &Expected) -> String {
    let mut out = String::new();

    out.push_str("# Machine-generated fixture outcome — do not edit by hand.\n");
    out.push_str("# See spec/FC-0023-conformance-suite.md.\n\n");

    // [verification]
    out.push_str("[verification]\n");
    out.push_str(&format!(
        "decision = {}\n",
        escape_toml_string(expected.decision)
    ));
    out.push_str(&format!(
        "trusted_signature_count = {}\n",
        expected.trusted_signature_count
    ));
    out.push_str(&format!(
        "verified_signature_count = {}\n",
        expected.verified_signature_count
    ));

    // [[verification.signatures]]
    let sig = &expected.signature;
    out.push_str("\n[[verification.signatures]]\n");
    out.push_str(&format!("algorithm = {}\n", escape_toml_string(sig.algorithm)));
    out.push_str(&format!(
        "principal_type = {}\n",
        escape_toml_string(sig.principal_type)
    ));
    out.push_str(&format!(
        "principal_value = {}\n",
        escape_toml_string(sig.principal_value)
    ));
    out.push_str(&format!("trusted = {}\n", sig.trusted));
    out.push_str(&format!("verified = {}\n", sig.verified));

    // [[grants]] blocks and their per-grant [[grants.constraints]] children.
    for grant in &expected.grants {
        out.push_str("\n[[grants]]\n");
        out.push_str(&format!(
            "interface = {}\n",
            escape_toml_string(grant.interface)
        ));
        if let Some(res) = grant.resource {
            out.push_str(&format!("resource = {}\n", escape_toml_string(res)));
        }
        out.push_str(&format!(
            "operations = {}\n",
            format_string_list(&grant.operations)
        ));

        for constraint in &grant.constraints {
            out.push_str("\n[[grants.constraints]]\n");
            out.push_str(&format!("key = {}\n", escape_toml_string(constraint.key)));
            out.push_str(&format!("kind = {}\n", escape_toml_string(constraint.kind)));
            match &constraint.value {
                ConstraintValue::String(s) => {
                    out.push_str(&format!("value = {}\n", escape_toml_string(s)));
                }
                ConstraintValue::Integer(i) => {
                    out.push_str(&format!("value = {}\n", i));
                }
                ConstraintValue::Boolean(b) => {
                    out.push_str(&format!("value = {}\n", b));
                }
                ConstraintValue::ListString(items) => {
                    out.push_str(&format!("value = {}\n", format_string_list(items)));
                }
            }
        }
    }

    // [[manifest_attributes]] — declared on the envelope's manifest.
    for attr in &expected.manifest_attributes {
        out.push_str("\n[[manifest_attributes]]\n");
        out.push_str(&format!("key = {}\n", escape_toml_string(attr.key)));
        out.push_str(&format!("kind = {}\n", escape_toml_string(attr.kind)));
        match &attr.value {
            AttributeExpValue::String(s) => {
                out.push_str(&format!("value = {}\n", escape_toml_string(s)));
            }
            AttributeExpValue::Integer(i) => {
                out.push_str(&format!("value = {}\n", i));
            }
            AttributeExpValue::Boolean(b) => {
                out.push_str(&format!("value = {}\n", b));
            }
        }
    }

    // [[produced_attributes]] — emitted by Phase 6 produce guests.
    for attr in &expected.produced_attributes {
        out.push_str("\n[[produced_attributes]]\n");
        out.push_str(&format!("key = {}\n", escape_toml_string(attr.key)));
        out.push_str(&format!("kind = {}\n", escape_toml_string(attr.kind)));
        match &attr.value {
            AttributeExpValue::String(s) => {
                out.push_str(&format!("value = {}\n", escape_toml_string(s)));
            }
            AttributeExpValue::Integer(i) => {
                out.push_str(&format!("value = {}\n", i));
            }
            AttributeExpValue::Boolean(b) => {
                out.push_str(&format!("value = {}\n", b));
            }
        }
    }

    out
}

// ─── Envelope assembly ───────────────────────────────────────────────────

/// Build an `.fc` envelope that carries a single authorize component
/// emitting `grants`. `metadata` populates the manifest's metadata map;
/// `produce_bytes` (when `Some`) adds a second component that emits the
/// listed attributes at Phase 6 produce time.
fn build_envelope(
    category_byte: u8,
    grants: &[RequestedGrantSpec],
    metadata: BTreeMap<String, MetadataValue>,
    produce_attributes: Option<Vec<(String, AttributeValue)>>,
) -> Vec<u8> {
    let signer = ed25519_signer(category_byte);

    let mut components: Vec<ComponentDecl> = Vec::new();
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();

    // Authorize component — the star of every grant / constraint fixture.
    // Emitted verbatim from `Phase6GuestBuilder::authorize_ok`; the
    // resulting bytes are byte-deterministic and the runtime dispatches
    // them from `graph.authorize_order()`.
    let authorize_bytes =
        Phase6GuestBuilder::authorize_ok(grants).expect("authorize_ok builds");
    let authorize_id = fc_artifact::component_id(&authorize_bytes);
    components.push(ComponentDecl {
        id: authorize_id,
        name: "authorizer".into(),
        role: ComponentRole::Authorize,
        source: ComponentSource::Embedded,
        imports: Vec::new(),
        provides: Vec::new(),
        consumes: Vec::new(),
        config: BTreeMap::new(),
    });
    bag.insert(authorize_id, authorize_bytes);

    // Optional produce component — used only by the
    // `attributes/produced-merged` fixture. Its output lands on
    // `RuntimeResult::produced_attributes` under FC-0018 v0.2's
    // first-writer-wins rule.
    if let Some(attrs) = produce_attributes {
        let attr_refs: Vec<(&str, AttributeValue)> =
            attrs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let produce_bytes =
            Phase6GuestBuilder::produce(&attr_refs).expect("produce guest builds");
        let produce_id = fc_artifact::component_id(&produce_bytes);
        components.push(ComponentDecl {
            id: produce_id,
            name: "producer".into(),
            role: ComponentRole::Produce,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: Vec::new(),
            consumes: Vec::new(),
            config: BTreeMap::new(),
        });
        bag.insert(produce_id, produce_bytes);
    }

    let mut builder = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(EXPIRES);
    for comp in components {
        builder = builder.component(comp);
    }
    for (k, v) in metadata {
        builder = builder.metadata(&k, v);
    }
    let manifest: Manifest = builder.build();

    fc_issuer::issue(&manifest, &bag, &signer).expect("issue")
}

/// Convenience wrapper for the two attribute-category fixtures that
/// carry no authorize component at all — those need a manifest with no
/// components (or only a produce guest).
fn build_envelope_no_authorize(
    category_byte: u8,
    metadata: BTreeMap<String, MetadataValue>,
    produce_attributes: Option<Vec<(String, AttributeValue)>>,
) -> Vec<u8> {
    let signer = ed25519_signer(category_byte);

    let mut components: Vec<ComponentDecl> = Vec::new();
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();

    if let Some(attrs) = produce_attributes {
        let attr_refs: Vec<(&str, AttributeValue)> =
            attrs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let produce_bytes =
            Phase6GuestBuilder::produce(&attr_refs).expect("produce guest builds");
        let produce_id = fc_artifact::component_id(&produce_bytes);
        components.push(ComponentDecl {
            id: produce_id,
            name: "producer".into(),
            role: ComponentRole::Produce,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: Vec::new(),
            consumes: Vec::new(),
            config: BTreeMap::new(),
        });
        bag.insert(produce_id, produce_bytes);
    }

    let mut builder = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(EXPIRES);
    for comp in components {
        builder = builder.component(comp);
    }
    for (k, v) in metadata {
        builder = builder.metadata(&k, v);
    }
    let manifest: Manifest = builder.build();

    fc_issuer::issue(&manifest, &bag, &signer).expect("issue")
}

// ─── Fixture specifications ──────────────────────────────────────────────

/// A single fixture — the (category, name) location it writes to plus
/// the raw envelope bytes and the expected-outcome projection.
struct Fixture {
    category: &'static str,
    name: &'static str,
    envelope: Vec<u8>,
    expected: Expected,
}

fn wasi_filesystem_iface() -> InterfaceIdSpec {
    InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3")
}

fn wasi_http_iface() -> InterfaceIdSpec {
    InterfaceIdSpec::new("wasi", "http", "types", "0.2.3")
}

fn unknown_iface() -> InterfaceIdSpec {
    InterfaceIdSpec::new("example", "unknown", "interface", "0.0.0")
}

// ── grants/ ──────────────────────────────────────────────────────────────

fn fx_grants_wasi_filesystem() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_filesystem_iface(),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![GuestConstraint::StringValue(
            "root".into(),
            "/allowed".into(),
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_GRANTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "grants",
        name: "wasi-filesystem",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:filesystem/types@0.2.3",
                resource: Some("descriptor"),
                operations: vec!["read", "stat", "list"],
                constraints: vec![ConstraintExpectation {
                    key: "root",
                    kind: "string-value",
                    value: ConstraintValue::String("/allowed"),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_grants_wasi_http() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_http_iface(),
        resource: Some("outgoing-request".into()),
        operations: vec!["GET".into()],
        constraints: vec![GuestConstraint::ListStringValue(
            "fc.http.authorities".into(),
            vec!["example.com".into()],
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_GRANTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "grants",
        name: "wasi-http",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:http/types@0.2.3",
                resource: Some("outgoing-request"),
                operations: vec!["GET"],
                constraints: vec![ConstraintExpectation {
                    key: "fc.http.authorities",
                    kind: "list-string-value",
                    value: ConstraintValue::ListString(vec!["example.com"]),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_grants_wrong_interface() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: unknown_iface(),
        resource: None,
        operations: vec!["invoke".into()],
        constraints: Vec::new(),
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_GRANTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "grants",
        name: "wrong-interface",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "example:unknown/interface@0.0.0",
                resource: None,
                operations: vec!["invoke"],
                constraints: Vec::new(),
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_grants_empty() -> Fixture {
    let envelope = build_envelope(CATEGORY_GRANTS, &[], BTreeMap::new(), None);
    Fixture {
        category: "grants",
        name: "empty",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: Vec::new(),
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_grants_multiple() -> Fixture {
    let fs_spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_filesystem_iface(),
        resource: Some("descriptor".into()),
        operations: vec!["read".into()],
        constraints: Vec::new(),
        expires_at: None,
    };
    let http_spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_http_iface(),
        resource: Some("outgoing-request".into()),
        operations: vec!["GET".into()],
        constraints: Vec::new(),
        expires_at: None,
    };
    let custom_spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: InterfaceIdSpec::new("example", "custom", "capability", "1.0.0"),
        resource: None,
        operations: vec!["execute".into()],
        constraints: Vec::new(),
        expires_at: None,
    };
    let envelope = build_envelope(
        CATEGORY_GRANTS,
        &[fs_spec, http_spec, custom_spec],
        BTreeMap::new(),
        None,
    );
    Fixture {
        category: "grants",
        name: "multiple",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![
                GrantExpectation {
                    interface: "wasi:filesystem/types@0.2.3",
                    resource: Some("descriptor"),
                    operations: vec!["read"],
                    constraints: Vec::new(),
                },
                GrantExpectation {
                    interface: "wasi:http/types@0.2.3",
                    resource: Some("outgoing-request"),
                    operations: vec!["GET"],
                    constraints: Vec::new(),
                },
                GrantExpectation {
                    interface: "example:custom/capability@1.0.0",
                    resource: None,
                    operations: vec!["execute"],
                    constraints: Vec::new(),
                },
            ],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

// ── constraints/ ─────────────────────────────────────────────────────────

fn fx_constraints_string_value() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_filesystem_iface(),
        resource: None,
        operations: Vec::new(),
        constraints: vec![GuestConstraint::StringValue(
            "root".into(),
            "/allowed".into(),
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_CONSTRAINTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "constraints",
        name: "string-value",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:filesystem/types@0.2.3",
                resource: None,
                operations: Vec::new(),
                constraints: vec![ConstraintExpectation {
                    key: "root",
                    kind: "string-value",
                    value: ConstraintValue::String("/allowed"),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_constraints_list_string() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_filesystem_iface(),
        resource: None,
        operations: Vec::new(),
        constraints: vec![GuestConstraint::ListStringValue(
            "operations".into(),
            vec!["read".into(), "stat".into()],
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_CONSTRAINTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "constraints",
        name: "list-string",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:filesystem/types@0.2.3",
                resource: None,
                operations: Vec::new(),
                constraints: vec![ConstraintExpectation {
                    key: "operations",
                    kind: "list-string-value",
                    value: ConstraintValue::ListString(vec!["read", "stat"]),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_constraints_integer_max() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_http_iface(),
        resource: None,
        operations: Vec::new(),
        constraints: vec![GuestConstraint::IntegerValue(
            "max-body-bytes".into(),
            4096,
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_CONSTRAINTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "constraints",
        name: "integer-max",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:http/types@0.2.3",
                resource: None,
                operations: Vec::new(),
                constraints: vec![ConstraintExpectation {
                    key: "max-body-bytes",
                    kind: "integer-value",
                    value: ConstraintValue::Integer(4096),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_constraints_boolean_tighten() -> Fixture {
    let spec = RequestedGrantSpec {
        component_id: GRANT_COMPONENT_ID,
        interface: wasi_filesystem_iface(),
        resource: None,
        operations: Vec::new(),
        constraints: vec![GuestConstraint::BooleanValue(
            "follow-symlinks".into(),
            false,
        )],
        expires_at: None,
    };
    let envelope = build_envelope(CATEGORY_CONSTRAINTS, &[spec], BTreeMap::new(), None);
    Fixture {
        category: "constraints",
        name: "boolean-tighten",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: vec![GrantExpectation {
                interface: "wasi:filesystem/types@0.2.3",
                resource: None,
                operations: Vec::new(),
                constraints: vec![ConstraintExpectation {
                    key: "follow-symlinks",
                    kind: "boolean-value",
                    value: ConstraintValue::Boolean(false),
                }],
            }],
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

// ── attributes/ ──────────────────────────────────────────────────────────

fn fx_attributes_manifest_declared() -> Fixture {
    let mut metadata: BTreeMap<String, MetadataValue> = BTreeMap::new();
    metadata.insert("fc.audience".into(), MetadataValue::Text("public".into()));
    metadata.insert("fc.subject".into(), MetadataValue::Text("widget-42".into()));
    let envelope = build_envelope_no_authorize(CATEGORY_ATTRIBUTES, metadata, None);
    Fixture {
        category: "attributes",
        name: "manifest-declared",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: Vec::new(),
            manifest_attributes: vec![
                AttributeExpectation {
                    key: "fc.audience",
                    kind: "string",
                    value: AttributeExpValue::String("public"),
                },
                AttributeExpectation {
                    key: "fc.subject",
                    kind: "string",
                    value: AttributeExpValue::String("widget-42"),
                },
            ],
            produced_attributes: Vec::new(),
        },
    }
}

fn fx_attributes_produced_merged() -> Fixture {
    let mut metadata: BTreeMap<String, MetadataValue> = BTreeMap::new();
    metadata.insert("fc.audience".into(), MetadataValue::Text("public".into()));
    let produce = vec![
        ("produce.probe".to_string(), AttributeValue::Boolean(true)),
        ("produce.count".to_string(), AttributeValue::Integer(42)),
    ];
    let envelope =
        build_envelope_no_authorize(CATEGORY_ATTRIBUTES, metadata, Some(produce));
    Fixture {
        category: "attributes",
        name: "produced-merged",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: Vec::new(),
            manifest_attributes: vec![AttributeExpectation {
                key: "fc.audience",
                kind: "string",
                value: AttributeExpValue::String("public"),
            }],
            produced_attributes: vec![
                AttributeExpectation {
                    key: "produce.probe",
                    kind: "boolean",
                    value: AttributeExpValue::Boolean(true),
                },
                AttributeExpectation {
                    key: "produce.count",
                    kind: "integer",
                    value: AttributeExpValue::Integer(42),
                },
            ],
        },
    }
}

fn fx_attributes_empty() -> Fixture {
    let envelope = build_envelope_no_authorize(CATEGORY_ATTRIBUTES, BTreeMap::new(), None);
    Fixture {
        category: "attributes",
        name: "empty",
        envelope,
        expected: Expected {
            decision: "Abstain",
            trusted_signature_count: 1,
            verified_signature_count: 1,
            signature: default_signature(),
            grants: Vec::new(),
            manifest_attributes: Vec::new(),
            produced_attributes: Vec::new(),
        },
    }
}

// Reference-only guard against an unused-import diagnostic on the
// `Explanation` type — kept in the import list so a future authorize-
// deny fixture (an obvious follow-on) does not have to re-import it.
#[allow(dead_code)]
fn _unused_explanation_ref() -> Option<Explanation> {
    None
}

// ─── main ────────────────────────────────────────────────────────────────

fn workspace_fixtures_root() -> PathBuf {
    // CARGO_MANIFEST_DIR points at runtime/crates/fc-conformance; walk up
    // three levels to the repo root, then into spec/conformance/fixtures.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent() // crates/
        .and_then(|p| p.parent()) // runtime/
        .and_then(|p| p.parent()) // repo root
        .map(|p| p.join("spec").join("conformance").join("fixtures"))
        .expect("workspace fixtures root resolves relative to CARGO_MANIFEST_DIR")
}

fn write_fixture(root: &Path, fx: &Fixture) {
    let dir = root.join(fx.category);
    fs::create_dir_all(&dir).expect("create fixture directory");
    let envelope_path = dir.join(format!("{}.fc", fx.name));
    let expected_path = dir.join(format!("{}.expected.toml", fx.name));
    fs::write(&envelope_path, &fx.envelope).expect("write .fc envelope");
    fs::write(&expected_path, render_expected_toml(&fx.expected))
        .expect("write .expected.toml");
    println!("wrote {}", envelope_path.display());
    println!("wrote {}", expected_path.display());
}

fn all_fixtures() -> Vec<Fixture> {
    vec![
        // grants/
        fx_grants_wasi_filesystem(),
        fx_grants_wasi_http(),
        fx_grants_wrong_interface(),
        fx_grants_empty(),
        fx_grants_multiple(),
        // constraints/
        fx_constraints_string_value(),
        fx_constraints_list_string(),
        fx_constraints_integer_max(),
        fx_constraints_boolean_tighten(),
        // attributes/
        fx_attributes_manifest_declared(),
        fx_attributes_produced_merged(),
        fx_attributes_empty(),
    ]
}

fn main() {
    let root = match std::env::args().nth(1) {
        Some(dir) => PathBuf::from(dir),
        None => workspace_fixtures_root(),
    };

    println!(
        "generating fixtures into {}",
        root.display()
    );
    for fx in all_fixtures() {
        write_fixture(&root, &fx);
    }
    println!("wrote 12 .fc + 12 .expected.toml files");
}
