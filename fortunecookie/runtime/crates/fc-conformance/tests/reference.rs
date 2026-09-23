//! Reference-runtime integration test for the FC-0023 conformance suite.
//!
//! Drives the wasmtime-backed [`fc_runtime_wasmtime_v48::WasmtimeExecutor`]
//! against every checked-in fixture under
//! `spec/conformance/fixtures/{grants,constraints,attributes}` and
//! asserts the observed [`fc_runtime::RuntimeResult`] shape matches the
//! outcome the sibling `<name>.expected.toml` documents.
//!
//! # Wave-scoped scope
//!
//! The full FC-0023 driver — [`fc_conformance::ConformanceRuntime`]
//! trait plus [`fc_conformance::run_suite`] — is owned by the sibling
//! wave that lands the runner. Until that wave lands, this file:
//!
//! 1. Confirms every category directory carries the 12 `.fc` +
//!    `.expected.toml` file pairs the generator emitted (structural
//!    check — the checked-in fixtures survive a repo clone), and
//! 2. Drives every `.fc` envelope through the wasmtime executor's
//!    `execute` entry point and asserts the observable
//!    [`fc_runtime::RuntimeResult`] fields match the fixture-declared
//!    outcome — the behavioural check the suite exists to enforce.
//!
//! When the runner lands, the checks below fold into
//! `<WasmtimeConformanceRuntime as ConformanceRuntime>` and this file
//! collapses to a `run_suite(...)` invocation plus an assertion on
//! `report.all_passed()`. Wiring the fold-over is tracked in the
//! outer task's `deferred_or_followons` field.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fc_manifest::Principal;
use fc_runtime_wasmtime_v48::WasmtimeExecutor;
use fc_signer_software::Ed25519Signer;

/// Root of the fixture tree relative to this crate's `CARGO_MANIFEST_DIR`.
///
/// `runtime/crates/fc-conformance/` → up three → repo root →
/// `spec/conformance/fixtures/`.
fn fixtures_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.join("spec").join("conformance").join("fixtures"))
        .expect("workspace fixtures root resolves relative to CARGO_MANIFEST_DIR")
}

/// The 12 fixtures the generator emits, keyed by `(category, name)`.
///
/// Kept in a table (not derived from a filesystem walk) so a missing
/// checkout surfaces immediately as a compile-time-known assertion
/// failure — a directory scan would silently pass an empty tree.
const FIXTURE_TABLE: &[(&str, &str)] = &[
    // grants/
    ("grants", "wasi-filesystem"),
    ("grants", "wasi-http"),
    ("grants", "wrong-interface"),
    ("grants", "empty"),
    ("grants", "multiple"),
    // constraints/
    ("constraints", "string-value"),
    ("constraints", "list-string"),
    ("constraints", "integer-max"),
    ("constraints", "boolean-tighten"),
    // attributes/
    ("attributes", "manifest-declared"),
    ("attributes", "produced-merged"),
    ("attributes", "empty"),
];

/// Category-to-Ed25519-seed-byte mapping shared across every agent in
/// the FC-0023 rollout. Fixtures generated under a different byte
/// would fail this test's crypto-verify hop.
fn category_seed_byte(category: &str) -> u8 {
    match category {
        "grants" => 0x0a,
        "constraints" => 0x0b,
        "attributes" => 0x0c,
        other => panic!("unknown fixture category `{other}`"),
    }
}

/// Rebuild the deterministic signer used to mint every fixture in
/// `category`, exactly the way the generator binary does. Returns the
/// [`fc_signer_software::Ed25519Signer`] whose public key the verifier
/// pins as trusted.
fn signer_for(category: &str) -> Ed25519Signer {
    let mut seed = [0u8; 32];
    seed[0] = 0xFC;
    seed[1] = category_seed_byte(category);
    Ed25519Signer::from_seed(seed, Principal::did_web("signer.example.com"))
}

