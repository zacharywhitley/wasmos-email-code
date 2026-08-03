//! `gen-conformance-vectors` — regenerates
//! `tests/conformance/manifest-signing.json`, the single shared source
//! of truth both `wasmos-manifest-codec::signature::tests` (Rust) and
//! `packages/wasmos-shim/src/signature.test.ts` (TypeScript) verify
//! against.
//!
//! Every case mirrors an existing Rust `signature::tests` case one for
//! one; the taxonomy tag on rejections is a codec-neutral label the
//! two driver tests then map to their host-specific error variants.
//!
//! Determinism: Ed25519 signatures are deterministic given the private
//! key, so pinning the seed `[42u8; 32]` pins every byte in the file.
//! Re-running this binary MUST produce byte-identical output; any
//! diff means either the codec or the pinned inputs changed, and the
//! commit should say so.
//!
//! Usage:
//!
//! ```text
//! cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors
//! ```
//!
//! (Also wired as `just regen-conformance-vectors`.)

use std::fs;
use std::path::PathBuf;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::Serialize;

use wasmos_manifest_codec::signature::{sign, Envelope};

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

#[derive(Serialize)]
#[serde(untagged)]
enum Expected {
    Ok(&'static str),
    Rejection { rejection: &'static str },
}

/// One vector on wire. Field order here is the field order in the
/// pretty-printed JSON, so declare them in the order humans read them.
#[derive(Serialize)]
struct Case {
    name: &'static str,
    description: &'static str,
    #[serde(rename = "publicKeyHex")]
    public_key_hex: String,
    kid: &'static str,
    #[serde(rename = "manifestBytesUtf8")]
    manifest_bytes_utf8: &'static str,
    envelope: Envelope,
    expected: Expected,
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

fn main() {
    let signer = SigningKey::from_bytes(&SEED);
    let verifier: VerifyingKey = signer.verifying_key();
    let public_key_hex = hex_encode(verifier.as_bytes());
    let manifest_bytes = MANIFEST_JSON.as_bytes();

    // Case 1: signed round-trip.
    let ok_envelope = sign(manifest_bytes, &signer, KID_PRIMARY);

    // Case 2: tamper — envelope covers MANIFEST_JSON but the file
    // ships TAMPERED_MANIFEST_JSON alongside it. Same envelope bytes
    // as case 1; the driver just supplies the tampered manifest.
    let tamper_envelope = ok_envelope.clone();

    // Case 3: unknown kid — sign under a kid that isn't in the trust
    // root the driver builds (`primary` is the only entry).
    let unknown_kid_envelope = sign(manifest_bytes, &signer, "orphan");

    // Cases 4-6: header-shape rejections. Signature bytes are stubbed
    // to zeros — the codec fails the header check before touching them.
    let wrong_alg_envelope =
        hand_envelope(r#"{"alg":"HS256","kid":"primary","b64":false,"crit":["b64"]}"#);
    let b64_true_envelope =
        hand_envelope(r#"{"alg":"EdDSA","kid":"primary","b64":true,"crit":["b64"]}"#);
    let missing_b64_crit_envelope =
        hand_envelope(r#"{"alg":"EdDSA","kid":"primary","b64":false,"crit":[]}"#);

    let cases = vec![
        Case {
            name: "sign-then-verify-roundtrip",
            description:
                "Envelope produced by sign() over MANIFEST verifies against the same MANIFEST under kid=primary.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: ok_envelope,
            expected: Expected::Ok("ok"),
        },
        Case {
            name: "tamper-detected",
            description:
                "Envelope covers the original manifest; the file ships a byte-different manifest — signature MUST NOT verify.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: TAMPERED_MANIFEST_JSON,
            envelope: tamper_envelope,
            expected: Expected::Rejection { rejection: "signature-invalid" },
        },
        Case {
            name: "unknown-kid-rejected",
            description:
                "Envelope's kid `orphan` is not in the trust root (only `primary` is).",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: unknown_kid_envelope,
            expected: Expected::Rejection { rejection: "unknown-kid" },
        },
        Case {
            name: "wrong-alg-rejected",
            description: "Header declares alg=HS256; D2 accepts only EdDSA.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: wrong_alg_envelope,
            expected: Expected::Rejection { rejection: "unsupported-alg" },
        },
        Case {
            name: "b64-true-rejected",
            description:
                "Header sets b64:true; RFC 7797 unencoded-payload profile requires b64:false.",
            public_key_hex: public_key_hex.clone(),
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: b64_true_envelope,
            expected: Expected::Rejection { rejection: "invalid-b64" },
        },
        Case {
            name: "missing-b64-in-crit-rejected",
            description:
                "Header sets b64:false but omits `b64` from crit; RFC 7797 §3 requires it critical.",
            public_key_hex,
            kid: KID_PRIMARY,
            manifest_bytes_utf8: MANIFEST_JSON,
            envelope: missing_b64_crit_envelope,
            expected: Expected::Rejection { rejection: "invalid-crit" },
        },
    ];

    // Resolve `tests/conformance/manifest-signing.json` relative to
    // the workspace root. CARGO_MANIFEST_DIR points at
    // `crates/wasmos-manifest-codec/` at compile time, so pop two
    // components to reach the workspace root.
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    out.pop(); // wasmos-manifest-codec/
    out.pop(); // crates/
    out.push("tests/conformance/manifest-signing.json");
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).expect("create tests/conformance/");
    }

    let mut serialized = serde_json::to_string_pretty(&cases).expect("cases serialize as JSON");
    serialized.push('\n');
    fs::write(&out, serialized).expect("write vectors file");
    eprintln!("wrote {}", out.display());
}
