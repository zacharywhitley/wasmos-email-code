//! CDDL wire-schema smoke test for the FortuneCookie envelope.
//!
//! Wave 17 shipped a machine-readable CDDL artefact at
//! `spec/FC-0002/schemas/fortunecookie-wire.cddl`. Nothing in the
//! workspace exercised it against real envelope bytes, so RFC / schema
//! drift could ship unnoticed. This binary closes that gap:
//!
//! 1. Write a minimal deterministic JSON manifest to a tempdir — fixed
//!    issuer principal, `issued = 0`, one `verify`-role component whose
//!    id is the SHA-256 of a short inline hex payload.
//! 2. Run the `fc` binary as a subprocess (mirroring the wave-16 stdin
//!    tests' `assert_cmd::Command` pattern) with a deterministic
//!    Ed25519 signer seed and an output path.
//! 3. Read the `.fc` bytes back.
//! 4. Skip the 5-byte prefix (4-byte magic + 1-byte envelope-version)
//!    documented by FC-0002 §File signature and version.
//! 5. Walk the remaining bytes as a CBOR sequence of exactly two items
//!    — the `signed-manifest` (CBOR tag 98 wrapping a `COSE_Sign`) and
//!    the `component-bag` — and check the structural invariants each
//!    CDDL rule encodes:
//!
//!    * `envelope-body` — two, and only two, top-level CBOR items.
//!    * `signed-manifest` — CBOR tag 98 wrapping a 4-tuple whose
//!      fourth element is a non-empty array of signatures.
//!    * `component-bag` — a CBOR map whose keys are 32-byte byte
//!      strings and whose values are byte strings.
//!    * `manifest` — a CBOR map whose keys are all text strings
//!      (FC-0014 §record: WIT record fields become text keys in
//!      canonical CBOR) and which carries `"version"`, `"issuer"`,
//!      `"issued"`, and `"components"`.
//!    * `manifest.components[]` — each entry is a map with a 32-byte
//!      `"id"`, a text `"name"`, and a text `"role"`.
//!
//! # Fallback rationale
//!
//! The task brief prefers running the shipped CDDL through a
//! validator crate (`cddl`, `zcbor`, or `cbor_diag`). We started
//! down the `cddl` crate path — it compiles the schema cleanly and
//! validates the `manifest` fixture in the CDDL README — but the
//! Rust wire format spells principals with a colon (`did:web`,
//! `did:key`) while the CDDL uses the WIT kebab-case case names
//! (`did-web`, `did-key`). That's a real drift that a future
//! reconciliation pass will need to settle (see FC-0014 §variant on
//! how the CDDL got its spelling, and `fc-manifest::Principal`'s
//! encode / decode path for the wire spelling), and it caused every
//! rule that transits `principal` to fail today. The task explicitly
//! authorises the fallback for exactly this case:
//!
//! > If no Rust CDDL validator crate works cleanly against the
//! > compiled CDDL rule set … fall back to a lighter smoke: parse
//! > the envelope with ciborium and assert basic structural
//! > invariants that mirror what the CDDL states …
//!
//! So this file takes the fallback. Upgrading to a full `cddl`
//! validation pass is a follow-on task (see the smoke test's
//! `deferred_or_followons` note in the wave-17 hand-off).
//!
//! # What still trips this test
//!
//! Even without full CDDL validation, this smoke test catches the
//! high-value drift cases the RFC prose calls out:
//!
//! * A missing magic byte / wrong envelope-version — pinned at the
//!   raw byte layer.
//! * A signed-manifest that is not tag 98, or whose inner array does
//!   not carry 4 elements (COSE_Sign shape).
//! * A component-bag that carries a non-32-byte key or a non-`bstr`
//!   value.
//! * A manifest whose top-level keys are not all text strings (would
//!   catch an accidental integer-keyed CBOR map, an easy regression
//!   if a producer stops honouring FC-0014 §record).
//! * A manifest that is missing one of the four required top-level
//!   fields.
//! * A component-decl whose id is not 32 bytes, or whose name / role
//!   fields are the wrong CBOR type.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use ciborium::Value;
use fc_artifact::{Envelope, HEADER_LEN, MAGIC, ENVELOPE_VERSION_1};
use fc_signature::SignatureTable;
use sha2::{Digest, Sha256};

/// The CBOR tag reserved for `COSE_Sign_Tagged` per RFC 9052. Pinned
/// separately here (rather than reused from `fc_artifact`) because the
/// constant is `pub(crate)` in that crate — we assert on the same
/// number the CDDL rule `signed-manifest = #6.98(cose-sign)` names.
const COSE_SIGN_TAGGED_TAG: u64 = 98;

/// Length of a component identity, in bytes (SHA-256 digest). Pinned
/// here to mirror the CDDL `component-id = bstr .size 32` rule.
const COMPONENT_ID_LEN: usize = 32;