#[test]
fn checked_in_fixtures_exist() {
    // Structural precondition — every fixture the generator claims to
    // emit must be checked in. Fails fast on a partial checkout or a
    // missing category directory.
    let root = fixtures_root();
    assert!(
        root.is_dir(),
        "fixtures root missing: {}. Run `cargo run -p fc-conformance --bin \
         gen_grants_constraints_attributes` to regenerate.",
        root.display(),
    );

    let mut missing: Vec<PathBuf> = Vec::new();
    for (category, name) in FIXTURE_TABLE {
        let envelope = root.join(category).join(format!("{name}.fc"));
        let expected = root.join(category).join(format!("{name}.expected.toml"));
        if !envelope.is_file() {
            missing.push(envelope);
        }
        if !expected.is_file() {
            missing.push(expected);
        }
    }
    assert!(
        missing.is_empty(),
        "the following fixture files are missing under {}: {:#?}. \
         Regenerate with `cargo run -p fc-conformance --bin \
         gen_grants_constraints_attributes`.",
        root.display(),
        missing,
    );
    assert_eq!(
        FIXTURE_TABLE.len(),
        12,
        "the FC-0023 fixture roster is 12 fixtures — the table drifted",
    );
}

// ─── Fixture-expected outcome parser ─────────────────────────────────────

/// A minimal, hand-rolled projection of the expected TOML file — just
/// enough of the schema to drive the reference assertions.
///
/// We intentionally do not pull the `toml` crate into the dependency
/// graph for this test: the expected files are machine-generated with a
/// stable shape (see `gen_grants_constraints_attributes.rs`) so a
/// section-by-section reader over the raw string is both cheaper and
/// easier to review than another parser dep.
#[derive(Debug, Default)]
struct ExpectedOutcome {
    decision: String,
    grants: Vec<ExpectedGrant>,
    produced_attributes: Vec<ExpectedAttribute>,
    manifest_attributes: Vec<ExpectedAttribute>,
}

#[derive(Debug, Default)]
struct ExpectedGrant {
    interface: String,
    resource: Option<String>,
    operations: Vec<String>,
    constraints: Vec<ExpectedConstraint>,
}

#[derive(Debug, Default)]
struct ExpectedConstraint {
    key: String,
    kind: String,
    value_raw: String,
}

#[derive(Debug, Default)]
struct ExpectedAttribute {
    key: String,
    kind: String,
    value_raw: String,
}

/// Extremely small parser for the TOML shape the generator emits.
/// Handles the exact subset of TOML the fixture files use:
///
/// * `key = "string"` / `key = <bool>` / `key = <int>` / `key = ["a", "b"]`
/// * `[section]` and `[[array.of.table]]` headers.
///
/// Anything outside this subset panics — deliberate, because the input
/// is machine-generated with a known shape.
fn parse_expected(text: &str) -> ExpectedOutcome {
    #[derive(Debug, PartialEq, Eq)]
    enum Section {
        None,
        Verification,
        Grant,
        GrantConstraint,
        ManifestAttribute,
        ProducedAttribute,
    }

    let mut outcome = ExpectedOutcome::default();
    let mut section = Section::None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(header) = line.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
            match header {
                "verification.signatures" => {
                    // Skipped — the signature block is documented but the
                    // wasmtime executor result does not surface signature
                    // counts; the runner wave will fold these into the
                    // ConformanceOutcome projection.
                    section = Section::None;
                }
                "grants" => {
                    outcome.grants.push(ExpectedGrant::default());
                    section = Section::Grant;
                }
                "grants.constraints" => {
                    outcome
                        .grants
                        .last_mut()
                        .expect("[[grants.constraints]] appears before [[grants]]")
                        .constraints
                        .push(ExpectedConstraint::default());
                    section = Section::GrantConstraint;
                }
                "manifest_attributes" => {
                    outcome
                        .manifest_attributes
                        .push(ExpectedAttribute::default());
                    section = Section::ManifestAttribute;
                }
                "produced_attributes" => {
                    outcome
                        .produced_attributes
                        .push(ExpectedAttribute::default());
                    section = Section::ProducedAttribute;
                }
                other => panic!("unknown [[section]] `{other}` in expected TOML"),
            }
            continue;
        }

        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            match header {
                "verification" => section = Section::Verification,
                other => panic!("unknown [section] `{other}` in expected TOML"),
            }
            continue;
        }

        // `key = value` — split on the first `=` (values are string-only
        // or scalars from the generator, so no `=` collisions).
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => panic!("expected TOML line lacks `=`: `{line}`"),
        };

        match section {
            Section::Verification => {
                if key == "decision" {
                    outcome.decision = strip_toml_string(value);
                }
                // trusted_signature_count / verified_signature_count are
                // documented in the fixture but unenforced here — see the
                // note on [[verification.signatures]] above.
            }
            Section::Grant => {
                let grant = outcome
                    .grants
                    .last_mut()
                    .expect("Section::Grant is only set after a [[grants]] header");
                match key {
                    "interface" => grant.interface = strip_toml_string(value),
                    "resource" => grant.resource = Some(strip_toml_string(value)),
                    "operations" => grant.operations = parse_toml_string_list(value),
                    other => panic!("unknown [[grants]] key `{other}`"),
                }
            }
            Section::GrantConstraint => {
                let constraint = outcome
                    .grants
                    .last_mut()
                    .and_then(|g| g.constraints.last_mut())
                    .expect(
                        "Section::GrantConstraint is only set after a [[grants.constraints]] header",
                    );
                match key {
                    "key" => constraint.key = strip_toml_string(value),
                    "kind" => constraint.kind = strip_toml_string(value),
                    "value" => constraint.value_raw = value.to_string(),
                    other => panic!("unknown [[grants.constraints]] key `{other}`"),
                }
            }
            Section::ManifestAttribute => {
                let attr = outcome
                    .manifest_attributes
                    .last_mut()
                    .expect("Section::ManifestAttribute is only set after a header");
                match key {
                    "key" => attr.key = strip_toml_string(value),
                    "kind" => attr.kind = strip_toml_string(value),
                    "value" => attr.value_raw = value.to_string(),
                    other => panic!("unknown [[manifest_attributes]] key `{other}`"),
                }
            }
            Section::ProducedAttribute => {
                let attr = outcome
                    .produced_attributes
                    .last_mut()
                    .expect("Section::ProducedAttribute is only set after a header");
                match key {
                    "key" => attr.key = strip_toml_string(value),
                    "kind" => attr.kind = strip_toml_string(value),
                    "value" => attr.value_raw = value.to_string(),
                    other => panic!("unknown [[produced_attributes]] key `{other}`"),
                }
            }
            Section::None => {
                // Skipped section — signatures block.
            }
        }
    }
    outcome
}

