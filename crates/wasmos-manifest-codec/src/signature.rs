//! D2 signature envelope over `wasmos:manifest` deployment
//! manifests.
//!
//! Format: RFC 7797 detached JWS with unencoded payload, RFC 8037
//! EdDSA (Ed25519) as the signing algorithm.
//!
//! The signer computes:
//!
//! ```text
//! protected_b64u = base64url(json({
//!     "alg":  "EdDSA",
//!     "kid":  "<key id>",
//!     "b64":  false,
//!     "crit": ["b64"],
//! }))
//! signing_input  = protected_b64u.as_bytes() || b"." || manifest_bytes
//! signature      = Ed25519(private_key, signing_input)
//!
//! envelope_json  = {
//!     "protected": protected_b64u,
//!     "signature": base64url(signature),
//! }
//! ```
//!
//! Served alongside the manifest as `wasmos.manifest.json.sig` per
//! design §10.2. The verifier fetches both, reconstructs
//! `signing_input`, looks up the `kid`'s public key in the trust
//! root, and runs Ed25519 verify.
//!
//! Chosen properties:
//!
//! - **Detached payload.** The manifest ships as ordinary JSON —
//!   readable, `jq`-able, unaltered by the signing step. The
//!   envelope is a separate resource.
//! - **Unencoded payload (b64:false).** Avoids double-encoding a
//!   large JSON blob. `crit:["b64"]` per RFC 7797 §3 marks the
//!   `b64` header critical so a compliant verifier that does not
//!   understand it fails closed.
//! - **Ed25519 only for D2.** Small keys and signatures; native in
//!   modern SubtleCrypto (Node ≥ 18.17, Chrome ≥ 133, Safari ≥
//!   17, Firefox ≥ 129). Additional algorithms land as the
//!   ecosystem calls for them; the trust-root format is
//!   algorithm-parametric.

use std::collections::HashMap;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signature, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The protected header, decoded from `envelope.protected`.
///
/// `b64` MUST be `false` and `crit` MUST contain `"b64"` per
/// RFC 7797. Verifiers reject envelopes that violate this.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ProtectedHeader {
    alg: String,
    kid: String,
    #[serde(default = "default_b64")]
    b64: bool,
    #[serde(default)]
    crit: Vec<String>,
}

const fn default_b64() -> bool {
    true
}

/// On-wire envelope. Two base64url-encoded fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Envelope {
    /// base64url-encoded [`ProtectedHeader`] JSON.
    pub protected: String,
    /// base64url-encoded raw Ed25519 signature (64 bytes).
    pub signature: String,
}

/// Ed25519 public keys the verifier will accept, indexed by key id.
///
/// Populated at build time or fetched from a trusted source (OS
/// keychain, TPM, Citadel-managed store per ADR-0006 §17). A
/// verifier with an empty trust root rejects every envelope; there
/// is no implicit "trust on first use."
#[derive(Debug, Clone, Default)]
pub struct TrustRoot {
    keys: HashMap<String, VerifyingKey>,
}

impl TrustRoot {
    #[must_use]
    pub fn new() -> Self {
        Self {
            keys: HashMap::new(),
        }
    }

    /// Register a verifying key under `kid`. Later inserts under
    /// the same `kid` replace the earlier entry (key rotation).
    pub fn insert(&mut self, kid: impl Into<String>, key: VerifyingKey) {
        self.keys.insert(kid.into(), key);
    }

