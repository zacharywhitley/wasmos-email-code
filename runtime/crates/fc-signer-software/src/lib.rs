//! Software-backed [`fc_issuer::Signer`] implementations for the three
//! elliptic-curve algorithms FC-0006 registers at revision 0.1:
//!
//! * [`Ed25519Signer`] — `EdDSA` (Ed25519) via `ed25519-dalek`,
//! * [`Es256Signer`]   — `ES256` (ECDSA on P-256 with SHA-256) via `p256`,
//! * [`Es384Signer`]   — `ES384` (ECDSA on P-384 with SHA-384) via `p384`.
//!
//! Normative references:
//!
//! * FC-0006 §Registered algorithms — the algorithm identifiers this
//!   crate honours on the wire.
//! * RFC 9053 §2.1 — ECDSA COSE signatures are the fixed-width
//!   concatenation `r || s` of the two scalars in big-endian; **no DER
//!   wrapper, no ASN.1 envelope**. This crate produces exactly that
//!   encoding so [`fc_signature::SignatureTable::verify`] accepts it.
//! * RFC 8032 §5.1 — Ed25519 signatures are the 64-byte `R || s`
//!   concatenation.
//!
//! ## Purpose
//!
//! This is the *production* counterpart to `fc-testing`'s `StubSigner`
//! (which returns `SHA-256(Sig_structure)` as the "signature" and can
//! never verify). Downstream services that mint FortuneCookie envelopes
//! for real should reach for one of these signers rather than roll their
//! own crypto glue.
//!
//! Later crates in the `fc-signer-*` family will plug the same
//! [`fc_issuer::Signer`] trait against HSM-, PKCS#11-, TPM-, and
//! KMS-hosted keys. This crate is **software only**: keys live in
//! process memory, and the RNG is [`rand::rngs::OsRng`].
//!
//! ## Raw signature encoding
//!
//! `fc-issuer` invokes [`fc_issuer::Signer::sign`] with the canonical
//! CBOR encoding of the RFC 9052 §4.4 `Sig_structure` as `message`. The
//! COSE algorithm registration (RFC 9053) already specifies which hash
//! the signature uses internally, so implementations MUST NOT re-hash
//! or re-frame `message`.
//!
//! The `Vec<u8>` returned by [`fc_issuer::Signer::sign`] is written
//! verbatim into the `COSE_Signature.signature` field. FC-0006 relies
//! on `coset`'s wire format, which expects:
//!
//! | Algorithm | Bytes | Layout                                          |
//! |-----------|------:|-------------------------------------------------|
//! | EdDSA     |    64 | `R \|\| s` per RFC 8032 §5.1                    |
//! | ES256     |    64 | `r \|\| s` fixed-width, big-endian (RFC 9053)   |
//! | ES384     |    96 | `r \|\| s` fixed-width, big-endian (RFC 9053)   |
//!
//! Each backend below emits exactly those bytes — DER-encoded ECDSA
//! signatures, whether via `p256::ecdsa::DerSignature` or otherwise,
//! would silently fail to verify against `fc-signature`'s
//! `Signature::from_slice` path.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

// Bring `signature::Signer` into scope so `.sign(msg)` resolves on all
// three backends' `SigningKey`s. `ed25519-dalek`, `p256`, and `p384`
// all funnel through the same `signature = 2.x` trait (a single
// `Cargo.lock` entry — verified in this crate's tests via the
// three-signer roundtrip), so one import covers everything. The
// `as _` binding pulls in the trait without shadowing the
// [`fc_issuer::Signer`] name used in the `impl` blocks below.
use ed25519_dalek::Signer as _;
use rand::rngs::OsRng;
use thiserror::Error;

use fc_issuer::{Signer, SignerError};
use fc_manifest::Principal;
use fc_signature::{Algorithm, PublicKey};