fn strip_toml_string(s: &str) -> String {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or_else(|| panic!("expected TOML string, got `{trimmed}`"));
    inner.to_string()
}

fn parse_toml_string_list(s: &str) -> Vec<String> {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or_else(|| panic!("expected TOML list, got `{trimmed}`"));
    if inner.trim().is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(|piece| strip_toml_string(piece.trim()))
        .collect()
}

// ─── Reference driver ────────────────────────────────────────────────────

#[test]
fn wasmtime_reference_runtime_drives_every_fixture() {
    let root = fixtures_root();
    if !root.is_dir() {
        // The sibling structural test already fails loudly on a missing
        // root; short-circuit here so this test does not report a
        // redundant panic.
        eprintln!(
            "fixture root missing at {} — skipping reference-runtime drive",
            root.display(),
        );
        return;
    }

    let executor = WasmtimeExecutor::new().expect("wasmtime engine");
    let mut failures: Vec<String> = Vec::new();

    for (category, name) in FIXTURE_TABLE {
        let envelope_path = root.join(category).join(format!("{name}.fc"));
        let expected_path = root.join(category).join(format!("{name}.expected.toml"));

        let envelope_bytes = match fs::read(&envelope_path) {
            Ok(b) => b,
            Err(e) => {
                failures.push(format!(
                    "{category}/{name}: failed to read envelope {}: {e}",
                    envelope_path.display()
                ));
                continue;
            }
        };
        let expected_text = match fs::read_to_string(&expected_path) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!(
                    "{category}/{name}: failed to read expected {}: {e}",
                    expected_path.display()
                ));
                continue;
            }
        };
        let expected = parse_expected(&expected_text);

        match drive_one(&executor, category, &envelope_bytes, &expected) {
            Ok(()) => {}
            Err(msg) => failures.push(format!("{category}/{name}: {msg}")),
        }
    }

    assert!(
        failures.is_empty(),
        "reference-runtime drive failed for {} fixture(s):\n  - {}",
        failures.len(),
        failures.join("\n  - "),
    );
}