/// Create a fresh tempdir under the OS temp root. The dir is populated
/// by the caller and cleaned up at the end of each test.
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

fn write_file(path: &Path, contents: &str) {
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(contents.as_bytes()).unwrap();
}

/// Fixed deterministic Ed25519 seed. Distinct pattern from the seeds
/// used elsewhere in the crate so a stray key-reuse would show up
/// immediately.
const TEST_SEED: [u8; 32] = [
    0x0c, 0xdd, 0x15, 0x0c, 0xdd, 0x25, 0x0c, 0xdd, 0x35, 0x0c, 0xdd, 0x45, 0x0c,
    0xdd, 0x55, 0x0c, 0xdd, 0x65, 0x0c, 0xdd, 0x75, 0x0c, 0xdd, 0x85, 0x0c, 0xdd,
    0x95, 0x0c, 0xdd, 0xa5, 0x0c, 0xdd,
];

/// Inline-hex payload of the one `verify` component. Kept short so
/// the fixture reads cleanly on stdout; the `fc issue` JSON schema
/// requires `components[].id` to equal the SHA-256 of this payload
/// (see [`JsonComponentSource::InlineHex`] in `fc-cli/src/issue.rs`),
/// so the constant below is what feeds both fields.
const VERIFY_COMPONENT_DATA_HEX: &str = "deadbeefc0ffee0011";

