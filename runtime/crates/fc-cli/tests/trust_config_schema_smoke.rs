//! JSON Schema smoke test for the FC-0012 `fc verify --trust-config`
//! TOML surface.
//!
//! Wave 26 shipped a Draft 2020-12 JSON Schema at
//! `spec/FC-0012/schemas/trust-config.schema.json` describing the
//! `[[trusted_signer]]` / `[[principal_resolver]]` / `[[signer]]` array
//! shapes consumed by `fc-cli`'s wave-24 `trust_config_resolver.rs`
//! parser (plus `fc-trust-store`). Nothing at CI time exercised the
//! shipped schema against the real fixtures until now. This file
//! closes that gap so a future edit that lets the `fc-cli` parser
//! diverge from the schema — or the other way around — trips a
//! workspace test rather than shipping.
//!
//! The suite mirrors the wave-18 `json_schema_smoke.rs` / `cddl_smoke
//! .rs` consumption pattern:
//!
//! 1. Load `trust-config.schema.json` from the repo tree via
//!    `CARGO_MANIFEST_DIR` + a fixed relative traversal.
//! 2. Compile it once with the `jsonschema` crate under Draft 2020-12.
//! 3. For each TOML fixture — positive and negative — parse the TOML
//!    with the `toml` crate, project it into a `serde_json::Value` via
//!    `serde_json::to_value(&toml::Value::…)` (the projection FC-0012 §
//!    TOML-as-JSON convention documents), and validate.
//!
//! The positive fixtures mirror the wave-24 `[[principal_resolver]]`
//! shapes in `tests/trust_config_resolver.rs` (one for each of the four
//! resolver kinds) plus two `[[trusted_signer]]` migration-guidance
//! shapes from FC-0022 (an inline-`key` block and a `key_ref` block).
//! Every positive fixture MUST validate; every negative fixture MUST
//! fail. If the schema and the shipped parser ever disagree on any
//! fixture, either this test or `trust_config_resolver.rs`'s parser
//! tests trip.

use std::path::PathBuf;

use jsonschema::Validator;
use serde_json::Value;

/// Load `spec/FC-0012/schemas/trust-config.schema.json` from disk.
///
/// `fc-cli` lives at `runtime/crates/fc-cli/`; the schemas live at
/// `spec/FC-0012/schemas/` under the repo root. Three `..` segments
/// climb from `CARGO_MANIFEST_DIR` back to the root — the same traversal
/// the wave-18 `json_schema_smoke.rs` uses for the FC-0019 schemas.
fn load_schema() -> Value {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../../../spec/FC-0012/schemas/trust-config.schema.json");
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|err| panic!("parse {}: {err}", path.display()))
}

/// Compile a validator for the trust-config schema. FC-0012's schema is
/// a single self-contained file — all `$ref`s point at local `#/$defs/…`
/// slots, so no `referencing::Registry` is needed.
fn make_validator() -> Validator {
    let schema = load_schema();
    jsonschema::options()
        .build(&schema)
        .expect("trust-config.schema.json compiles under Draft 2020-12")
}

/// Parse a TOML string and project it to the JSON shape the schema
/// pins.
///
/// FC-0012 § TOML-as-JSON convention documents that operators (and
/// their tooling) validate the JSON projection of the TOML file rather
/// than the raw TOML AST. `toml::Value` implements `serde::Serialize`,
/// so `serde_json::to_value` walks it once and yields the projection.
///
/// Every fixture in this suite uses only strings, integers, arrays, and
/// nested tables (no TOML datetimes), so the projection is
/// round-trip-safe without any manual traversal.
fn toml_to_json(text: &str) -> Value {
    let toml_value: toml::Value = toml::from_str(text)
        .unwrap_or_else(|err| panic!("test fixture parses as TOML: {err}\n{text}"));
    serde_json::to_value(&toml_value)
        .expect("toml::Value projects to serde_json::Value")
}

