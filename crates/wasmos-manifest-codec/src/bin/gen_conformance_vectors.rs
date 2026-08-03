//! `gen-conformance-vectors` — regenerates the JSON files under
//! `tests/conformance/`, the single shared source of truth both the
//! Rust drivers in `wasmos-manifest-codec` / `wasmos-artifact-cache`
//! and the TypeScript drivers in `packages/wasmos-shim` verify
//! against.
//!
//! Four files are emitted:
//!
//! - `manifest-signing.json` — D2 detached-JWS envelope cases.
//! - `manifest-parse.json` — deployment-manifest parse + roundtrip.
//! - `digest-parse.json` — `"<algo>:<hex>"` parse + content verify.
//! - `manifest-walk.json` — `walk_digests()` order + dedup.
//!
//! Every case in every file is mirrored 1:1 across the two codecs;
//! rejections carry a codec-neutral taxonomy tag the driver maps
//! to its host-specific error variant. See `tests/conformance/README.md`.
//!
//! Determinism: Ed25519 signatures are deterministic given the
//! private key, blake3 and sha256 are deterministic given the input,
//! and every input in this file is pinned. Re-running MUST produce
//! byte-identical output; any diff means either a codec or a pinned
//! input changed, and the commit should say so.
//!
//! Usage:
//!
//! ```text
//! cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors
//! ```
//!
//! (Also wired as `just regen-conformance-vectors`.)

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::{STANDARD as B64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::Serialize;
use serde_json::{json, Value};

use wasmos_manifest_codec::signature::{sign, Envelope};
use wasmos_manifest_codec::types::{
    Capability, ComponentRef, CompositionStep, DeploymentManifest, PlugStep, Preopen, WorkloadRef,
};

// ---------------------------------------------------------------------------
// Shared helpers.
// ---------------------------------------------------------------------------

const SEED: [u8; 32] = [42u8; 32];
const KID_PRIMARY: &str = "primary";
const MANIFEST_JSON: &str = r#"{"control-plane":{"digest":"blake3:aa"}}"#;
const TAMPERED_MANIFEST_JSON: &str = r#"{"control-plane":{"digest":"blake3:bb"}}"#;

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").expect("write to String");
    }
    out
}

fn sha256_hex(content: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    h.update(content);
    hex_encode(&h.finalize())
}

fn blake3_hex(content: &[u8]) -> String {
    hex_encode(blake3::hash(content).as_bytes())
}

