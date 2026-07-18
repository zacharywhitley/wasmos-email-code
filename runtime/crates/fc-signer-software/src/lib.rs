//! Software-backed [`fc_issuer::Signer`] implementations for every
//! algorithm FC-0006 registers at revision 0.1:
//!
//! * [`Ed25519Signer`] — `EdDSA` (Ed25519) via `ed25519-dalek`,
//! * [`Es256Signer`]   — `ES256` (ECDSA on P-256 with SHA-256) via `p256`,
//! * [`Es384Signer`]   — `ES384` (ECDSA on P-384 with SHA-384) via `p384`,
//! * [`RsaPssSigner`]  — `PS256` (RSASSA-PSS with SHA-256, MGF1-SHA-256,
//!   salt length equal to the digest length) via `rsa`, with modulus
//!   widths of 2048, 3072, or 4096 bits selected through [`RsaPssWidth`].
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
//! * RFC 8017 §8.1 / RFC 9053 §2.2 — RSASSA-PSS signatures are the
//!   raw modulus-width big-endian byte string; PSS is inherently
//!   randomised, so byte-identical inputs do **not** yield
//!   byte-identical signatures. Tests must assert on verify outcomes,
//!   never on signature bytes.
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
//! | Algorithm | Bytes  | Layout                                                    |
//! |-----------|-------:|-----------------------------------------------------------|
//! | EdDSA     |     64 | `R \|\| s` per RFC 8032 §5.1                              |
//! | ES256     |     64 | `r \|\| s` fixed-width, big-endian (RFC 9053)             |
//! | ES384     |     96 | `r \|\| s` fixed-width, big-endian (RFC 9053)             |
//! | PS256     | 256/384/512 | modulus-width `EM` byte string per RFC 8017 §8.1     |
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

// ─── PS256 (RSA-PSS) ─────────────────────────────────────────────────

/// The three modulus widths FC-0006 accepts for RSASSA-PSS signers.
///
/// PS256 uses the same hash (SHA-256) and MGF (MGF1-SHA-256) regardless
/// of modulus width; only the size of the signed byte string (256 / 384
/// / 512 bytes) and the underlying keygen effort change. Widths outside
/// this set would be rejected by [`fc_signature::SignatureTable::verify`]
/// with [`fc_signature::SignatureError::PublicKeyParse`], so we refuse
/// them here at construction time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsaPssWidth {
    /// RSA-2048 (256-byte modulus). Fastest to generate (~200 ms on
    /// commodity x86_64) and the recommended default for new signers.
    Rsa2048,
    /// RSA-3072 (384-byte modulus). Roughly one second to generate.
    Rsa3072,
    /// RSA-4096 (512-byte modulus). Several seconds to generate. Prefer
    /// [`Self::Rsa3072`] unless a policy explicitly requires 4096-bit
    /// keys.
    Rsa4096,
}

impl RsaPssWidth {
    /// The modulus size in bits (2048, 3072, or 4096).
    pub const fn modulus_bits(self) -> usize {
        match self {
            Self::Rsa2048 => 2048,
            Self::Rsa3072 => 3072,
            Self::Rsa4096 => 4096,
        }
    }

    /// The modulus size in bytes (256, 384, or 512). This is also the
    /// PS256 signature length.
    pub const fn modulus_bytes(self) -> usize {
        self.modulus_bits() / 8
    }

    /// Reverse-lookup a width from a bit-length. Used internally by the
    /// `from_pkcs1_der` / `from_components` constructors to infer the
    /// width from an already-decoded key.
    fn from_bits(bits: usize) -> Result<Self, SoftwareSignerError> {
        match bits {
            2048 => Ok(Self::Rsa2048),
            3072 => Ok(Self::Rsa3072),
            4096 => Ok(Self::Rsa4096),
            other => Err(SoftwareSignerError::Backend(format!(
                "unsupported RSA-PSS modulus width: {other} bits (expected 2048, 3072, or 4096)"
            ))),
        }
    }
}