/// Collect a validator's error strings for a fixture. Called from
/// positive-case asserts so the diagnostic names the specific keyword
/// that rejected the fixture when it was expected to pass.
fn error_strings(validator: &Validator, doc: &Value) -> Vec<String> {
    validator.iter_errors(doc).map(|e| e.to_string()).collect()
}

// ─── Positive fixtures ───────────────────────────────────────────────
//
// Each fixture is shape-lifted from `tests/trust_config_resolver.rs`
// (the wave-24 parser tests) or from FC-0022's migration-guidance
// prose, and must validate against `trust-config.schema.json`.

/// `pkcs11-x509` `[[principal_resolver]]` with a stub cert-fetcher.
/// Mirrors `trust_config_registers_pkcs11_x509_with_stub_fetcher` in
/// `tests/trust_config_resolver.rs`.
const RESOLVER_PKCS11_X509_TOML: &str = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
trust_anchors = ["/etc/fc/root-ca.pem"]
cert_fetcher = { type = "stub" }
"#;

/// `did-web` `[[principal_resolver]]` with the `blocking-https`
/// transport. Mirrors
/// `trust_config_did_web_reqwest_transport_parses`.
const RESOLVER_DID_WEB_TOML: &str = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "blocking-https", user_agent = "fc/0.1", timeout_ms = 5000 }
"#;

/// `did-key` `[[principal_resolver]]`. Mirrors
/// `trust_config_registers_did_key`.
const RESOLVER_DID_KEY_TOML: &str = r#"
[[principal_resolver]]
scheme = "did:key"
type = "did-key"
"#;

/// `spiffe` `[[principal_resolver]]`. Mirrors
/// `trust_config_registers_spiffe`.
const RESOLVER_SPIFFE_TOML: &str = r#"
[[principal_resolver]]
scheme = "spiffe"
type = "spiffe"
"#;

/// `[[trusted_signer]]` block with inline hex-encoded raw public-key
/// bytes. Matches FC-0022 § Inline-key deprecation timeline's
/// pre-migration shape. The key is the wave-22 sample Ed25519 public
/// key used elsewhere in the crate.
const TRUSTED_SIGNER_INLINE_KEY_TOML: &str = r#"
[[trusted_signer]]
type = "did:web"
value = "auth.example.com"
key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
"#;

/// `[[trusted_signer]]` block with a `key_ref` resolver-backed shape.
/// Matches FC-0022 § Inline-key deprecation timeline's post-migration
/// shape — the migration target for the inline-`key` deprecation.
const TRUSTED_SIGNER_KEY_REF_TOML: &str = r#"
[[trusted_signer]]
type = "did:web"
value = "hsm.example.com"

[trusted_signer.key_ref]
type = "pkcs11"
value = "pkcs11:object=hsm-signer-1;type=public"
"#;

// ─── Negative fixtures ───────────────────────────────────────────────
//
// Each negative fixture pins a specific rejection rule; when a schema
// edit weakens the rule the corresponding assert trips.

/// Uppercase scheme string on `[[trusted_signer]]`. The `scheme`
/// sub-schema pins a lower-case-only pattern (matching FC-0019 v0.2's
/// `issuer.kind`); an uppercase spelling must fail.
const NEG_UPPERCASE_SCHEME_TOML: &str = r#"
[[trusted_signer]]
type = "DID-WEB"
value = "auth.example.com"
key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
"#;

/// Unknown `type` on `[[principal_resolver]]`. The `oneOf` on
/// `principal-resolver` narrows `type` to the four supported kinds via
/// per-branch `const`; anything else falls off every branch. Mirrors
/// `trust_config_unknown_resolver_kind_returns_config_error` in the
/// parser tests.
const NEG_UNKNOWN_RESOLVER_KIND_TOML: &str = r#"
[[principal_resolver]]
scheme = "did:whatever"
type = "not-a-real-kind"
"#;