// ---------------------------------------------------------------------------
// `manifest-signing.json` — unchanged from the pre-existing scope; cases
// moved into a builder so the entry-point can emit multiple files.
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(untagged)]
enum SigningExpected {
    Ok(&'static str),
    Rejection { rejection: &'static str },
}

/// One vector on wire. Field order here is the field order in the
/// pretty-printed JSON, so declare them in the order humans read them.
#[derive(Serialize)]
struct SigningCase {
    name: &'static str,
    description: &'static str,
    #[serde(rename = "publicKeyHex")]
    public_key_hex: String,
    kid: &'static str,
    #[serde(rename = "manifestBytesUtf8")]
    manifest_bytes_utf8: &'static str,
    envelope: Envelope,
    expected: SigningExpected,
}

/// Hand-construct a raw envelope whose header the codec must reject
/// before it reaches the signature-verify step. Signature bytes are
/// zero-filled — they never get inspected on the failure path.
fn hand_envelope(header_json: &str) -> Envelope {
    let protected = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    Envelope {
        protected,
        signature: URL_SAFE_NO_PAD.encode([0u8; 64]),
    }
}

fn build_signing_cases() -> Vec<SigningCase> {
    let signer = SigningKey::from_bytes(&SEED);
    let verifier: VerifyingKey = signer.verifying_key();
    let public_key_hex = hex_encode(verifier.as_bytes());
    let manifest_bytes = MANIFEST_JSON.as_bytes();

    let ok_envelope = sign(manifest_bytes, &signer, KID_PRIMARY);
    let tamper_envelope = ok_envelope.clone();
    let unknown_kid_envelope = sign(manifest_bytes, &signer, "orphan");
    let wrong_alg_envelope =
        hand_envelope(r#"{"alg":"HS256","kid":"primary","b64":false,"crit":["b64"]}"#);
    let b64_true_envelope =
        hand_envelope(r#"{"alg":"EdDSA","kid":"primary","b64":true,"crit":["b64"]}"#);
    let missing_b64_crit_envelope =
        hand_envelope(r#"{"alg":"EdDSA","kid":"primary","b64":false,"crit":[]}"#);

    vec![
        SigningCase {
            name: "sign-then-verify-roundtrip",
            description:
                "Envelope produced by sign() over MANIFEST verifies against the same MANIFEST under kid=primary.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: ok_envelope,
            expected: SigningExpected::Ok("ok"),
        },
        SigningCase {
            name: "tamper-detected",
            description:
                "Envelope covers the original manifest; the file ships a byte-different manifest — signature MUST NOT verify.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: TAMPERED_MANIFEST_JSON,
            envelope: tamper_envelope,
            expected: SigningExpected::Rejection { rejection: "signature-invalid" },
        },
        SigningCase {
            name: "unknown-kid-rejected",
            description:
                "Envelope's kid `orphan` is not in the trust root (only `primary` is).",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: unknown_kid_envelope,
            expected: SigningExpected::Rejection { rejection: "unknown-kid" },
        },
        SigningCase {
            name: "wrong-alg-rejected",
            description: "Header declares alg=HS256; D2 accepts only EdDSA.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: wrong_alg_envelope,
            expected: SigningExpected::Rejection { rejection: "unsupported-alg" },
        },
        SigningCase {
            name: "b64-true-rejected",
            description:
                "Header sets b64:true; RFC 7797 unencoded-payload profile requires b64:false.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: b64_true_envelope,
            expected: SigningExpected::Rejection { rejection: "invalid-b64" },
        },
        SigningCase {
            name: "missing-b64-in-crit-rejected",
            description:
                "Header sets b64:false but omits `b64` from crit; RFC 7797 §3 requires it critical.",
            public_key_hex,
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: missing_b64_crit_envelope,
            expected: SigningExpected::Rejection { rejection: "invalid-crit" },
        },
    ]
}

// ---------------------------------------------------------------------------
// `manifest-parse.json` — deployment-manifest parse + roundtrip.
//
// Both codecs surface parse-shape failures under one tag
// (`configuration-invalid` on the JS shim, `CodecError::Json` on the
// Rust codec). A single taxonomy tag is enough; the case name says
// which arm the driver exercised.
// ---------------------------------------------------------------------------

const REJECTION_CONFIG_INVALID: &str = "configuration-invalid";

/// Fixed rich manifest used by the `valid_full` parse case *and*
/// several walk cases — one construction site keeps them in sync.
fn full_manifest() -> DeploymentManifest {
    DeploymentManifest {
        control_plane: ComponentRef {
            digest: "blake3:aa".into(),
            name: Some("adapter-wasmtime".into()),
            satisfies: Some("wasmos:runtime/control".into()),
        },
        controller: ComponentRef {
            digest: "blake3:bb".into(),
            name: Some("controller".into()),
            satisfies: None,
        },
        target: ComponentRef {
            digest: "blake3:cc".into(),
            name: Some("app".into()),
            satisfies: None,
        },
        name: Some("demo".into()),
        schema_version: Some("0.1.0".into()),
        components: vec![
            ComponentRef {
                digest: "blake3:dd".into(),
                name: Some("lib-a".into()),
                satisfies: None,
            },
            ComponentRef {
                digest: "blake3:ee".into(),
                name: None,
                satisfies: None,
            },
        ],
        composition: vec![CompositionStep::Plug(PlugStep {
            plug_digest: "blake3:dd".into(),
            socket_digest: "blake3:cc".into(),
            output_digest: "blake3:ff".into(),
        })],
        workloads: vec![WorkloadRef {
            digest: "blake3:11".into(),
            artifact_name: "worker".into(),
            requested_caps: vec![Capability {
                name: "wasi:filesystem".into(),
                scope: Some("/data".into()),
            }],
        }],
        caps_granted: vec![Capability {
            name: "wasi:cli".into(),
            scope: None,
        }],
        preopens: vec![Preopen {
            host_path: "/tmp/blobs".into(),
            guest_path: "/blobs".into(),
        }],
        required_features: vec!["component-model".into()],
        metadata: vec![("env".into(), "prod".into())],
        manifest_digest: Some("blake3:22".into()),
    }
}

fn minimal_manifest() -> DeploymentManifest {
    DeploymentManifest {
        control_plane: ComponentRef {
            digest: "blake3:aa".into(),
            name: None,
            satisfies: None,
        },
        controller: ComponentRef {
            digest: "blake3:bb".into(),
            name: None,
            satisfies: None,
        },
        target: ComponentRef {
            digest: "blake3:cc".into(),
            name: None,
            satisfies: None,
        },
        name: None,
        schema_version: None,
        components: vec![],
        composition: vec![],
        workloads: vec![],
        caps_granted: vec![],
        preopens: vec![],
        required_features: vec![],
        metadata: vec![],
        manifest_digest: None,
    }
}

fn parse_ok(name: &str, description: &str, input: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "input": input,
        "expected": { "parse": "ok", "roundtrip": true },
    })
}

fn parse_reject(name: &str, description: &str, input: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "input": input,
        "expected": { "parse": "reject", "tag": REJECTION_CONFIG_INVALID },
    })
}

fn build_manifest_parse_cases() -> Value {
    let minimal =
        serde_json::to_string(&minimal_manifest()).expect("minimal manifest serializes");
    let full = serde_json::to_string(&full_manifest()).expect("full manifest serializes");
    json!([
        parse_ok(
            "valid_minimal",
            "Just the three required refs; every optional field defaults to empty/None. Both codecs parse without error and the parsed value survives a serialize/re-parse round-trip.",
            &minimal,
        ),
        parse_ok(
            "valid_full",
            "Every field populated (target, control-plane, controller, components, composition, workloads, caps-granted, preopens, required-features, metadata, manifest-digest). Both codecs parse without error and round-trip.",
            &full,
        ),
        parse_reject(
            "missing_control_plane",
            "control-plane is a required field; omitting it must reject.",
            r#"{"controller":{"digest":"blake3:bb"},"target":{"digest":"blake3:cc"}}"#,
        ),
        parse_reject(
            "wrong_type_target",
            "target must be a component-ref object; a bare string is a type mismatch.",
            r#"{"control-plane":{"digest":"blake3:aa"},"controller":{"digest":"blake3:bb"},"target":"not-an-object"}"#,
        ),
        parse_reject(
            "empty_object",
            "`{}` has none of the three required refs.",
            "{}",
        ),
        parse_reject(
            "not_object",
            "Root must be a JSON object; an array is a top-level type mismatch.",
            "[1,2,3]",
        ),
    ])
}

// ---------------------------------------------------------------------------
// `digest-parse.json` — `"<algo>:<hex>"` parse + content verify.
//
// Two arrays keep the two exerciser paths separate:
// - `parse` — string → parse outcome.
// - `verify` — declared digest + base64 content → verify outcome.
//
// Every parse rejection surfaces under one tag on both codecs
// (`invalid-digest`) because `FetchError::InvalidArgument` /
// `ShimError("configuration-invalid")` carries no per-cause structure
// on the wire. Case names still name the arm.
//
// Verify uses base64 for content bytes — natural encoding for
// arbitrary bytes in JSON. Blake3 verify runs on the Rust side only:
// the JS shim documents (`digest.ts`) that a wasm blake3 hasher ships
// later, so blake3 verify cases carry `skipJs: true` and the JS
// driver skips them with a visible reason.
// ---------------------------------------------------------------------------

fn digest_parse_ok(name: &str, description: &str, input: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "input": input,
        "expected": { "parse": "ok" },
    })
}

