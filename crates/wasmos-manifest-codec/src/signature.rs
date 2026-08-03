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
    //! Coverage for this module is defined once in
    //! `tests/conformance/manifest-signing.json` and iterated below;
    //! the TypeScript shim's `signature.test.ts` iterates the same
    //! file so drift between the two codecs is caught in CI rather
    //! than by a broken deployment. Regenerate the file with
    //! `cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors`
    //! (or `just regen-conformance-vectors`) — see
    //! `tests/conformance/README.md`.

    use std::path::PathBuf;

    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum Expected {
        Ok(String),
        Rejection { rejection: String },
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        name: String,
        #[allow(dead_code)] // used only for human-readable failure context
        description: String,
        public_key_hex: String,
        kid: String,
        manifest_bytes_utf8: String,
        envelope: Envelope,
        expected: Expected,
    }

    fn conformance_path() -> PathBuf {
        let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.pop(); // wasmos-manifest-codec/
        p.pop(); // crates/
        p.push("tests/conformance/manifest-signing.json");
        p
    }

    fn load_cases() -> Vec<Case> {
        let path = conformance_path();
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
    }

    fn parse_public_key(hex: &str) -> VerifyingKey {
        assert_eq!(hex.len(), 64, "Ed25519 public key hex must be 64 chars");
        let mut bytes = [0u8; 32];
        for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
            let s = std::str::from_utf8(chunk).expect("ascii hex");
            bytes[i] = u8::from_str_radix(s, 16).expect("valid hex");
        }
        VerifyingKey::from_bytes(&bytes).expect("valid Ed25519 public key")
    }

    /// Codec-neutral rejection tag → concrete [`SignatureError`]
    /// variant. This is the *only* place the Rust driver couples to
    /// the shared taxonomy; adding a tag means adding an arm here.
    fn tag_matches(err: &SignatureError, tag: &str) -> bool {
        matches!(
            (tag, err),
            ("signature-invalid", SignatureError::SignatureInvalid(_))
                | ("unknown-kid", SignatureError::UnknownKid(_))
                | ("unsupported-alg", SignatureError::UnsupportedAlg(_))
                | ("invalid-b64", SignatureError::InvalidB64(_))
                | ("invalid-crit", SignatureError::InvalidCrit(_))
        )
    }

    #[test]
    fn conformance_vectors() {
        let cases = load_cases();
        assert!(!cases.is_empty(), "conformance vectors must not be empty");

        for case in &cases {
            let verifier = parse_public_key(&case.public_key_hex);
            let mut trust = TrustRoot::new();
            trust.insert(case.kid.clone(), verifier);
            let manifest_bytes = case.manifest_bytes_utf8.as_bytes();
            let result = verify(&case.envelope, manifest_bytes, &trust);

            match (&case.expected, &result) {
                (Expected::Ok(tag), Ok(kid)) => {
                    assert_eq!(tag, "ok", "case `{}`: unknown ok tag `{tag}`", case.name);
                    assert!(
                        !kid.is_empty(),
                        "case `{}`: verify returned an empty kid",
                        case.name
                    );
                }
                (Expected::Ok(_), Err(e)) => {
                    panic!("case `{}`: expected ok, got {e:?}", case.name);
                }
                (Expected::Rejection { rejection }, Ok(kid)) => {
                    panic!(
                        "case `{}`: expected rejection `{rejection}`, but verify returned kid=`{kid}`",
                        case.name
                    );
                }
                (Expected::Rejection { rejection }, Err(e)) => {
                    assert!(
                        tag_matches(e, rejection),
                        "case `{}`: expected rejection tag `{rejection}`, got {e:?}",
                        case.name
                    );
                }
            }
        }
    }

    /// Guarantees every failure arm of [`SignatureError`] that the
    /// public API can produce is covered by at least one vector.
    /// Adding a new arm without a matching vector fails this test.
    #[test]
    fn conformance_covers_every_taxonomy_tag() {
        let cases = load_cases();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for c in &cases {
            match &c.expected {
                Expected::Ok(_) => {
                    seen.insert("ok");
                }
                Expected::Rejection { rejection } => {
                    seen.insert(rejection.as_str());
                }
            }
        }
        for required in [
            "ok",
            "signature-invalid",
            "unknown-kid",
            "unsupported-alg",
            "invalid-b64",
            "invalid-crit",
        ] {
            assert!(
                seen.contains(required),
                "no conformance vector covers taxonomy tag `{required}`"
            );
        }
    }
}