/// `pkcs11-x509` resolver block missing the required `trust_anchors`
/// field. The wave-24 loader rejects this with `Pkcs11MissingTrustAnchors`;
/// the schema rejects it via `required: [ ..., "trust_anchors", ...]`
/// on the `pkcs11-x509` oneOf branch.
const NEG_PKCS11_MISSING_TRUST_ANCHORS_TOML: &str = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
cert_fetcher = { type = "stub" }
"#;

/// `[[trusted_signer]]` block that supplies **both** an inline `key`
/// and a `key_ref`. The `trusted-signer` `oneOf` treats the two as
/// mutually exclusive.
const NEG_TRUSTED_SIGNER_KEY_AND_KEY_REF_TOML: &str = r#"
[[trusted_signer]]
type = "did:web"
value = "auth.example.com"
key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"

[trusted_signer.key_ref]
type = "pkcs11"
value = "pkcs11:object=hsm-signer-1;type=public"
"#;

/// `did-web` `[[principal_resolver]]` block missing the required
/// `transport` sub-table. The `did-web` oneOf branch pins
/// `required: ["scheme", "type", "transport"]`.
const NEG_DID_WEB_MISSING_TRANSPORT_TOML: &str = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
"#;

// ─── Positive-case tests ─────────────────────────────────────────────

#[test]
fn trust_config_schema_accepts_positive_fixtures() {
    let validator = make_validator();
    let cases: &[(&str, &str)] = &[
        ("pkcs11-x509-resolver", RESOLVER_PKCS11_X509_TOML),
        ("did-web-resolver", RESOLVER_DID_WEB_TOML),
        ("did-key-resolver", RESOLVER_DID_KEY_TOML),
        ("spiffe-resolver", RESOLVER_SPIFFE_TOML),
        ("trusted-signer-inline-key", TRUSTED_SIGNER_INLINE_KEY_TOML),
        ("trusted-signer-key-ref", TRUSTED_SIGNER_KEY_REF_TOML),
    ];
    let mut passed = 0usize;
    for (label, toml_text) in cases {
        let doc = toml_to_json(toml_text);
        assert!(
            validator.is_valid(&doc),
            "trust-config.schema.json rejected the `{label}` positive fixture; errors:\n{}",
            error_strings(&validator, &doc).join("\n"),
        );
        passed += 1;
    }
    // Print the positive-case count so the smoke-test tail in verify
    // logs shows the assertion breadth. `println!` output is only
    // surfaced with `--nocapture`; a passing run still prints the
    // canonical "test result: ok" summary either way.
    println!("trust-config schema smoke: {passed} positive fixtures validated");
    assert_eq!(passed, cases.len(), "every positive fixture must run");
}

// ─── Negative-case tests ─────────────────────────────────────────────

#[test]
fn trust_config_schema_rejects_negative_fixtures() {
    let validator = make_validator();
    let cases: &[(&str, &str)] = &[
        ("uppercase-scheme", NEG_UPPERCASE_SCHEME_TOML),
        ("unknown-resolver-kind", NEG_UNKNOWN_RESOLVER_KIND_TOML),
        (
            "pkcs11-missing-trust-anchors",
            NEG_PKCS11_MISSING_TRUST_ANCHORS_TOML,
        ),
        (
            "trusted-signer-key-plus-key-ref",
            NEG_TRUSTED_SIGNER_KEY_AND_KEY_REF_TOML,
        ),
        (
            "did-web-missing-transport",
            NEG_DID_WEB_MISSING_TRANSPORT_TOML,
        ),
    ];
    let mut rejected = 0usize;
    for (label, toml_text) in cases {
        let doc = toml_to_json(toml_text);
        assert!(
            !validator.is_valid(&doc),
            "trust-config.schema.json accepted the `{label}` negative fixture; \
             schema drift — the corresponding rule was weakened",
        );
        rejected += 1;
    }
    println!("trust-config schema smoke: {rejected} negative fixtures rejected");
    assert_eq!(rejected, cases.len(), "every negative fixture must run");
}