fn digest_parse_reject(name: &str, description: &str, input: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "input": input,
        "expected": { "parse": "reject", "tag": "invalid-digest" },
    })
}

fn build_digest_parse_cases() -> Value {
    let hex_lower_64 = "aa".repeat(32);
    let hex_upper_64 = "AA".repeat(32);
    let hex_z_64 = "zz".repeat(32);

    let content: &[u8] = b"hello wasmos";
    let content_b64 = B64_STANDARD.encode(content);
    let sha256_of_content = sha256_hex(content);
    let blake3_of_content = blake3_hex(content);

    let parse_cases = json!([
        digest_parse_ok(
            "valid_blake3",
            "Well-formed blake3 digest: `blake3:` + 64 lowercase hex chars.",
            &format!("blake3:{hex_lower_64}"),
        ),
        digest_parse_ok(
            "valid_sha256",
            "Well-formed sha256 digest: `sha256:` + 64 lowercase hex chars.",
            &format!("sha256:{}", "bb".repeat(32)),
        ),
        digest_parse_reject(
            "missing_scheme",
            "No `:` separator — the parser cannot split scheme from hex.",
            "aa",
        ),
        digest_parse_reject(
            "empty_hex",
            "Scheme present but hex portion empty — length check fails.",
            "blake3:",
        ),
        digest_parse_reject(
            "wrong_hex_length",
            "Two hex chars where blake3 requires 64 — length check fails.",
            "blake3:aa",
        ),
        digest_parse_reject(
            "non_hex_chars",
            "Correct length but non-hex characters — hex decode fails.",
            &format!("blake3:{hex_z_64}"),
        ),
        digest_parse_reject(
            "unknown_scheme",
            "`md5` is not in the accepted scheme set (blake3, sha256).",
            &format!("md5:{hex_lower_64}"),
        ),
        digest_parse_ok(
            "uppercase_hex",
            "Both codecs accept uppercase hex: Rust `hex::decode` and JS `Number.parseInt(_, 16)` are case-insensitive. Wire-form normalization to lowercase is a serialization concern, not a parse one.",
            &format!("blake3:{hex_upper_64}"),
        ),
    ]);

    let verify_cases = json!([
        {
            "name": "sha256_verify_ok",
            "description": "Content bytes hash to the declared sha256 digest.",
            "digest": format!("sha256:{sha256_of_content}"),
            "contentBase64": content_b64.clone(),
            "expected": { "verify": "ok" },
            "skipJs": false,
        },
        {
            "name": "sha256_verify_mismatch",
            "description": "Declared digest is well-formed but names a different sha256 hash than the content actually produces.",
            "digest": format!("sha256:{}", "cc".repeat(32)),
            "contentBase64": content_b64.clone(),
            "expected": { "verify": "mismatch" },
            "skipJs": false,
        },
        {
            "name": "blake3_verify_ok",
            "description": "Content bytes hash to the declared blake3 digest. JS shim skips: `digest.ts` documents that a wasm blake3 hasher ships in D2; until then a blake3 verify call throws `configuration-invalid`.",
            "digest": format!("blake3:{blake3_of_content}"),
            "contentBase64": content_b64.clone(),
            "expected": { "verify": "ok" },
            "skipJs": true,
        },
        {
            "name": "blake3_verify_mismatch",
            "description": "Declared blake3 digest is well-formed but names a different hash than the content actually produces. JS skips for the same reason as `blake3_verify_ok`.",
            "digest": format!("blake3:{}", "dd".repeat(32)),
            "contentBase64": content_b64,
            "expected": { "verify": "mismatch" },
            "skipJs": true,
        },
    ]);

    json!({
        "parse": parse_cases,
        "verify": verify_cases,
    })
}