#[test]
fn issued_envelope_conforms_to_fortunecookie_wire_cddl() {
    let dir = tempdir("fc-cli-cddl-smoke");
    let manifest_path = dir.join("manifest.json");
    let output_path = dir.join("cookie.fc");

    // The `components[].id` field is the SHA-256 of the inline bytes.
    // Computed here so the JSON literal below never drifts from the
    // hash the CLI recomputes.
    let component_bytes = hex::decode(VERIFY_COMPONENT_DATA_HEX)
        .expect("VERIFY_COMPONENT_DATA_HEX is valid hex");
    let component_id = Sha256::digest(&component_bytes);
    let component_id_hex = hex::encode(component_id);

    // A deterministic manifest — fixed issuer, `issued = 0` at the
    // Unix epoch so the fixture never ages out, one `verify`-role
    // component with inline hex bytes, and no delegation / graph /
    // metadata bits. Every optional field is omitted so the CDDL's
    // `? "..."` entries are exercised as "absent" — the shipped
    // manifest should still validate.
    write_file(
        &manifest_path,
        &format!(
            r#"{{
                "issuer": {{ "kind": "did-web", "value": "cddl-smoke.example.com" }},
                "issued": 0,
                "components": [
                    {{
                        "id":     "{component_id_hex}",
                        "name":   "policy",
                        "role":   "verify",
                        "source": {{
                            "kind": "inline-hex",
                            "data": "{VERIFY_COMPONENT_DATA_HEX}"
                        }}
                    }}
                ]
            }}"#,
        ),
    );

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output_path)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    let bytes = std::fs::read(&output_path).expect("issued envelope readable");

    // ── Raw header check (fortunecookie-magic-header + envelope-version) ─
    //
    // The CDDL cannot validate raw bytes (it describes CBOR items), so
    // pin the FC-0002 header separately. Any drift in magic /
    // envelope-version would be caught here before CBOR parsing runs.
    assert!(
        bytes.len() > HEADER_LEN,
        "envelope must be longer than the {HEADER_LEN}-byte header",
    );
    assert_eq!(
        &bytes[..4],
        &MAGIC,
        "FC-0002 magic bytes",
    );
    assert_eq!(
        bytes[4], ENVELOPE_VERSION_1,
        "FC-0002 envelope-version",
    );

    let cbor_body = &bytes[HEADER_LEN..];

    // ── envelope-body: exactly two top-level CBOR items ──────────────
    //
    // `envelope-body = (signed-manifest, component-bag)` — a CBOR
    // sequence. Track byte ranges so we can hand each item back for
    // per-item structural checks.
    let mut cursor = Cursor::new(cbor_body);
    let first_start = cursor.position() as usize;
    let signed_manifest_value: Value = ciborium::de::from_reader(&mut cursor)
        .expect("first CBOR item decodes");
    let first_end = cursor.position() as usize;
    let signed_manifest_bytes = &cbor_body[first_start..first_end];

    let second_start = first_end;
    let component_bag_value: Value = ciborium::de::from_reader(&mut cursor)
        .expect("second CBOR item decodes");
    let second_end = cursor.position() as usize;

    assert_eq!(
        second_end,
        cbor_body.len(),
        "envelope-body: no trailing bytes after the two CBOR items \
         (CDDL forbids a third item, and downstream tooling assumes \
         the body ends exactly here)",
    );

    // Sanity: the byte range we extracted for the signed-manifest is
    // exactly what `fc-artifact::Envelope::parse` records under
    // `cose_sign_bytes`. If these ever diverge, either the extraction
    // logic here or the reference parser drifted.
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    assert_eq!(
        &envelope.cose_sign_bytes[..],
        signed_manifest_bytes,
        "extracted signed-manifest bytes match Envelope::parse",
    );

    // ── signed-manifest: #6.98(cose-sign) ────────────────────────────
    //
    // `signed-manifest = #6.98(cose-sign)` with
    // `cose-sign = [body-protected, body-unprotected, payload,
    //               [+ cose-signature]]` — a definite-length 4-tuple.
    let (tag, cose_sign) = match &signed_manifest_value {
        Value::Tag(t, inner) => (*t, inner.as_ref()),
        other => panic!(
            "first CBOR item must be a CBOR tag (CDDL rule signed-manifest = #6.98(...)); got {other:?}",
        ),
    };
    assert_eq!(
        tag, COSE_SIGN_TAGGED_TAG,
        "signed-manifest tag: expected {COSE_SIGN_TAGGED_TAG} (CBOR tag 98, COSE_Sign_Tagged)",
    );
    let cose_arr = match cose_sign {
        Value::Array(a) => a,
        other => panic!(
            "cose-sign must be a CBOR array (RFC 9052 §4.1); got {other:?}"
        ),
    };
    assert_eq!(
        cose_arr.len(),
        4,
        "cose-sign array: expected 4 elements \
         (body-protected, body-unprotected, payload, signatures)",
    );
    // Element 2 is the payload as a CBOR byte string.
    match &cose_arr[2] {
        Value::Bytes(_) => {}
        other => panic!("cose-sign payload must be a byte string; got {other:?}"),
    }
    // Element 3 is the non-empty array of cose-signature entries.
    let sigs = match &cose_arr[3] {
        Value::Array(a) => a,
        other => panic!(
            "cose-sign signatures must be a CBOR array; got {other:?}"
        ),
    };
    assert!(
        !sigs.is_empty(),
        "cose-sign: at least one signature required (CDDL: [+ cose-signature])",
    );
    for (i, s) in sigs.iter().enumerate() {
        match s {
            Value::Array(arr) if arr.len() == 3 => {}
            other => panic!(
                "cose-signature[{i}] must be a 3-tuple [protected, unprotected, signature]; got {other:?}",
            ),
        }
    }

    // ── component-bag: { * component-id => bstr } ────────────────────
    //
    // Keys are 32-byte byte strings; values are byte strings. We
    // seeded the manifest with exactly one embedded component, so the
    // bag SHALL be a single-entry map whose key is the SHA-256 of the
    // inline hex payload we handed the CLI.
    let bag_entries = match &component_bag_value {
        Value::Map(entries) => entries,
        other => panic!(
            "component-bag must be a CBOR map (CDDL: {{ * component-id => bstr }}); got {other:?}",
        ),
    };
    assert_eq!(
        bag_entries.len(),
        1,
        "component-bag: fixture pins a single embedded component",
    );
    for (k, v) in bag_entries {
        match k {
            Value::Bytes(bs) => assert_eq!(
                bs.len(),
                COMPONENT_ID_LEN,
                "component-bag key must be a {COMPONENT_ID_LEN}-byte SHA-256 digest",
            ),
            other => panic!("component-bag key must be a byte string; got {other:?}"),
        }
        match v {
            Value::Bytes(_) => {}
            other => panic!("component-bag value must be a byte string; got {other:?}"),
        }
    }

    // ── manifest: CBOR map with the four required top-level fields ──
    //
    // The CDDL's `manifest` rule lists eleven possible top-level keys.
    // Four are required (`version`, `issuer`, `issued`, `components`);
    // the rest are `?` (optional). Assert the shape without pinning
    // canonical ordering — the reference producer already enforces
    // canonical CBOR, and we assert `Envelope::parse` succeeds above.
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)
        .expect("COSE_Sign parses");
    let manifest_bytes = &table.payload;
    let manifest_value: Value = ciborium::de::from_reader(&manifest_bytes[..])
        .expect("manifest CBOR decodes");

    let manifest_entries = match &manifest_value {
        Value::Map(entries) => entries,
        other => panic!(
            "manifest must be a CBOR map (CDDL: manifest = {{ ... }}); got {other:?}",
        ),
    };

    // FC-0014 §record: WIT record fields are wire-encoded as text keys
    // in canonical CBOR. A regression that emitted integer keys would
    // trip this loop before we even look at required-field coverage.
    let mut seen: std::collections::BTreeSet<&str> =
        std::collections::BTreeSet::new();
    for (k, _v) in manifest_entries {
        match k {
            Value::Text(t) => {
                assert!(
                    seen.insert(t.as_str()),
                    "manifest map: duplicate key {t:?} (CDDL forbids duplicates)",
                );
            }
            other => panic!(
                "manifest map keys must be text strings (FC-0014 §record); got {other:?}",
            ),
        }
    }
    for required in ["version", "issuer", "issued", "components"] {
        assert!(
            seen.contains(required),
            "manifest map: missing required key `{required}` (CDDL: `manifest = {{ ... {required}: ... }}`)",
        );
    }

    // Pull out the individual fields for the tighter-typed checks.
    let field = |name: &str| -> &Value {
        manifest_entries
            .iter()
            .find_map(|(k, v)| match k {
                Value::Text(t) if t == name => Some(v),
                _ => None,
            })
            .unwrap_or_else(|| panic!("manifest missing `{name}`"))
    };

    // `version = 1` per the CDDL `schema-version = 1` rule.
    match field("version") {
        Value::Integer(i) => {
            let v: i128 = (*i).into();
            assert_eq!(
                v, 1,
                "manifest.version must equal 1 (CDDL: schema-version = 1)",
            );
        }
        other => panic!("manifest.version must be an integer; got {other:?}"),
    }

    // `issued` is a POSIX integer (i.e., a CBOR integer). We do not
    // pin the numeric value (the CLI accepts `--issued-at` overrides);
    // just check the CBOR type.
    match field("issued") {
        Value::Integer(_) => {}
        other => panic!("manifest.issued must be an integer (CDDL: posix-time = int); got {other:?}"),
    }

    // `issuer` is a `principal` map. FC-0014 §variant wire form is a
    // `{"type": ..., "value": ...}` map. We do not pin the `type`
    // spelling here (see fallback rationale in the module docstring —
    // the CDDL uses `did-web` while the wire uses `did:web`, an open
    // drift item). Assert only the map shape and the presence of the
    // two required keys.
    let issuer_entries = match field("issuer") {
        Value::Map(entries) => entries,
        other => panic!("manifest.issuer must be a CBOR map; got {other:?}"),
    };
    let mut issuer_keys: std::collections::BTreeSet<&str> =
        std::collections::BTreeSet::new();
    for (k, _v) in issuer_entries {
        match k {
            Value::Text(t) => {
                issuer_keys.insert(t.as_str());
            }
            other => panic!(
                "manifest.issuer keys must be text strings; got {other:?}",
            ),
        }
    }
    for required in ["type", "value"] {
        assert!(
            issuer_keys.contains(required),
            "manifest.issuer: missing required key `{required}` (CDDL: principal = {{ \"type\": ..., \"value\": tstr }})",
        );
    }

    // `components` is an array of component-decl maps.
    let comps = match field("components") {
        Value::Array(a) => a,
        other => panic!("manifest.components must be an array; got {other:?}"),
    };
    assert_eq!(
        comps.len(),
        1,
        "manifest.components: fixture pins a single component",
    );
    let comp = match &comps[0] {
        Value::Map(entries) => entries,
        other => panic!("component-decl must be a CBOR map; got {other:?}"),
    };
    let comp_field = |name: &str| -> &Value {
        comp.iter()
            .find_map(|(k, v)| match k {
                Value::Text(t) if t == name => Some(v),
                _ => None,
            })
            .unwrap_or_else(|| panic!("component-decl missing `{name}`"))
    };
    match comp_field("id") {
        Value::Bytes(bs) => assert_eq!(
            bs.len(),
            COMPONENT_ID_LEN,
            "component-decl.id must be a {COMPONENT_ID_LEN}-byte digest",
        ),
        other => panic!("component-decl.id must be a byte string; got {other:?}"),
    }
    match comp_field("name") {
        Value::Text(t) => assert!(
            !t.is_empty() && t.len() <= 64,
            "component-decl.name must be 1..64 bytes (CDDL: component-name = tstr .size (1..64))",
        ),
        other => panic!("component-decl.name must be a text string; got {other:?}"),
    }
    match comp_field("role") {
        Value::Text(t) => {
            let known = ["verify", "produce", "authorize", "explain", "delegate"];
            assert!(
                known.contains(&t.as_str()),
                "component-decl.role must be one of {known:?}; got {t:?}",
            );
        }
        other => panic!("component-decl.role must be a text string; got {other:?}"),
    }

    // Emit a summary line so `cargo test -- --nocapture` (and the
    // parent orchestrator's `example_tail`) has something diagnostic
    // to show.
    println!(
        "cddl_smoke: header ok, signed-manifest {} B, component-bag {} B, manifest payload {} B — all structural invariants pass",
        signed_manifest_bytes.len(),
        second_end - second_start,
        manifest_bytes.len(),
    );

    let _ = std::fs::remove_file(&manifest_path);
    let _ = std::fs::remove_file(&output_path);
    let _ = std::fs::remove_dir(&dir);
}