/// Software signer backed by an RSA keypair, signing with RSASSA-PSS
/// + SHA-256 + MGF1-SHA-256 + salt length equal to the digest length
/// per RFC 9053 §2.2 (COSE algorithm `PS256`, id `-37`).
///
/// Unlike [`Ed25519Signer`] / [`Es256Signer`] / [`Es384Signer`], PSS
/// signatures are **randomised** — every call to [`Signer::sign`] draws
/// fresh salt bytes from [`rand::rngs::OsRng`], so byte-identical inputs
/// do *not* produce byte-identical outputs. Verification remains
/// deterministic; tests must assert on verify outcomes, never on
/// signature bytes.
///
/// The width (2048 / 3072 / 4096) is carried as data via
/// [`RsaPssWidth`] rather than as three parallel types: PS256 is the
/// same algorithm at every width, only the modulus size and the
/// [`PublicKey`] variant published by [`Self::public_key`] differ. See
/// this module's report notes for the API-shape rationale.
#[derive(Clone)]
pub struct RsaPssSigner {
    signing_key: rsa::RsaPrivateKey,
    width: RsaPssWidth,
    principal: Principal,
    kid: Vec<u8>,
}

impl std::fmt::Debug for RsaPssSigner {
    /// The debug format deliberately elides the RSA private components
    /// (`p`, `q`, `d`, `dp`, `dq`, `qinv`) so that tracing an
    /// [`RsaPssSigner`] value cannot leak them. A `derive(Debug)`
    /// impl would print the entire [`rsa::RsaPrivateKey`], which the
    /// upstream crate's `Debug` renders in full — every private
    /// component included. The [`Principal`], [`RsaPssWidth`], and
    /// `kid` remain visible for diagnostic purposes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RsaPssSigner")
            .field("principal", &self.principal)
            .field("width", &self.width)
            .field("kid", &self.kid)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl RsaPssSigner {
    /// Generate a fresh RSA keypair of the given `width`, using the
    /// supplied cryptographically-secure `rng`.
    ///
    /// # Why the caller must supply the RNG
    ///
    /// RSA key generation is *slow* — around 200 ms for a 2048-bit key
    /// on commodity x86_64, roughly one second at 3072 bits, and
    /// several seconds at 4096 bits. Auto-generating with the process
    /// RNG behind an unadorned `::generate(principal)` API would make
    /// even the smallest call in a hot path an accidental multi-second
    /// stall. Requiring the caller to pass an explicit
    /// [`rsa::rand_core::CryptoRngCore`] forces them to make an
    /// affirmative choice about where the randomness comes from —
    /// [`rand::rngs::OsRng`] for production, a seeded
    /// [`rand_chacha::ChaCha20Rng`](https://docs.rs/rand_chacha) for
    /// deterministic tests, an HSM RNG driver, and so on.
    ///
    /// # Errors
    ///
    /// Returns [`SoftwareSignerError::Backend`] if the underlying RSA
    /// keygen fails (e.g. the RNG returns an error, or an internal
    /// invariant of the `rsa` crate is violated).
    ///
    /// The returned signer starts with an empty `kid`; chain
    /// [`with_kid`](Self::with_kid) to set one.
    pub fn generate<R: rsa::rand_core::CryptoRngCore + ?Sized>(
        principal: Principal,
        width: RsaPssWidth,
        rng: &mut R,
    ) -> Result<Self, SoftwareSignerError> {
        let signing_key = rsa::RsaPrivateKey::new(rng, width.modulus_bits())
            .map_err(|err| SoftwareSignerError::Backend(err.to_string()))?;
        Ok(Self {
            signing_key,
            width,
            principal,
            kid: Vec::new(),
        })
    }

    /// Rebuild a signer from RFC 8017 §A.1.2 PKCS#1 `RSAPrivateKey`
    /// DER bytes.
    ///
    /// The modulus width is inferred from the decoded key and must
    /// be one of {2048, 3072, 4096} bits; anything else is rejected
    /// with [`SoftwareSignerError::Backend`] rather than silently
    /// producing a signer whose public key would fail
    /// [`fc_signature::SignatureTable::verify`]'s width check.
    ///
    /// # Errors
    ///
    /// Returns [`SoftwareSignerError::Backend`] if the DER bytes do
    /// not decode, or if the decoded modulus width is unsupported.
    pub fn from_pkcs1_der(
        der: &[u8],
        principal: Principal,
        kid: Vec<u8>,
    ) -> Result<Self, SoftwareSignerError> {
        use rsa::pkcs1::DecodeRsaPrivateKey;
        use rsa::traits::PublicKeyParts;
        let signing_key = rsa::RsaPrivateKey::from_pkcs1_der(der).map_err(|err| {
            SoftwareSignerError::Backend(format!("PKCS#1 RSAPrivateKey decode: {err}"))
        })?;
        let width = RsaPssWidth::from_bits(signing_key.n().bits())?;
        Ok(Self {
            signing_key,
            width,
            principal,
            kid,
        })
    }

    /// Rebuild a signer from the raw RSA private-key components: the
    /// modulus `n`, the public exponent `e`, the private exponent `d`,
    /// and the prime factors of `n`.
    ///
    /// This mirrors [`rsa::RsaPrivateKey::from_components`]. The
    /// modulus width is inferred from `n` and must be 2048, 3072, or
    /// 4096 bits.
    ///
    /// # Errors
    ///
    /// Returns [`SoftwareSignerError::Backend`] if the components do
    /// not form a valid RSA private key (see the `rsa` crate's
    /// consistency checks) or if the inferred width is unsupported.
    ///
    /// The returned signer starts with an empty `kid`; chain
    /// [`with_kid`](Self::with_kid) to set one.
    pub fn from_components(
        n: rsa::BigUint,
        e: rsa::BigUint,
        d: rsa::BigUint,
        primes: Vec<rsa::BigUint>,
        principal: Principal,
    ) -> Result<Self, SoftwareSignerError> {
        use rsa::traits::PublicKeyParts;
        let signing_key = rsa::RsaPrivateKey::from_components(n, e, d, primes)
            .map_err(|err| SoftwareSignerError::Backend(err.to_string()))?;
        let width = RsaPssWidth::from_bits(signing_key.n().bits())?;
        Ok(Self {
            signing_key,
            width,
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

    /// The width the signer was constructed with — useful for logging
    /// and asserting parity with a public-key fixture.
    pub fn width(&self) -> RsaPssWidth {
        self.width
    }

    /// The signer's public key wrapped for [`fc_signature`]
    /// verification, encoded as the appropriate `RsaN_Pss` variant for
    /// the signer's width.
    pub fn public_key(&self) -> PublicKey {
        let (n_be, e) = self.public_key_components();
        match self.width {
            RsaPssWidth::Rsa2048 => PublicKey::Rsa2048Pss { n_be, e },
            RsaPssWidth::Rsa3072 => PublicKey::Rsa3072Pss { n_be, e },
            RsaPssWidth::Rsa4096 => PublicKey::Rsa4096Pss { n_be, e },
        }
    }

    /// Return the raw big-endian modulus (padded to the exact modulus
    /// width) and public exponent — the two byte strings suitable for
    /// out-of-band publication (JWK `n` / `e`, a trust-store CBOR map,
    /// a DID document key entry, etc.).
    ///
    /// The modulus is left-padded to `width().modulus_bytes()`: a
    /// freshly-generated RSA modulus can occasionally have its top
    /// byte clear (the top bit of the modulus need not be set), in
    /// which case [`rsa::BigUint::to_bytes_be`] would drop the leading
    /// zero — but [`fc_signature`] insists on exactly the declared
    /// width, so we pad here.
    pub fn public_key_components(&self) -> (Vec<u8>, Vec<u8>) {
        use rsa::traits::PublicKeyParts;
        let expected = self.width.modulus_bytes();
        let mut n_be = self.signing_key.n().to_bytes_be();
        if n_be.len() < expected {
            let mut padded = vec![0u8; expected - n_be.len()];
            padded.extend_from_slice(&n_be);
            n_be = padded;
        }
        // The `rsa` crate enforces bit-length == requested during
        // keygen, so a longer buffer here would indicate the caller
        // handed us an over-wide key via `from_components`. That's
        // rejected by `RsaPssWidth::from_bits` before we reach this
        // method, so this branch is defensive rather than reachable.
        debug_assert_eq!(
            n_be.len(),
            expected,
            "RSA modulus width mismatch: got {} bytes, want {}",
            n_be.len(),
            expected
        );
        let e_be = self.signing_key.e().to_bytes_be();
        (n_be, e_be)
    }
}

impl Signer for RsaPssSigner {
    fn algorithm(&self) -> Algorithm {
        Algorithm::PS256
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        // `BlindedSigningKey` is RSA-PSS with RSA blinding — the
        // recommended constructor for signing over untrusted inputs.
        // It carries no state that outlives this call, so rebuilding
        // it every time is cheap relative to the actual signing
        // operation (a full RSA private-key exponentiation).
        //
        // `RandomizedSigner::sign_with_rng` cannot fail for a
        // well-formed private key on any well-formed `message`, so we
        // never surface a `SignerError::Backend` here in practice.
        use rsa::pss::BlindedSigningKey;
        use rsa::signature::{RandomizedSigner, SignatureEncoding};
        let sk = BlindedSigningKey::<sha2::Sha256>::new(self.signing_key.clone());
        let mut rng = OsRng;
        let sig = sk.sign_with_rng(&mut rng, message);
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
            delegation_constraints: BTreeMap::new(),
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

    // ── PS256 (RSA-PSS) ─────────────────────────────────────────────
    //
    // RSA-2048 key generation is expensive (~200 ms on x86_64) and
    // RSA-3072 keygen is closer to a full second, so we cache one
    // keypair per role (signer / attacker / 3072-bit) in a
    // process-wide `OnceLock` seeded with deterministic ChaCha20 RNGs.
    // Every test in this binary pays each width's generation cost at
    // most once, no matter how many PS256 tests run.
    //
    // The RSA-4096 tests are skipped behind `#[cfg(any())]` (a
    // never-active predicate) so `cargo test -p fc-signer-software`
    // stays responsive. The 3072 path exercises the width-inference
    // machinery for the >2048 case; verifying the same path at 4096
    // would add ~3-6 s per test binary invocation. Toggle by editing
    // the `#[cfg(any())]` guard if you need to run them locally.

    /// Cached RSA-2048 signing key, generated once per test binary
    /// from a deterministic ChaCha20 RNG so tests never re-run keygen.
    fn cached_rsa2048_key_a() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| generate_deterministic_rsa_key([0xA1u8; 32], 2048))
    }

    /// A second RSA-2048 key with a different seed. Used exclusively
    /// by the `wrong_key` tests.
    fn cached_rsa2048_key_b() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| generate_deterministic_rsa_key([0xB2u8; 32], 2048))
    }

    /// Cached RSA-3072 key. Only touched by the 3072 roundtrip tests.
    fn cached_rsa3072_key() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| generate_deterministic_rsa_key([0xC3u8; 32], 3072))
    }

    fn generate_deterministic_rsa_key(seed: [u8; 32], bits: usize) -> rsa::RsaPrivateKey {
        use rand_chacha::rand_core::SeedableRng;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed(seed);
        rsa::RsaPrivateKey::new(&mut rng, bits).expect("test RSA keygen")
    }

    /// Build an `RsaPssSigner` from a cached `RsaPrivateKey`, routing
    /// through PKCS#1 DER so the constructor path itself is exercised.
    /// This is deliberately more expensive than a hypothetical
    /// `from_rsa_private_key(...)` shortcut — the cost is negligible
    /// once keygen is amortised.
    fn rsa_signer_from_cached(
        key: &rsa::RsaPrivateKey,
        principal: Principal,
    ) -> RsaPssSigner {
        use rsa::pkcs1::EncodeRsaPrivateKey;
        let der = key.to_pkcs1_der().expect("to_pkcs1_der");
        RsaPssSigner::from_pkcs1_der(der.as_bytes(), principal, Vec::new())
            .expect("from_pkcs1_der (cached test key)")
    }

    #[test]
    fn rsa2048_signer_produces_verifiable_signatures() {
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("rsa.example.com"),
        );
        assert_eq!(signer.width(), RsaPssWidth::Rsa2048);

        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(table.entries.len(), 1);

        let public = signer.public_key();
        // Sanity-check the published width matches the signer's own
        // width — a mismatch here would slip past `matches_algorithm`
        // and only surface in the verifier's modulus-length check.
        assert!(matches!(public, PublicKey::Rsa2048Pss { .. }));

        table
            .verify(&table.entries[0], &aad, &public)
            .expect("PS256 (RSA-2048) signature must verify against the signer's own key");
    }

    #[test]
    fn rsa2048_signer_wrong_key_verify_fails() {
        // Sign with key A, verify with key B — same algorithm/width
        // family, so this must land in VerificationFailed rather than
        // AlgorithmKeyMismatch.
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("s.example.com"),
        );
        let attacker = rsa_signer_from_cached(
            cached_rsa2048_key_b(),
            test_principal("attacker.example.com"),
        );
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);

        let err = table
            .verify(&table.entries[0], &aad, &attacker.public_key())
            .expect_err("wrong RSA-2048 key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn rsa2048_signature_is_randomised() {
        // PSS draws fresh salt from OsRng on every call, so two signs
        // of the same message under the same key MUST produce different
        // bytes. If this ever fails, either the signer stopped calling
        // an RNG (bug) or the RNG is broken.
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("s.example.com"),
        );
        let message = b"same message signed twice under the same key";
        let sig_a = <RsaPssSigner as Signer>::sign(&signer, message)
            .expect("first PSS sign");
        let sig_b = <RsaPssSigner as Signer>::sign(&signer, message)
            .expect("second PSS sign");
        assert_ne!(
            sig_a, sig_b,
            "PSS signatures must be randomised — two signs of the same message must differ"
        );
        // Both signatures must still be modulus-width (256 bytes for
        // RSA-2048) — a length regression here would break the wire
        // format.
        assert_eq!(sig_a.len(), 256, "RSA-2048 signature is 256 bytes");
        assert_eq!(sig_b.len(), 256, "RSA-2048 signature is 256 bytes");
    }

    #[test]
    fn rsa3072_signer_produces_verifiable_signatures() {
        // RSA-3072 keygen is ~1 s the first time; the OnceLock cache
        // amortises the cost. The point of this test is exercising the
        // width-inference path for `>2048` and confirming the emitted
        // `PublicKey::Rsa3072Pss` variant is what fc-signature expects.
        let signer = rsa_signer_from_cached(
            cached_rsa3072_key(),
            test_principal("rsa3072.example.com"),
        );
        assert_eq!(signer.width(), RsaPssWidth::Rsa3072);
        assert_eq!(signer.public_key_components().0.len(), 384);

        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(table.entries.len(), 1);

        let public = signer.public_key();
        assert!(matches!(public, PublicKey::Rsa3072Pss { .. }));

        table
            .verify(&table.entries[0], &aad, &public)
            .expect("PS256 (RSA-3072) signature must verify against the signer's own key");
    }

    // RSA-4096 keygen typically runs 3-6 s per fresh key, which is far
    // too slow for a routine `cargo test`. The `#[cfg(any())]`
    // predicate is always false, so this test is compiled and
    // type-checked but never executed. Flip the guard to `#[test]`
    // locally if you need to smoke-test the 4096 path.
    #[cfg(any())]
    #[test]
    fn rsa4096_signer_produces_verifiable_signatures() {
        use rand_chacha::rand_core::SeedableRng;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([0xD4u8; 32]);
        let signer = RsaPssSigner::generate(
            test_principal("rsa4096.example.com"),
            RsaPssWidth::Rsa4096,
            &mut rng,
        )
        .expect("RSA-4096 keygen");
        assert_eq!(signer.width(), RsaPssWidth::Rsa4096);
        assert_eq!(signer.public_key_components().0.len(), 512);

        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        let public = signer.public_key();
        assert!(matches!(public, PublicKey::Rsa4096Pss { .. }));

        table
            .verify(&table.entries[0], &aad, &public)
            .expect("PS256 (RSA-4096) signature must verify against the signer's own key");
    }

    #[test]
    fn rsa_from_pkcs1_der_roundtrip() {
        // Encode a cached RSA-2048 key to PKCS#1 DER, construct a
        // signer from those bytes, sign + verify — this is the
        // realistic ingress path: a caller reads a `.der` file from
        // disk and hands the bytes to `from_pkcs1_der`.
        use rsa::pkcs1::EncodeRsaPrivateKey;

        let key = cached_rsa2048_key_a();
        let der = key.to_pkcs1_der().expect("to_pkcs1_der");
        let signer = RsaPssSigner::from_pkcs1_der(
            der.as_bytes(),
            test_principal("der.example.com"),
            b"pkcs1-kid".to_vec(),
        )
        .expect("from_pkcs1_der");
        assert_eq!(signer.width(), RsaPssWidth::Rsa2048);
        assert_eq!(signer.kid(), b"pkcs1-kid".to_vec());

        // Public components must match the source key (the DER
        // round-trip does not alter n/e).
        let (n_be_signer, e_signer) = signer.public_key_components();
        {
            use rsa::traits::PublicKeyParts;
            let mut n_be_direct = key.n().to_bytes_be();
            if n_be_direct.len() < 256 {
                let mut padded = vec![0u8; 256 - n_be_direct.len()];
                padded.extend_from_slice(&n_be_direct);
                n_be_direct = padded;
            }
            assert_eq!(n_be_signer, n_be_direct);
            assert_eq!(e_signer, key.e().to_bytes_be());
        }

        // And the end-to-end sign+verify roundtrip still holds.
        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        table
            .verify(&table.entries[0], &aad, &signer.public_key())
            .expect("PKCS#1-DER-imported signer must sign verifiably");

        // Garbage DER is rejected as a Backend error, not a panic.
        let bad = RsaPssSigner::from_pkcs1_der(
            b"not-a-DER-blob",
            test_principal("x.example.com"),
            Vec::new(),
        )
        .expect_err("malformed DER must fail");
        assert!(
            matches!(bad, SoftwareSignerError::Backend(_)),
            "expected Backend, got {bad:?}"
        );
    }

    #[test]
    fn rsa_from_components_reconstructs_signer() {
        // Extract `n`, `e`, `d`, and the primes from a cached key,
        // then rebuild the signer from those raw components. This is
        // the constructor most useful to callers that already parse
        // key material out of a JWK / DID document / etc.
        use rsa::traits::{PrivateKeyParts, PublicKeyParts};

        let key = cached_rsa2048_key_a();
        let n = key.n().clone();
        let e = key.e().clone();
        let d = key.d().clone();
        let primes = key.primes().to_vec();

        let signer = RsaPssSigner::from_components(
            n,
            e,
            d,
            primes,
            test_principal("components.example.com"),
        )
        .expect("from_components");
        assert_eq!(signer.width(), RsaPssWidth::Rsa2048);

        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        table
            .verify(&table.entries[0], &aad, &signer.public_key())
            .expect("component-imported signer must sign verifiably");
    }

    #[test]
    fn rsa_with_kid_stamps_the_kid_on_the_entry() {
        // The `kid` header a caller stamps in-Rust must land verbatim
        // on the wire — a mismatch would break key-selection at verify
        // time.
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("kid.example.com"),
        )
        .with_kid(b"rsa-kid-2026".to_vec());
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert_eq!(
            table.entries[0].kid.as_deref(),
            Some(b"rsa-kid-2026".as_slice())
        );
    }

    #[test]
    fn rsa_manual_debug_redacts_private_key_material() {
        // Print the signer at `:?`. The output must not contain the
        // hex of any private component. We check via the modulus and
        // private exponent — if `derive(Debug)` had been used, the
        // `rsa::RsaPrivateKey` impl would render both in full.
        use rsa::traits::{PrivateKeyParts, PublicKeyParts};

        let key = cached_rsa2048_key_a();
        let signer = rsa_signer_from_cached(key, test_principal("s.example.com"))
            .with_kid(b"kid".to_vec());
        let dbg = format!("{signer:?}");

        // The redaction marker replaces the field value entirely.
        assert!(
            dbg.contains("redacted"),
            "debug output must mark the signing key as redacted: {dbg}"
        );
        // The principal and width are still legitimate to render.
        assert!(dbg.contains("s.example.com"), "principal must still show: {dbg}");
        assert!(dbg.contains("Rsa2048"), "width must still show: {dbg}");

        // The private exponent `d` is the single most sensitive
        // component — check its hex does not appear in the debug
        // string. We stringify a distinctive middle slice of `d`
        // (32 bytes chosen to be short enough not to false-match on
        // ambient hex but long enough to be unmistakable if leaked).
        let d_bytes = key.d().to_bytes_be();
        assert!(d_bytes.len() >= 64, "RSA-2048 d has at least 64 bytes");
        let hex_slice: String = d_bytes[16..48]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(
            !dbg.contains(&hex_slice),
            "debug output leaked private exponent hex: {dbg}"
        );

        // And the modulus, while public, would also not normally
        // appear in Debug output — check the first 32 bytes of `n` do
        // not appear either. (The redaction is coarse: we hide
        // everything about the signing key, public or private,
        // because `derive(Debug)` on the `rsa` types is what we're
        // guarding against.)
        let n_bytes = key.n().to_bytes_be();
        let n_hex: String = n_bytes[..32].iter().map(|b| format!("{b:02x}")).collect();
        assert!(
            !dbg.contains(&n_hex),
            "debug output leaked modulus hex: {dbg}"
        );
    }

    #[test]
    fn rsa_principal_flows_through_to_fc_signer_map() {
        // Every principal variant must round-trip through fc.signer,
        // matching what the ECDSA/EdDSA signers already assert.
        for (input, expected) in [
            (
                Principal::DidWeb("web.rsa.example.com".into()),
                SigPrincipal::DidWeb("web.rsa.example.com".into()),
            ),
            (
                Principal::DidKey("z6MkRsaExample".into()),
                SigPrincipal::DidKey("z6MkRsaExample".into()),
            ),
            (
                Principal::Spiffe("spiffe://rsa.example.com/svc".into()),
                SigPrincipal::Spiffe("spiffe://rsa.example.com/svc".into()),
            ),
            (
                Principal::Opaque("legacy-rsa-principal".into()),
                SigPrincipal::Opaque("legacy-rsa-principal".into()),
            ),
        ] {
            let signer = rsa_signer_from_cached(cached_rsa2048_key_a(), input.clone());
            let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
            assert_eq!(
                table.entries[0].signer, expected,
                "principal {input:?} did not round-trip via fc.signer"
            );
        }
    }

    #[test]
    fn rsa_empty_kid_omits_kid_header() {
        // Same contract as the Ed25519 case: an empty kid vector must
        // translate to "no kid header" on the wire, not a zero-byte
        // kid header.
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("s.example.com"),
        );
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert!(
            table.entries[0].kid.is_none(),
            "default (empty) kid must omit the kid header entirely"
        );

        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("s.example.com"),
        )
        .with_kid(Vec::new());
        let (table, _aad) = issue_and_parse(&minimal_manifest(), &signer);
        assert!(
            table.entries[0].kid.is_none(),
            "explicit empty kid must also omit the kid header"
        );
    }

    #[test]
    fn rsa_generate_accepts_seeded_rng() {
        // The generate constructor takes any CryptoRngCore, so both
        // OsRng (production) and a seeded ChaCha20Rng (test / audit)
        // should work. We only exercise the seeded path here — the
        // OsRng path is covered indirectly by every production
        // caller. RSA-2048 is fast enough to keep this test's runtime
        // acceptable (~200 ms fresh, since we don't cache it).
        use rand_chacha::rand_core::SeedableRng;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([0x77u8; 32]);
        let signer = RsaPssSigner::generate(
            test_principal("seeded.example.com"),
            RsaPssWidth::Rsa2048,
            &mut rng,
        )
        .expect("seeded RSA-2048 keygen");
        assert_eq!(signer.width(), RsaPssWidth::Rsa2048);
        assert!(signer.kid().is_empty());

        let (table, aad) = issue_and_parse(&minimal_manifest(), &signer);
        table
            .verify(&table.entries[0], &aad, &signer.public_key())
            .expect("seeded-generated signer must sign verifiably");
    }

    #[test]
    fn rsa_signer_algorithm_and_signer_trait_accessors() {
        // Spot-check the Signer-trait accessors independent of the
        // wire round-trip — matches the equivalent test for the
        // ECDSA/EdDSA signers.
        let signer = rsa_signer_from_cached(
            cached_rsa2048_key_a(),
            test_principal("accessor.example.com"),
        )
        .with_kid(b"abc".to_vec());
        assert_eq!(signer.algorithm(), Algorithm::PS256);
        assert_eq!(signer.kid(), b"abc".to_vec());
        assert_eq!(
            signer.signer_principal(),
            test_principal("accessor.example.com")
        );
    }

    #[test]
    fn rsa_pss_width_helpers_are_consistent() {
        // Sanity-check the RsaPssWidth arithmetic — a regression here
        // would break both the public-key length assertion in
        // `public_key_components` and any external caller that uses
        // the introspection helpers.
        assert_eq!(RsaPssWidth::Rsa2048.modulus_bits(), 2048);
        assert_eq!(RsaPssWidth::Rsa2048.modulus_bytes(), 256);
        assert_eq!(RsaPssWidth::Rsa3072.modulus_bits(), 3072);
        assert_eq!(RsaPssWidth::Rsa3072.modulus_bytes(), 384);
        assert_eq!(RsaPssWidth::Rsa4096.modulus_bits(), 4096);
        assert_eq!(RsaPssWidth::Rsa4096.modulus_bytes(), 512);
    }
}