/// Errors surfaced by the software-signer constructors.
///
/// [`fc_issuer::Signer::sign`] uses [`SignerError`] directly; this type
/// only appears on the constructor path so the caller can distinguish
/// a bad-scalar setup mistake from a legitimate signing failure.
#[derive(Debug, Error)]
pub enum SoftwareSignerError {
    /// The raw scalar handed to a `from_scalar` constructor did not
    /// decode into a valid non-zero curve scalar.
    ///
    /// For NIST P-256 / P-384 this means the value was zero, or `>= n`
    /// where `n` is the curve order. Ed25519 accepts every 32-byte
    /// input as a valid seed (per RFC 8032 §5.1.5) so this variant is
    /// unreachable from [`Ed25519Signer`].
    #[error("scalar must be a valid non-zero curve scalar")]
    BadScalar,

    /// A signing backend rejected an operation. Currently unused by
    /// the constructors — the software backends never fail at rest —
    /// but included so upcoming HSM/PKCS#11 crates can share this
    /// error type without ABI churn.
    #[error("signing backend error: {0}")]
    Backend(String),
}

// ─── Ed25519 ─────────────────────────────────────────────────────────

/// Software signer backed by an Ed25519 keypair (RFC 8032).
///
/// The private key material lives in-process — this is not appropriate
/// for signers that must protect the key against memory disclosure.
/// For those use cases, wait for `fc-signer-{softhsm,pkcs11,tpm,kms}`.
#[derive(Clone)]
pub struct Ed25519Signer {
    signing_key: ed25519_dalek::SigningKey,
    principal: Principal,
    kid: Vec<u8>,
}

impl std::fmt::Debug for Ed25519Signer {
    /// The debug format deliberately elides `signing_key` so that
    /// tracing an [`Ed25519Signer`] value cannot leak the private
    /// scalar. The public fields ([`Principal`] and `kid`) are still
    /// rendered.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ed25519Signer")
            .field("principal", &self.principal)
            .field("kid", &self.kid)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl Ed25519Signer {
    /// Generate a fresh Ed25519 keypair. Randomness is pulled from
    /// [`rand::rngs::OsRng`], which is a CSPRNG backed by the OS
    /// entropy source (`getrandom(2)` on Linux, `arc4random_buf` on
    /// BSDs, `BCryptGenRandom` on Windows, …).
    ///
    /// The returned signer starts with an empty `kid`; chain
    /// [`with_kid`](Self::with_kid) to set one.
    pub fn generate(principal: Principal) -> Self {
        let signing_key = ed25519_dalek::SigningKey::generate(&mut OsRng);
        Self {
            signing_key,
            principal,
            kid: Vec::new(),
        }
    }

    /// Rebuild a signer from a 32-byte raw private seed (RFC 8032
    /// §5.1.5). Every 32-byte input is a valid Ed25519 seed, so this
    /// constructor is infallible.
    pub fn from_seed(seed: [u8; 32], principal: Principal) -> Self {
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        Self {
            signing_key,
            principal,
            kid: Vec::new(),
        }
    }

    /// Configure the `kid` protected-header value written into the
    /// COSE signature entry. Pass an empty vector (or simply skip this
    /// call) to omit the `kid` header — FC-0006 leaves it optional.
    pub fn with_kid(mut self, kid: Vec<u8>) -> Self {
        self.kid = kid;
        self
    }

    /// The signer's public key wrapped for [`fc_signature`] verification.
    pub fn public_key(&self) -> PublicKey {
        PublicKey::Ed25519(self.public_key_bytes())
    }

    /// The raw 32-byte Ed25519 public key (compressed Edwards-point
    /// form, RFC 8032 §5.1.5).
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }
}

impl Signer for Ed25519Signer {
    fn algorithm(&self) -> Algorithm {
        Algorithm::EdDSA
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        // Ed25519 signing is infallible for any private key + message
        // pair, so no error path from here to `SignerError::Backend`.
        Ok(self.signing_key.sign(message).to_bytes().to_vec())
    }
}

// ─── ES256 (P-256) ───────────────────────────────────────────────────