/// Verify + execute one fixture and compare the observed outcome to
/// `expected`. Returns `Ok(())` on match, `Err(msg)` on any mismatch.
fn drive_one(
    executor: &WasmtimeExecutor,
    category: &str,
    envelope_bytes: &[u8],
    expected: &ExpectedOutcome,
) -> Result<(), String> {
    // The fixture generator freezes `now = 1_700_000_000` and expires =
    // 1_800_000_000 so `now = 1_700_000_100` is well inside the window
    // for every fixture regardless of category.
    let signer = signer_for(category);
    let verifier = fc_verify::Verifier::builder()
        .trusted_signer_key(
            Principal::did_web("signer.example.com"),
            signer.public_key(),
        )
        .now(1_700_000_100)
        .build()
        .map_err(|e| format!("verifier builder: {e}"))?;
    let verification = verifier
        .verify(envelope_bytes)
        .map_err(|e| format!("verify: {e}"))?;

    let result = executor
        .execute(&verification)
        .map_err(|e| format!("execute: {e}"))?;

    // Decision — string-projected to match the expected TOML.
    let observed_decision = match &result.decision {
        fc_context::Decision::Allow => "Allow",
        fc_context::Decision::Deny(_) => "Deny",
        fc_context::Decision::Abstain => "Abstain",
        fc_context::Decision::Challenge(_) => "Challenge",
    };
    if observed_decision != expected.decision {
        return Err(format!(
            "decision mismatch: expected `{}`, got `{}`",
            expected.decision, observed_decision
        ));
    }

    // Grants — length + each field (interface canonical string, resource,
    // operations, constraint list).
    if result.grants.len() != expected.grants.len() {
        return Err(format!(
            "grant count mismatch: expected {}, got {}",
            expected.grants.len(),
            result.grants.len()
        ));
    }
    for (idx, (got, want)) in result.grants.iter().zip(expected.grants.iter()).enumerate() {
        let got_iface = got.interface.canonical();
        if got_iface != want.interface {
            return Err(format!(
                "grant[{idx}] interface mismatch: expected `{}`, got `{}`",
                want.interface, got_iface
            ));
        }
        if got.resource.as_deref() != want.resource.as_deref() {
            return Err(format!(
                "grant[{idx}] resource mismatch: expected `{:?}`, got `{:?}`",
                want.resource, got.resource
            ));
        }
        if got.operations != want.operations {
            return Err(format!(
                "grant[{idx}] operations mismatch: expected `{:?}`, got `{:?}`",
                want.operations, got.operations
            ));
        }
        if got.constraints.len() != want.constraints.len() {
            return Err(format!(
                "grant[{idx}] constraint count mismatch: expected {}, got {}",
                want.constraints.len(),
                got.constraints.len()
            ));
        }
        for (cidx, (gc, wc)) in got
            .constraints
            .iter()
            .zip(want.constraints.iter())
            .enumerate()
        {
            let (got_key, got_kind, got_value_raw) = project_constraint(gc);
            if got_key != wc.key {
                return Err(format!(
                    "grant[{idx}].constraint[{cidx}] key mismatch: expected `{}`, got `{}`",
                    wc.key, got_key
                ));
            }
            if got_kind != wc.kind {
                return Err(format!(
                    "grant[{idx}].constraint[{cidx}] kind mismatch: expected `{}`, got `{}`",
                    wc.kind, got_kind
                ));
            }
            if got_value_raw != wc.value_raw {
                return Err(format!(
                    "grant[{idx}].constraint[{cidx}] value mismatch: expected `{}`, got `{}`",
                    wc.value_raw, got_value_raw
                ));
            }
        }
    }

    // Produced attributes — length + each (key, kind, value).
    if result.produced_attributes.len() != expected.produced_attributes.len() {
        return Err(format!(
            "produced_attributes count mismatch: expected {}, got {}",
            expected.produced_attributes.len(),
            result.produced_attributes.len()
        ));
    }
    for (idx, (got, want)) in result
        .produced_attributes
        .iter()
        .zip(expected.produced_attributes.iter())
        .enumerate()
    {
        let (kind, value_raw) = project_attribute_value(&got.value);
        if got.key != want.key {
            return Err(format!(
                "produced_attributes[{idx}] key mismatch: expected `{}`, got `{}`",
                want.key, got.key
            ));
        }
        if kind != want.kind {
            return Err(format!(
                "produced_attributes[{idx}] kind mismatch: expected `{}`, got `{}`",
                want.kind, kind
            ));
        }
        if value_raw != want.value_raw {
            return Err(format!(
                "produced_attributes[{idx}] value mismatch: expected `{}`, got `{}`",
                want.value_raw, value_raw
            ));
        }
    }

    // Manifest attributes — surface projected from the manifest's metadata
    // map (see `project_manifest_attributes`). The wasmtime executor does
    // not surface these directly on `RuntimeResult`; the projection here
    // gives the runner wave a concrete reference for what the
    // ConformanceOutcome shape needs to expose.
    let observed_manifest_attrs = project_manifest_attributes(&verification.manifest);
    if observed_manifest_attrs.len() != expected.manifest_attributes.len() {
        return Err(format!(
            "manifest_attributes count mismatch: expected {}, got {}",
            expected.manifest_attributes.len(),
            observed_manifest_attrs.len()
        ));
    }
    for (idx, (got, want)) in observed_manifest_attrs
        .iter()
        .zip(expected.manifest_attributes.iter())
        .enumerate()
    {
        if got.key != want.key {
            return Err(format!(
                "manifest_attributes[{idx}] key mismatch: expected `{}`, got `{}`",
                want.key, got.key
            ));
        }
        if got.kind != want.kind {
            return Err(format!(
                "manifest_attributes[{idx}] kind mismatch: expected `{}`, got `{}`",
                want.kind, got.kind
            ));
        }
        if got.value_raw != want.value_raw {
            return Err(format!(
                "manifest_attributes[{idx}] value mismatch: expected `{}`, got `{}`",
                want.value_raw, got.value_raw
            ));
        }
    }

    Ok(())
}