    #[must_use]
    pub fn get(&self, kid: &str) -> Option<&VerifyingKey> {
        self.keys.get(kid)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// Every failure mode `verify` can return.
#[derive(Debug, Error)]
pub enum SignatureError {
    #[error("envelope JSON parse failed: {0}")]
    EnvelopeJson(#[from] serde_json::Error),

    #[error("protected header base64url decode failed: {0}")]
    ProtectedB64(String),

    #[error("protected header JSON parse failed: {0}")]
    ProtectedJson(String),

    #[error("unsupported alg `{0}`; only `EdDSA` supported at D2")]
    UnsupportedAlg(String),

    #[error("protected header MUST set `b64:false` (RFC 7797); got {0}")]
    InvalidB64(bool),

    #[error("protected header MUST include `\"b64\"` in `crit` (RFC 7797); got {0:?}")]
    InvalidCrit(Vec<String>),

    #[error("unknown key id `{0}` — not in trust root")]
    UnknownKid(String),

    #[error("signature base64url decode failed: {0}")]
    SignatureB64(String),

    #[error("signature length {0} bytes, Ed25519 expects 64")]
    SignatureLen(usize),

    #[error("signature does not verify against public key for kid `{0}`")]
    SignatureInvalid(String),
}

/// Verify `envelope` was produced by the private key matching some
/// `kid` in `trust_root` over `manifest_bytes`. On success returns
/// the `kid` the signature verified against (the caller may want
/// to record which key signed the deployment).
///
/// # Errors
///
/// Any [`SignatureError`]. A verifier MUST NOT treat any error as
/// a "warning, continue" — every failure is fatal for the manifest.
pub fn verify(
    envelope: &Envelope,
    manifest_bytes: &[u8],
    trust_root: &TrustRoot,
) -> Result<String, SignatureError> {
    let header_bytes = URL_SAFE_NO_PAD
        .decode(envelope.protected.as_bytes())
        .map_err(|e| SignatureError::ProtectedB64(e.to_string()))?;
    let header: ProtectedHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| SignatureError::ProtectedJson(e.to_string()))?;

    if header.alg != "EdDSA" {
        return Err(SignatureError::UnsupportedAlg(header.alg));
    }
    if header.b64 {
        return Err(SignatureError::InvalidB64(header.b64));
    }
    if !header.crit.iter().any(|s| s == "b64") {
        return Err(SignatureError::InvalidCrit(header.crit));
    }

    let key = trust_root
        .get(&header.kid)
        .ok_or_else(|| SignatureError::UnknownKid(header.kid.clone()))?;

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(envelope.signature.as_bytes())
        .map_err(|e| SignatureError::SignatureB64(e.to_string()))?;
    let sig = Signature::from_slice(&sig_bytes)
        .map_err(|_| SignatureError::SignatureLen(sig_bytes.len()))?;

    // RFC 7797 signing input for unencoded payload:
    //     ASCII(protected_b64u) || 0x2E || payload_bytes
    let mut signing_input = Vec::with_capacity(envelope.protected.len() + 1 + manifest_bytes.len());
    signing_input.extend_from_slice(envelope.protected.as_bytes());
    signing_input.push(b'.');
    signing_input.extend_from_slice(manifest_bytes);

    key.verify(&signing_input, &sig)
        .map_err(|_| SignatureError::SignatureInvalid(header.kid.clone()))?;

    Ok(header.kid)
}

/// Produce an envelope for `manifest_bytes` using `signer` under
/// `kid`. Convenience for tests, tooling, and any caller that
/// needs to sign a manifest (build scripts, deployment CI).
///
/// # Panics
///
/// Panics only if serde_json fails to serialize a fixed-shape
/// header, which cannot happen for this input.
#[must_use]
pub fn sign(manifest_bytes: &[u8], signer: &SigningKey, kid: &str) -> Envelope {
    use ed25519_dalek::Signer as _;
    let header = ProtectedHeader {
        alg: "EdDSA".to_string(),
        kid: kid.to_string(),
        b64: false,
        crit: vec!["b64".to_string()],
    };
    let header_json = serde_json::to_vec(&header).expect("header serializes");
    let protected = URL_SAFE_NO_PAD.encode(&header_json);

    let mut signing_input = Vec::with_capacity(protected.len() + 1 + manifest_bytes.len());
    signing_input.extend_from_slice(protected.as_bytes());
    signing_input.push(b'.');
    signing_input.extend_from_slice(manifest_bytes);

    let sig: Signature = signer.sign(&signing_input);
    Envelope {
        protected,
        signature: URL_SAFE_NO_PAD.encode(sig.to_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_signer() -> (SigningKey, VerifyingKey) {
        // Fixed 32-byte seed keeps the test deterministic and avoids
        // pulling `rand` as a dev-dep.
        let seed = [42u8; 32];
        let signing = SigningKey::from_bytes(&seed);
        let verifying = signing.verifying_key();
        (signing, verifying)
    }

    /// Emits the shared test vector the JS shim's signature module
    /// pins in its doc block. Run with:
    ///
    /// ```text
    /// cargo test -p wasmos-manifest-codec --lib -- \
    ///     --ignored --nocapture emit_js_test_vector
    /// ```
    ///
    /// If either side of the codec changes, regenerate and update
    /// the pinned block in `packages/wasmos-shim/src/signature.ts`.
    #[test]
    #[ignore = "run with --ignored to regenerate the JS-side test vector"]
    fn emit_js_test_vector() {
        use std::fmt::Write as _;
        let (signer, verifier) = test_signer();
        let manifest = br#"{"control-plane":{"digest":"blake3:aa"}}"#;
        let envelope = sign(manifest, &signer, "primary");
        let mut hex_key = String::new();
        for b in verifier.as_bytes() {
            write!(&mut hex_key, "{b:02x}").unwrap();
        }
        eprintln!("=== JS test vector (kid=primary, seed=[42u8;32]) ===");
        eprintln!("PUBLIC_KEY_HEX = {hex_key}");
        eprintln!(
            "MANIFEST_BYTES = {}",
            std::str::from_utf8(manifest).unwrap()
        );
        eprintln!("PROTECTED_B64U = {}", envelope.protected);
        eprintln!("SIGNATURE_B64U = {}", envelope.signature);
    }

    #[test]
    fn sign_then_verify_roundtrip() {
        let (signer, verifier) = test_signer();
        let mut trust = TrustRoot::new();
        trust.insert("primary", verifier);

        let manifest = br#"{"control-plane":{"digest":"blake3:aa"}}"#;
        let envelope = sign(manifest, &signer, "primary");
        let kid = verify(&envelope, manifest, &trust).unwrap();
        assert_eq!(kid, "primary");
    }

    #[test]
    fn tamper_detected() {
        let (signer, verifier) = test_signer();
        let mut trust = TrustRoot::new();
        trust.insert("primary", verifier);

        let manifest = br#"{"control-plane":{"digest":"blake3:aa"}}"#;
        let envelope = sign(manifest, &signer, "primary");

        let tampered = br#"{"control-plane":{"digest":"blake3:bb"}}"#;
        assert!(matches!(
            verify(&envelope, tampered, &trust),
            Err(SignatureError::SignatureInvalid(_))
        ));
    }

    #[test]
    fn unknown_kid_rejected() {
        let (signer, _verifier) = test_signer();
        let trust = TrustRoot::new(); // empty
        let manifest = b"anything";
        let envelope = sign(manifest, &signer, "primary");
        assert!(matches!(
            verify(&envelope, manifest, &trust),
            Err(SignatureError::UnknownKid(k)) if k == "primary"
        ));
    }

    #[test]
    fn wrong_alg_rejected() {
        // Hand-construct an envelope declaring HS256.
        let header = r#"{"alg":"HS256","kid":"x","b64":false,"crit":["b64"]}"#;
        let protected = URL_SAFE_NO_PAD.encode(header);
        let envelope = Envelope {
            protected,
            signature: URL_SAFE_NO_PAD.encode([0u8; 64]),
        };
        let (_, verifier) = test_signer();
        let mut trust = TrustRoot::new();
        trust.insert("x", verifier);
        assert!(matches!(
            verify(&envelope, b"whatever", &trust),
            Err(SignatureError::UnsupportedAlg(a)) if a == "HS256"
        ));
    }

    #[test]
    fn b64_true_rejected() {
        let header = r#"{"alg":"EdDSA","kid":"x","b64":true,"crit":["b64"]}"#;
        let protected = URL_SAFE_NO_PAD.encode(header);
        let envelope = Envelope {
            protected,
            signature: URL_SAFE_NO_PAD.encode([0u8; 64]),
        };
        let (_, verifier) = test_signer();
        let mut trust = TrustRoot::new();
        trust.insert("x", verifier);
        assert!(matches!(
            verify(&envelope, b"whatever", &trust),
            Err(SignatureError::InvalidB64(true))
        ));
    }

    #[test]
    fn missing_b64_in_crit_rejected() {
        let header = r#"{"alg":"EdDSA","kid":"x","b64":false,"crit":[]}"#;
        let protected = URL_SAFE_NO_PAD.encode(header);
        let envelope = Envelope {
            protected,
            signature: URL_SAFE_NO_PAD.encode([0u8; 64]),
        };
        let (_, verifier) = test_signer();
        let mut trust = TrustRoot::new();
        trust.insert("x", verifier);
        assert!(matches!(
            verify(&envelope, b"whatever", &trust),
            Err(SignatureError::InvalidCrit(_))
        ));
    }
}