/// Software signer backed by a NIST P-256 keypair, signing with ECDSA
/// + SHA-256 per RFC 9053 §2.1. Signatures are RFC 6979 deterministic
/// (a property of the `p256::ecdsa` backend), so byte-identical inputs
/// produce byte-identical signatures.
#[derive(Clone)]
pub struct Es256Signer {
    signing_key: p256::ecdsa::SigningKey,
    principal: Principal,
    kid: Vec<u8>,
}

impl std::fmt::Debug for Es256Signer {
    /// See [`Ed25519Signer`]'s `Debug` impl — the private scalar is
    /// elided.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Es256Signer")
            .field("principal", &self.principal)
            .field("kid", &self.kid)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl Es256Signer {
    /// Generate a fresh P-256 keypair using [`rand::rngs::OsRng`].
    pub fn generate(principal: Principal) -> Self {
        let signing_key = p256::ecdsa::SigningKey::random(&mut OsRng);
        Self {
            signing_key,
            principal,
            kid: Vec::new(),
        }
    }

    /// Rebuild a signer from a 32-byte big-endian scalar.
    ///
    /// Returns [`SoftwareSignerError::BadScalar`] if the value is zero
    /// or ≥ the P-256 curve order.
    pub fn from_scalar(
        scalar: [u8; 32],
        principal: Principal,
    ) -> Result<Self, SoftwareSignerError> {
        let signing_key = p256::ecdsa::SigningKey::from_bytes(&scalar.into())
            .map_err(|_| SoftwareSignerError::BadScalar)?;
        Ok(Self {
            signing_key,
            principal,
            kid: Vec::new(),
        })
    }

    /// Configure the `kid` protected-header value. See
    /// [`Ed25519Signer::with_kid`].
    pub fn with_kid(mut self, kid: Vec<u8>) -> Self {
        self.kid = kid;
        self
    }

    /// The signer's public key wrapped for [`fc_signature`]
    /// verification, encoded as [`PublicKey::P256`] holding the SEC1
    /// uncompressed point.
    pub fn public_key(&self) -> PublicKey {
        PublicKey::P256(self.public_key_sec1())
    }

    /// The public key encoded as SEC1 uncompressed: `0x04 || X || Y`
    /// (65 bytes total). This is exactly the wire form
    /// [`fc_signature::PublicKey::P256`] expects.
    pub fn public_key_sec1(&self) -> Vec<u8> {
        self.signing_key
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec()
    }
}

impl Signer for Es256Signer {
    fn algorithm(&self) -> Algorithm {
        Algorithm::ES256
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        // `signature::Signer::sign` is deterministic (RFC 6979) for
        // `p256::ecdsa::SigningKey`, so no backend error path here.
        // `Signature::to_bytes` returns the RFC-9053 fixed-width
        // `r || s` — not DER, which is critical: `fc-signature`'s
        // verifier calls `Signature::from_slice`, which rejects the
        // DER envelope outright.
        let sig: p256::ecdsa::Signature = self.signing_key.sign(message);
        Ok(sig.to_bytes().to_vec())
    }
}

// ─── ES384 (P-384) ───────────────────────────────────────────────────

/// Software signer backed by a NIST P-384 keypair, signing with ECDSA
/// + SHA-384 per RFC 9053 §2.1. As with [`Es256Signer`] the underlying
/// backend is RFC 6979 deterministic.
#[derive(Clone)]
pub struct Es384Signer {
    signing_key: p384::ecdsa::SigningKey,
    principal: Principal,
    kid: Vec<u8>,
}

impl std::fmt::Debug for Es384Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Es384Signer")
            .field("principal", &self.principal)
            .field("kid", &self.kid)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl Es384Signer {
    /// Generate a fresh P-384 keypair using [`rand::rngs::OsRng`].
    pub fn generate(principal: Principal) -> Self {
        let signing_key = p384::ecdsa::SigningKey::random(&mut OsRng);
        Self {
            signing_key,
            principal,
            kid: Vec::new(),
        }
    }

    /// Rebuild a signer from a 48-byte big-endian scalar.
    ///
    /// Returns [`SoftwareSignerError::BadScalar`] if the value is zero
    /// or ≥ the P-384 curve order.
    pub fn from_scalar(
        scalar: [u8; 48],
        principal: Principal,
    ) -> Result<Self, SoftwareSignerError> {
        let signing_key = p384::ecdsa::SigningKey::from_bytes(&scalar.into())
            .map_err(|_| SoftwareSignerError::BadScalar)?;
        Ok(Self {
            signing_key,
            principal,
            kid: Vec::new(),
        })
    }

    /// Configure the `kid` protected-header value. See
    /// [`Ed25519Signer::with_kid`].
    pub fn with_kid(mut self, kid: Vec<u8>) -> Self {
        self.kid = kid;
        self
    }

    /// The signer's public key wrapped for [`fc_signature`]
    /// verification, encoded as [`PublicKey::P384`] holding the SEC1
    /// uncompressed point.
    pub fn public_key(&self) -> PublicKey {
        PublicKey::P384(self.public_key_sec1())
    }

    /// The public key encoded as SEC1 uncompressed: `0x04 || X || Y`
    /// (97 bytes total).
    pub fn public_key_sec1(&self) -> Vec<u8> {
        self.signing_key
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec()
    }
}

impl Signer for Es384Signer {
    fn algorithm(&self) -> Algorithm {
        Algorithm::ES384
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        // Same rationale as Es256Signer::sign — RFC 6979 deterministic,
        // fixed-width `r || s` per RFC 9053.
        let sig: p384::ecdsa::Signature = self.signing_key.sign(message);
        Ok(sig.to_bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use ciborium::Value as CborValue;
    use coset::{
        iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder, TaggedCborSerializable,
    };
    use fc_artifact::{external_aad, Envelope, ENVELOPE_VERSION_1};
    use fc_manifest::{Manifest, MANIFEST_VERSION};
    use fc_signature::{
        Principal as SigPrincipal, SignatureError, SignatureTable, SIGNER_LABEL,
    };

    // Every roundtrip test drives a real `fc_issuer::issue` call, so
    // every signer's `sign` implementation is exercised through the
    // exact COSE assembly path a production issuer would take.

    fn test_principal(name: &str) -> Principal {
        Principal::DidWeb(name.to_string())
    }

    /// Build a minimal, schema-valid manifest for signing tests. Fields
    /// left at their `None`/empty defaults — the tests here care about
    /// the signature layer, not FC-0003 field coverage.
    fn minimal_manifest() -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: test_principal("auth.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
        }
    }

    /// Sign `manifest` with `signer`, parse the envelope back out, and
    /// return the parsed [`SignatureTable`] plus the AAD the issuer
    /// used. Every signer test funnels through this helper so that the
    /// AAD, envelope framing, and COSE parsing are consistent.
    fn issue_and_parse<S: Signer>(
        manifest: &Manifest,
        signer: &S,
    ) -> (SignatureTable, Vec<u8>) {
        let bytes = fc_issuer::issue(manifest, &BTreeMap::new(), signer).expect("issue");
        let env = Envelope::parse(&bytes).expect("envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        (table, external_aad(ENVELOPE_VERSION_1).to_vec())
    }

    // ── Ed25519 ─────────────────────────────────────────────────────

    #[test]
    fn ed25519_generate_produces_distinct_keys() {
        // Two `generate` calls draw independent randomness from OsRng.
        // The probability of collision on 32-byte Ed25519 public keys
        // is negligible; if this ever failed, either OsRng was replaced
        // by a broken stub or the constructor is not calling it.
        let a = Ed25519Signer::generate(test_principal("a.example.com"));
        let b = Ed25519Signer::generate(test_principal("a.example.com"));
        assert_ne!(a.public_key_bytes(), b.public_key_bytes());
    }

    #[test]
    fn ed25519_from_seed_is_deterministic() {
        // The RFC 8032 §5.1.5 derivation is purely a function of the
        // seed — no randomness, no salt — so the same seed must
        // always yield the same public key.
        let seed: [u8; 32] = [7; 32];
        let a = Ed25519Signer::from_seed(seed, test_principal("a.example.com"));
        let b = Ed25519Signer::from_seed(seed, test_principal("a.example.com"));
        assert_eq!(a.public_key_bytes(), b.public_key_bytes());

        // And a *different* seed produces a *different* key.
        let c = Ed25519Signer::from_seed([8; 32], test_principal("a.example.com"));
        assert_ne!(a.public_key_bytes(), c.public_key_bytes());
    }

    #[test]
    fn ed25519_signer_produces_verifiable_signatures() {
        // The load-bearing end-to-end assertion: an Ed25519Signer that
        // drives fc_issuer::issue must produce a COSE_Sign whose
        // signature verifies under the same signer's public key. If
        // this ever fails, either the sign() encoding is wrong (e.g.
        // wrapped in DER) or the sig-structure derivation drifted.
        let signer =
            Ed25519Signer::from_seed([1; 32], test_principal("signer.example.com"));
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(table.entries.len(), 1);

        let public = signer.public_key();
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("Ed25519 signature must verify against the signer's own key");
    }

    #[test]
    fn ed25519_signer_wrong_key_verify_fails() {
        // Verify with a *different* Ed25519 keypair — must be rejected
        // with `VerificationFailed`, not `AlgorithmKeyMismatch` (the
        // family matches).
        let signer = Ed25519Signer::from_seed([1; 32], test_principal("s.example.com"));
        let attacker =
            Ed25519Signer::from_seed([2; 32], test_principal("attacker.example.com"));
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);

        let err = table
            .verify(&table.entries[0], &aad, &attacker.public_key())
            .expect_err("wrong key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    // ── ES256 ───────────────────────────────────────────────────────

    #[test]
    fn es256_generate_produces_distinct_keys() {
        let a = Es256Signer::generate(test_principal("a.example.com"));
        let b = Es256Signer::generate(test_principal("a.example.com"));
        assert_ne!(a.public_key_sec1(), b.public_key_sec1());
    }

    #[test]
    fn es256_from_scalar_is_deterministic() {
        // Any 32-byte scalar in `[1, n)` is valid. `0x02` is the
        // smallest non-trivial scalar; it's what fc-signature's test
        // vectors use, so the two crates test consistent inputs.
        let scalar: [u8; 32] = {
            let mut s = [0u8; 32];
            s[31] = 0x02;
            s
        };
        let a = Es256Signer::from_scalar(scalar, test_principal("a.example.com"))
            .expect("valid scalar");
        let b = Es256Signer::from_scalar(scalar, test_principal("a.example.com"))
            .expect("valid scalar");
        assert_eq!(a.public_key_sec1(), b.public_key_sec1());

        let other = {
            let mut s = [0u8; 32];
            s[31] = 0x03;
            s
        };
        let c = Es256Signer::from_scalar(other, test_principal("a.example.com"))
            .expect("valid scalar");
        assert_ne!(a.public_key_sec1(), c.public_key_sec1());
    }

    #[test]
    fn es256_from_scalar_rejects_zero() {
        // The zero scalar is not a valid ECDSA private key — the p256
        // backend refuses to construct a `SigningKey` from it, and we
        // surface that as `BadScalar`.
        let zero = [0u8; 32];
        let err = Es256Signer::from_scalar(zero, test_principal("a.example.com"))
            .expect_err("zero scalar must be rejected");
        assert!(
            matches!(err, SoftwareSignerError::BadScalar),
            "expected BadScalar, got {err:?}"
        );
    }

    #[test]
    fn es256_signer_produces_verifiable_signatures() {
        let scalar: [u8; 32] = {
            let mut s = [0u8; 32];
            s[31] = 0x02;
            s
        };
        let signer = Es256Signer::from_scalar(scalar, test_principal("s.example.com"))
            .expect("valid scalar");
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(table.entries.len(), 1);

        table
            .verify(&table.entries[0], &aad, &signer.public_key())
            .expect("ES256 signature must verify against the signer's own key");
    }

    #[test]
    fn es256_signer_wrong_key_verify_fails() {
        let scalar_a: [u8; 32] = {
            let mut s = [0u8; 32];
            s[31] = 0x02;
            s
        };
        let scalar_b: [u8; 32] = {
            let mut s = [0u8; 32];
            s[31] = 0x03;
            s
        };
        let signer = Es256Signer::from_scalar(scalar_a, test_principal("s.example.com"))
            .expect("valid");
        let attacker =
            Es256Signer::from_scalar(scalar_b, test_principal("attacker.example.com"))
                .expect("valid");
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);

        let err = table
            .verify(&table.entries[0], &aad, &attacker.public_key())
            .expect_err("wrong key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    // ── ES384 ───────────────────────────────────────────────────────

    #[test]
    fn es384_generate_produces_distinct_keys() {
        let a = Es384Signer::generate(test_principal("a.example.com"));
        let b = Es384Signer::generate(test_principal("a.example.com"));
        assert_ne!(a.public_key_sec1(), b.public_key_sec1());
    }

    #[test]
    fn es384_from_scalar_is_deterministic() {
        let scalar: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x05;
            s
        };
        let a = Es384Signer::from_scalar(scalar, test_principal("a.example.com"))
            .expect("valid scalar");
        let b = Es384Signer::from_scalar(scalar, test_principal("a.example.com"))
            .expect("valid scalar");
        assert_eq!(a.public_key_sec1(), b.public_key_sec1());

        let other: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x07;
            s
        };
        let c = Es384Signer::from_scalar(other, test_principal("a.example.com"))
            .expect("valid scalar");
        assert_ne!(a.public_key_sec1(), c.public_key_sec1());
    }

    #[test]
    fn es384_from_scalar_rejects_zero() {
        let zero = [0u8; 48];
        let err = Es384Signer::from_scalar(zero, test_principal("a.example.com"))
            .expect_err("zero scalar must be rejected");
        assert!(
            matches!(err, SoftwareSignerError::BadScalar),
            "expected BadScalar, got {err:?}"
        );
    }

    #[test]
    fn es384_signer_produces_verifiable_signatures() {
        let scalar: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x05;
            s
        };
        let signer = Es384Signer::from_scalar(scalar, test_principal("s.example.com"))
            .expect("valid scalar");
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(table.entries.len(), 1);

        table
            .verify(&table.entries[0], &aad, &signer.public_key())
            .expect("ES384 signature must verify against the signer's own key");
    }

    #[test]
    fn es384_signer_wrong_key_verify_fails() {
        let scalar_a: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x05;
            s
        };
        let scalar_b: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x07;
            s
        };
        let signer = Es384Signer::from_scalar(scalar_a, test_principal("s.example.com"))
            .expect("valid");
        let attacker =
            Es384Signer::from_scalar(scalar_b, test_principal("attacker.example.com"))
                .expect("valid");
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);