fn project_constraint(c: &fc_broker::Constraint) -> (String, String, String) {
    match c {
        fc_broker::Constraint::StringValue(k, v) => {
            (k.clone(), "string-value".into(), toml_string(v))
        }
        fc_broker::Constraint::BytesValue(k, v) => (
            k.clone(),
            "bytes-value".into(),
            format!(
                "[{}]",
                v.iter()
                    .map(|b| format!("{b}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        fc_broker::Constraint::IntegerValue(k, v) => {
            (k.clone(), "integer-value".into(), format!("{v}"))
        }
        fc_broker::Constraint::BooleanValue(k, v) => {
            (k.clone(), "boolean-value".into(), format!("{v}"))
        }
        fc_broker::Constraint::ListStringValue(k, v) => {
            let items: Vec<String> = v.iter().map(|s| toml_string(s)).collect();
            (
                k.clone(),
                "list-string-value".into(),
                format!("[{}]", items.join(", ")),
            )
        }
    }
}

fn project_attribute_value(v: &fc_context::AttributeValue) -> (String, String) {
    match v {
        fc_context::AttributeValue::Boolean(b) => ("boolean".into(), format!("{b}")),
        fc_context::AttributeValue::Integer(i) => ("integer".into(), format!("{i}")),
        fc_context::AttributeValue::String(s) => ("string".into(), toml_string(s)),
        fc_context::AttributeValue::Bytes(b) => (
            "bytes-hex".into(),
            b.iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        ),
        fc_context::AttributeValue::ListString(v) => {
            let items: Vec<String> = v.iter().map(|s| toml_string(s)).collect();
            ("list-string".into(), format!("[{}]", items.join(", ")))
        }
    }
}

/// Project the manifest's metadata map into the fixture-declared
/// manifest_attributes shape (a stable pre-runner reference — the runner
/// wave will pick the exact projection contract).
fn project_manifest_attributes(manifest: &fc_manifest::Manifest) -> Vec<ExpectedAttribute> {
    // `BTreeMap` iteration is deterministic by key — matches the order
    // the generator wrote them in.
    let mut out: Vec<ExpectedAttribute> = Vec::new();
    for (key, value) in &manifest.metadata {
        let (kind, value_raw) = match value {
            fc_manifest::MetadataValue::Text(s) => ("string".to_string(), toml_string(s)),
            fc_manifest::MetadataValue::Bool(b) => ("boolean".to_string(), format!("{b}")),
            fc_manifest::MetadataValue::Int(i) => ("integer".to_string(), format!("{i}")),
            other => panic!("unsupported manifest metadata shape for key `{key}`: {other:?}"),
        };
        out.push(ExpectedAttribute {
            key: key.clone(),
            kind,
            value_raw,
        });
    }
    out
}

fn toml_string(s: &str) -> String {
    // Same escaping the generator uses so round-trip equality is exact.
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

// Suppress unused-import diagnostics for the Path/BTreeMap helpers on
// build configurations that fold away one of the two tests.
#[allow(dead_code)]
fn _touch_imports() -> (BTreeMap<String, String>, &'static Path) {
    (BTreeMap::new(), Path::new(""))
}