// ---------------------------------------------------------------------------
// `manifest-walk.json` — walk_digests order + dedup.
//
// Each case embeds a parsed manifest (JSON object, not string) and
// the expected fetch-order digest closure. Both codecs feed the
// object through their own `parseManifest` / `parse` first, then
// call `walkDigests` / `walk_digests`.
// ---------------------------------------------------------------------------

fn cref(digest: &str) -> ComponentRef {
    ComponentRef {
        digest: digest.into(),
        name: None,
        satisfies: None,
    }
}

fn wref(digest: &str, name: &str) -> WorkloadRef {
    WorkloadRef {
        digest: digest.into(),
        artifact_name: name.into(),
        requested_caps: vec![],
    }
}

fn empty_body() -> DeploymentManifest {
    minimal_manifest()
}

fn walk_case(name: &str, description: &str, m: &DeploymentManifest, expected: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "manifest": serde_json::to_value(m).expect("manifest serializes"),
        "expected": expected,
    })
}

fn build_manifest_walk_cases() -> Value {
    // empty_extras: just the three required refs.
    let empty = empty_body();

    // with_components: adds two components after the target.
    let mut with_components = empty_body();
    with_components.components = vec![cref("blake3:c1"), cref("blake3:c2")];

    // with_composition: one plug step whose three digests are all new.
    let mut with_composition = empty_body();
    with_composition.composition = vec![CompositionStep::Plug(PlugStep {
        plug_digest: "blake3:plug".into(),
        socket_digest: "blake3:socket".into(),
        output_digest: "blake3:output".into(),
    })];

    // dedup: composition references a digest already listed in
    // `components` and the manifest's own target — appears only once.
    let mut dedup = empty_body();
    dedup.components = vec![cref("blake3:c1")];
    dedup.composition = vec![CompositionStep::Plug(PlugStep {
        plug_digest: "blake3:c1".into(),
        socket_digest: "blake3:cc".into(), // == target
        output_digest: "blake3:out".into(),
    })];

    // full_ordering: everything present. Confirms the documented
    // fetch order at every boundary (control-plane, controller,
    // target, components, composition plug/socket/output, workloads).
    let mut full = empty_body();
    full.components = vec![cref("blake3:c1"), cref("blake3:c2")];
    full.composition = vec![CompositionStep::Plug(PlugStep {
        plug_digest: "blake3:p".into(),
        socket_digest: "blake3:s".into(),
        output_digest: "blake3:o".into(),
    })];
    full.workloads = vec![wref("blake3:w1", "work-a"), wref("blake3:w2", "work-b")];

    json!([
        walk_case(
            "empty_extras",
            "Only the three required refs — closure is exactly control-plane, controller, target.",
            &empty,
            &["blake3:aa", "blake3:bb", "blake3:cc"],
        ),
        walk_case(
            "with_components",
            "Components list appears after target, in the manifest's own order.",
            &with_components,
            &["blake3:aa", "blake3:bb", "blake3:cc", "blake3:c1", "blake3:c2"],
        ),
        walk_case(
            "with_composition",
            "Each plug step contributes plug/socket/output in that order.",
            &with_composition,
            &["blake3:aa", "blake3:bb", "blake3:cc", "blake3:plug", "blake3:socket", "blake3:output"],
        ),
        walk_case(
            "dedup",
            "Composition digests that duplicate earlier entries (target, an existing component) are dropped on second encounter — first-seen wins, later occurrences never appear.",
            &dedup,
            &["blake3:aa", "blake3:bb", "blake3:cc", "blake3:c1", "blake3:out"],
        ),
        walk_case(
            "full_ordering",
            "Everything present. Confirms the documented resolver-fetch order: control-plane, controller, target, components (in manifest order), composition (plug/socket/output per step), workloads.",
            &full,
            &[
                "blake3:aa", "blake3:bb", "blake3:cc",
                "blake3:c1", "blake3:c2",
                "blake3:p", "blake3:s", "blake3:o",
                "blake3:w1", "blake3:w2",
            ],
        ),
    ])
}

// ---------------------------------------------------------------------------
// Emit.
// ---------------------------------------------------------------------------

fn conformance_dir() -> PathBuf {
    // CARGO_MANIFEST_DIR points at `crates/wasmos-manifest-codec/` at
    // compile time. Pop twice to reach the workspace root.
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    out.pop(); // wasmos-manifest-codec/
    out.pop(); // crates/
    out.push("tests/conformance");
    out
}

fn write_pretty(path: &Path, value: &impl Serialize) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tests/conformance/");
    }
    let mut s = serde_json::to_string_pretty(value).expect("serialize vectors");
    s.push('\n');
    fs::write(path, s).expect("write vectors file");
    eprintln!("wrote {}", path.display());
}

fn main() {
    let dir = conformance_dir();
    write_pretty(&dir.join("manifest-signing.json"), &build_signing_cases());
    write_pretty(&dir.join("manifest-parse.json"), &build_manifest_parse_cases());
    write_pretty(&dir.join("digest-parse.json"), &build_digest_parse_cases());
    write_pretty(&dir.join("manifest-walk.json"), &build_manifest_walk_cases());
}