        let err = table
            .verify(&table.entries[0], &aad, &attacker.public_key())
            .expect_err("wrong key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    // ── Cross-signer & header-shape coverage ────────────────────────

    /// Encode a signer principal into the `fc.signer` CBOR shape used
    /// by the FC-0006 protected header. This mirrors the encoder inside
    /// `fc_issuer` (which is private), and is only used for the
    /// three-signer test below where we hand-assemble a COSE_Sign.
    fn principal_to_signer_value(p: &Principal) -> CborValue {
        let (ty, val) = match p {
            Principal::DidWeb(s) => ("did:web", s.as_str()),
            Principal::DidKey(s) => ("did:key", s.as_str()),
            Principal::Spiffe(s) => ("spiffe", s.as_str()),
            Principal::Opaque(s) => ("opaque", s.as_str()),
        };
        CborValue::Map(vec![
            (CborValue::Text("type".into()), CborValue::Text(ty.into())),
            (
                CborValue::Text("value".into()),
                CborValue::Text(val.into()),
            ),
        ])
    }

    #[test]
    fn all_three_signers_can_share_one_cose_sign() {
        // This is the load-bearing "co-signing" test: three signers
        // with different algorithms and different key material sign
        // the *same* payload under the *same* AAD, and each entry
        // must verify independently against the corresponding public
        // key. It exercises the pieces `fc_issuer::issue` cannot on
        // its own (which builds a single-signer envelope).
        let ed = Ed25519Signer::from_seed([1; 32], test_principal("ed.example.com"));
        let es256_scalar: [u8; 32] = {
            let mut s = [0u8; 32];
            s[31] = 0x02;
            s
        };
        let es256 =
            Es256Signer::from_scalar(es256_scalar, test_principal("es256.example.com"))
                .expect("valid");
        let es384_scalar: [u8; 48] = {
            let mut s = [0u8; 48];
            s[47] = 0x05;
            s
        };
        let es384 =
            Es384Signer::from_scalar(es384_scalar, test_principal("es384.example.com"))
                .expect("valid");

        let aad = external_aad(ENVELOPE_VERSION_1);
        let payload = b"co-signed manifest".to_vec();

        // Build a per-signature protected header for each of the three
        // signers using the exact fc.signer / alg headers FC-0006
        // specifies.
        let ed_entry = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::EdDSA)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        principal_to_signer_value(&ed.signer_principal()),
                    )
                    .build(),
            )
            .build();
        let es256_entry = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::ES256)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        principal_to_signer_value(&es256.signer_principal()),
                    )
                    .build(),
            )
            .build();
        let es384_entry = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::ES384)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        principal_to_signer_value(&es384.signer_principal()),
                    )
                    .build(),
            )
            .build();

        // Drive each Signer::sign through coset's `add_created_signature`,
        // which reconstructs the RFC 9052 §4.4 Sig_structure exactly
        // once per entry — the same routine `fc_issuer::issue` uses.
        // Since our sign implementations are infallible in practice we
        // `.expect` inside the closures.
        let signed = CoseSignBuilder::new()
            .payload(payload)
            .add_created_signature(ed_entry, &aad, |tbs| ed.sign(tbs).expect("ed sign"))
            .add_created_signature(es256_entry, &aad, |tbs| {
                es256.sign(tbs).expect("es256 sign")
            })
            .add_created_signature(es384_entry, &aad, |tbs| {
                es384.sign(tbs).expect("es384 sign")
            })
            .build();

        let cose_bytes = signed.to_tagged_vec().expect("to_tagged_vec");
        let table = SignatureTable::parse(&cose_bytes).expect("parse");
        assert_eq!(table.entries.len(), 3);

        assert_eq!(table.entries[0].algorithm, Algorithm::EdDSA);
        table
            .verify(&table.entries[0], &aad, &ed.public_key())
            .expect("EdDSA entry verifies");

        assert_eq!(table.entries[1].algorithm, Algorithm::ES256);
        table
            .verify(&table.entries[1], &aad, &es256.public_key())
            .expect("ES256 entry verifies");

        assert_eq!(table.entries[2].algorithm, Algorithm::ES384);
        table
            .verify(&table.entries[2], &aad, &es384.public_key())
            .expect("ES384 entry verifies");

        // And the mismatch is caught: cross-verifying entry 0 with the
        // ES256 key must be `AlgorithmKeyMismatch`, not silent success.
        let err = table
            .verify(&table.entries[0], &aad, &es256.public_key())
            .expect_err("cross-algorithm verify must be rejected");
        assert!(
            matches!(err, SignatureError::AlgorithmKeyMismatch { .. }),
            "expected AlgorithmKeyMismatch, got {err:?}"
        );
    }

    #[test]
    fn with_kid_stamps_the_kid_on_the_entry() {
        // The `kid` protected header must survive the round-trip: what
        // the signer sets in-Rust must be what the parser recovers from
        // the wire.
        let signer = Ed25519Signer::from_seed([9; 32], test_principal("s.example.com"))
            .with_kid(b"my-kid-2026".to_vec());
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(
            table.entries[0].kid.as_deref(),
            Some(b"my-kid-2026".as_slice())
        );
    }

    #[test]
    fn empty_kid_omits_kid_header() {
        // Constructors leave `kid` empty by default; the issuer treats
        // an empty vector as "omit the header entirely" per FC-0006
        // (kid is optional). The parsed entry must therefore report
        // `None`.
        let signer =
            Ed25519Signer::from_seed([10; 32], test_principal("s.example.com"));
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert!(table.entries[0].kid.is_none());

        // Passing an explicit empty vec has the same effect — it's a
        // legitimate "no kid" case, not an ambiguous zero-byte kid.
        let signer = Ed25519Signer::from_seed([11; 32], test_principal("s.example.com"))
            .with_kid(Vec::new());
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert!(table.entries[0].kid.is_none());
    }

    #[test]
    fn principal_flows_through_to_fc_signer_map() {
        // Every principal variant must round-trip: what
        // signer.signer_principal() returns must equal what the parser
        // recovers from `fc.signer`. Guards against silent enum-arm
        // drift between fc_manifest::Principal and
        // fc_signature::Principal.
        for (input, expected) in [
            (
                Principal::DidWeb("web.example.com".into()),
                SigPrincipal::DidWeb("web.example.com".into()),
            ),
            (
                Principal::DidKey("z6MkExample".into()),
                SigPrincipal::DidKey("z6MkExample".into()),
            ),
            (
                Principal::Spiffe("spiffe://example.com/svc".into()),
                SigPrincipal::Spiffe("spiffe://example.com/svc".into()),
            ),
            (
                Principal::Opaque("legacy-principal".into()),
                SigPrincipal::Opaque("legacy-principal".into()),
            ),
        ] {
            let signer = Ed25519Signer::from_seed([42; 32], input.clone());
            let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
            assert_eq!(
                table.entries[0].signer, expected,
                "principal {input:?} did not round-trip via fc.signer"
            );
        }
    }

    #[test]
    fn ed25519_signer_algorithm_and_kid_reflect_configuration() {
        // Spot-check the Signer-trait accessors without going through
        // COSE — these are the values `fc_issuer` reads to populate
        // the protected header, so a regression here would cause the
        // wire-format tests above to fail in confusing ways.
        let s = Ed25519Signer::from_seed([1; 32], test_principal("s.example.com"))
            .with_kid(b"abc".to_vec());
        assert_eq!(s.algorithm(), Algorithm::EdDSA);
        assert_eq!(s.kid(), b"abc".to_vec());
        assert_eq!(s.signer_principal(), test_principal("s.example.com"));

        let s = Es256Signer::from_scalar(
            {
                let mut sc = [0u8; 32];
                sc[31] = 0x02;
                sc
            },
            test_principal("s2.example.com"),
        )
        .expect("valid");
        assert_eq!(s.algorithm(), Algorithm::ES256);
        assert!(s.kid().is_empty());

        let s = Es384Signer::from_scalar(
            {
                let mut sc = [0u8; 48];
                sc[47] = 0x05;
                sc
            },
            test_principal("s3.example.com"),
        )
        .expect("valid");
        assert_eq!(s.algorithm(), Algorithm::ES384);
    }

    #[test]
    fn debug_output_does_not_leak_private_key() {
        // The Debug impl for every signer must redact the signing
        // key — tracing at :? logging level is a common accident and
        // must be safe.
        let s = Ed25519Signer::from_seed([1; 32], test_principal("s.example.com"))
            .with_kid(b"kid".to_vec());
        let dbg = format!("{s:?}");
        assert!(dbg.contains("redacted"), "debug must be redacted: {dbg}");
        assert!(dbg.contains("s.example.com"), "principal still shown: {dbg}");
    }
}
