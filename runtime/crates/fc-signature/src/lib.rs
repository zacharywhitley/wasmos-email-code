//! FortuneCookie signature-table parsing and verification.
//!
//! Normative reference: FC-0006 (Signature and Evidence Model).
//!
//! This crate consumes the `COSE_Sign_Tagged` bytes produced by
//! [`fc_artifact`] and yields a [`SignatureTable`] whose entries carry
//! the FortuneCookie-specific protected-header fields (`alg`, `kid`,
//! `fc.signer`, `fc.issued-at`) already extracted.
//!
//! Cryptographic verification is provided by [`SignatureTable::verify`]
//! for the algorithms FC-0006 registers at revision 0.1:
//!
//! * `EdDSA` (Ed25519) via `ed25519-dalek`,
//! * `ES256` (ECDSA on P-256 with SHA-256) via `p256`,
//! * `ES384` (ECDSA on P-384 with SHA-384) via `p384`,
//! * `PS256` (RSASSA-PSS with SHA-256, MGF1-SHA-256, salt length equal
//!   to the digest length) via `rsa`. Accepted modulus widths are 2048,
//!   3072, and 4096 bits — see [`PublicKey::Rsa2048Pss`] and siblings.
//!
//! Callers pass raw-bytes public keys via [`PublicKey`]; PEM/DER parsing
//! is deliberately not this crate's concern — the trust configuration
//! that owns keys will already have decoded them.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use ciborium::Value;
use coset::{
    iana, Algorithm as CoseAlg, CoseSign, Label, RegisteredLabelWithPrivate,
    TaggedCborSerializable,
};
// `ed25519_dalek::Verifier` is a re-export of the `signature::Verifier`
// trait; bringing it into scope lets `.verify(...)` resolve on both
// `ed25519_dalek::VerifyingKey` and `p256`/`p384`'s `VerifyingKey`,
// which all implement the same trait. Importing it once suffices.
use ed25519_dalek::Verifier as _;
use thiserror::Error;

/// The custom-label text used by FC-0006 for the signer principal.
pub const SIGNER_LABEL: &str = "fc.signer";

/// The custom-label text used by FC-0006 for the signer-supplied
/// POSIX timestamp.
pub const ISSUED_AT_LABEL: &str = "fc.issued-at";

/// COSE protected-header integer label for RFC 9360 `x5chain` — an
/// ordered chain of X.509 certificates, end-entity first.
pub const HEADER_LABEL_X5CHAIN: i64 = 33;

/// COSE protected-header integer label FC-0006 reserves for a Sigstore
/// Rekor inclusion-proof envelope. Sits inside the COSE private-use
/// range (< -65536) so it will not collide with future IANA
/// assignments.
pub const HEADER_LABEL_REKOR: i64 = -65_537;

/// COSE protected-header integer label FC-0006 reserves for a TPM
/// attestation blob. Also in the COSE private-use range.
pub const HEADER_LABEL_TPM: i64 = -65_538;

/// `EvidenceEntry::kind` for an RFC 9360 `x5chain` payload.
pub const EVIDENCE_KIND_X5CHAIN: &str = "x5chain";

/// `EvidenceEntry::kind` for a Rekor inclusion proof.
pub const EVIDENCE_KIND_REKOR: &str = "rekor-inclusion";

/// `EvidenceEntry::kind` for a TPM attestation.
pub const EVIDENCE_KIND_TPM: &str = "tpm-attestation";

/// `EvidenceEntry::kind` marking that a chain-validating principal
/// resolver (e.g. the PKCS#11-backed resolver from FC-0022) walked
/// the certificate chain during `resolve()` and every signature from
/// the leaf up to the configured trust anchor verified.
///
/// Populated by chain-validating resolvers; surfaced to guests via
/// `fortunecookie:evidence` `get-evidence`. Informational only — the
/// runtime is authoritative on verification pass/fail; a guest MUST
/// NOT treat presence of this entry as a substitute for the
/// runtime's own admission decision.
pub const EVIDENCE_CERT_CHAIN_VERIFIED: &str = "cert-chain-verified";

/// `EvidenceEntry::kind` carrying the leaf certificate Subject DN as
/// RFC 4514 text (e.g. `"CN=svc.example.com,O=Example,C=US"`).
///
/// Populated by chain-validating resolvers (e.g. the PKCS#11-backed
/// resolver from FC-0022); surfaced to guests via
/// `fortunecookie:evidence` `get-evidence`. Informational only — the
/// runtime is authoritative on verification pass/fail.
pub const EVIDENCE_CERT_CHAIN_LEAF_SUBJECT: &str = "cert-chain-leaf-subject";

/// `EvidenceEntry::kind` carrying the leaf certificate Issuer DN as
/// RFC 4514 text.
///
/// Populated by chain-validating resolvers (e.g. the PKCS#11-backed
/// resolver from FC-0022); surfaced to guests via
/// `fortunecookie:evidence` `get-evidence`. Informational only — the
/// runtime is authoritative on verification pass/fail.
pub const EVIDENCE_CERT_CHAIN_LEAF_ISSUER: &str = "cert-chain-leaf-issuer";

/// `EvidenceEntry::kind` carrying the SHA-256 fingerprint of the
/// root certificate the chain terminated at (the trust anchor).
///
/// Populated by chain-validating resolvers (e.g. the PKCS#11-backed
/// resolver from FC-0022); surfaced to guests via
/// `fortunecookie:evidence` `get-evidence`. Informational only — the
/// runtime is authoritative on verification pass/fail; a guest MAY
/// use the fingerprint to compare against a locally-pinned root set,
/// but SHOULD NOT treat matching as an authorization decision on its
/// own.
pub const EVIDENCE_CERT_CHAIN_ROOT_FINGERPRINT: &str = "cert-chain-root-fingerprint";

/// `EvidenceEntry::kind` carrying the total certificate count in the
/// validated chain, including both the leaf and the root.
///
/// Populated by chain-validating resolvers (e.g. the PKCS#11-backed
/// resolver from FC-0022); surfaced to guests via
/// `fortunecookie:evidence` `get-evidence`. Informational only — the
/// runtime is authoritative on verification pass/fail.
pub const EVIDENCE_CERT_CHAIN_LENGTH: &str = "cert-chain-length";

/// A parsed signature table extracted from a `COSE_Sign_Tagged` blob.
///
/// The [`entries`](Self::entries) field preserves the on-wire order —
/// FC-0006 defines the numeric `signature-id` exposed to constraint
/// components as the 0-based index into that array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureTable {
    /// One entry per `COSE_Signature` in the input, preserved in order.
    pub entries: Vec<SignatureEntry>,
    /// The COSE payload — the canonical CBOR encoding of the signed
    /// manifest (FC-0002 § Canonical signed payload).
    pub payload: Vec<u8>,
    /// Verbatim CBOR bytes of the `COSE_Sign` body-level protected
    /// header. FC-0006 leaves body-level protected headers empty, so
    /// this is typically an empty vector, but the on-wire bytes are
    /// preserved because the RFC 9052 §4.4 `Sig_structure` requires the
    /// exact bytes that appeared on the wire — deterministic re-encoding
    /// is not guaranteed by every producer.
    pub body_protected_bytes: Vec<u8>,
}

/// A single `COSE_Signature` entry with its FortuneCookie-specific
/// headers extracted for the caller's convenience.
///
/// [`protected_header_bytes`](Self::protected_header_bytes) is retained
/// verbatim because reconstructing the COSE `Sig_structure` for
/// verification requires the exact wire bytes of the protected header,
/// not a re-encoded equivalent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureEntry {
    /// COSE algorithm, restricted to the four registered by FC-0006 at
    /// revision 0.1.
    pub algorithm: Algorithm,
    /// The `kid` protected-header value, if present.
    pub kid: Option<Vec<u8>>,
    /// The signer principal parsed from `fc.signer`.
    pub signer: Principal,
    /// The signer-supplied POSIX time from `fc.issued-at`, if present.
    pub issued_at: Option<i64>,
    /// Raw signature bytes.
    pub signature: Vec<u8>,
    /// Verbatim CBOR bytes of the protected header. Required verbatim
    /// when reconstructing the COSE `Sig_structure` — deterministic
    /// re-encoding is not guaranteed by every producer.
    pub protected_header_bytes: Vec<u8>,
    /// Ancillary evidence carried in the protected header beyond the
    /// FC-0006 identity fields — X.509 chains, transparency-log inclusion
    /// proofs, TPM attestations, and any unrecognised numeric header.
    /// Preserves the on-wire order for the same reason `entries` does:
    /// callers may want to expose an evidence-id derived from position.
    pub evidence: Vec<EvidenceEntry>,
}

/// A single piece of ancillary evidence extracted from a
/// `COSE_Signature` protected header.
///
/// FC-0006 recognises three evidence classes by protected-header label:
///
/// * `x5chain` (RFC 9360, label `33`) — an ordered chain of DER-encoded
///   X.509 certificates, end-entity first. [`data`](Self::data) is the
///   CBOR array carrying that chain, re-encoded from the parsed
///   representation.
/// * `rekor-inclusion` (private-use label `-65537`) — a Sigstore Rekor
///   inclusion-proof envelope. [`data`](Self::data) is the CBOR
///   encoding of the value that appeared in the header.
/// * `tpm-attestation` (private-use label `-65538`) — a TPM quote /
///   attestation blob. [`data`](Self::data) is the CBOR encoding of the
///   value that appeared in the header.
///
/// Any other numeric protected-header label — that is, one that isn't
/// consumed by coset as a generic COSE header and isn't in the reserved
/// FC-0006 set (`fc.signer`, `fc.issued-at`, `alg`, `kid`, `33`, `-65537`,
/// `-65538`) — is surfaced with [`kind`](Self::kind) set to
/// `cose-header-<N>`, where `N` is the label's signed-integer value. This
/// gives forward-compatibility for signers that stamp future evidence
/// classes before FC-0006 registers them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceEntry {
    /// Short slug identifying the evidence class. See the type-level
    /// documentation for the exact set of recognised values.
    pub kind: String,
    /// CBOR-encoded evidence payload. The exact wire semantics are
    /// documented per-kind on the type-level comment.
    pub data: Vec<u8>,
}

/// COSE algorithms accepted by FC-0006 at revision 0.1.
///
/// The RFC 9053 registered algorithm identifiers are attached to each
/// variant in the doc-comment. Any other value on the wire is a
/// [`SignatureError::UnsupportedAlgorithm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    /// `EdDSA` (Ed25519). COSE alg id `-8`. Recommended default.
    EdDSA,
    /// `ES256` — ECDSA on P-256 with SHA-256. COSE alg id `-7`.
    ES256,
    /// `ES384` — ECDSA on P-384 with SHA-384. COSE alg id `-35`.
    ES384,
    /// `PS256` — RSA-PSS with SHA-256. COSE alg id `-37`.
    PS256,
}

/// Signer principal — one of the shapes defined in FC-0003.
///
/// The rendered form (`did:web:auth.example.com`,
/// `spiffe://…`, …) is *not* stored here; the inner `String` carries
/// only the `"value"` field from the `fc.signer` header. Callers that
/// need a canonical text rendering should re-assemble it from the
/// variant's discriminant plus the inner string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// `did:web` principal (e.g. `did:web:auth.example.com`).
    DidWeb(String),
    /// `did:key` principal.
    DidKey(String),
    /// SPIFFE workload identity.
    Spiffe(String),
    /// Runtime-specific opaque principal (discouraged by FC-0003).
    Opaque(String),
}

/// A public key wrapper the caller passes in from their trust
/// configuration.
///
/// Only raw-bytes forms are accepted here — PEM, DER, JWK, and DID
/// document resolution are the caller's problem. This keeps
/// `fc-signature` free of X.509/ASN.1 dependencies while still supporting
/// every algorithm FC-0006 registers at revision 0.1.
///
/// The expected wire formats are:
///
/// * [`PublicKey::Ed25519`] — the 32-byte compressed Edwards-point form
///   (RFC 8032 §5.1.5).
/// * [`PublicKey::P256`] — the SEC1 uncompressed point encoding
///   `0x04 || X || Y` (65 bytes).
/// * [`PublicKey::P384`] — the SEC1 uncompressed point encoding
///   `0x04 || X || Y` (97 bytes).
/// * [`PublicKey::Rsa2048Pss`], [`PublicKey::Rsa3072Pss`],
///   [`PublicKey::Rsa4096Pss`] — the modulus `n_be` as a big-endian
///   byte string of exactly the modulus width (256 / 384 / 512 bytes)
///   and the public exponent `e` as a big-endian byte string (typically
///   3 bytes for `0x010001`). Widths outside {2048, 3072, 4096} bits
///   are rejected on verify with [`SignatureError::PublicKeyParse`].
#[derive(Debug, Clone)]
pub enum PublicKey {
    /// Raw 32-byte Ed25519 public key.
    Ed25519([u8; 32]),
    /// Uncompressed SEC1 point for a NIST P-256 public key
    /// (`0x04 || X || Y`, 65 bytes).
    P256(Vec<u8>),
    /// Uncompressed SEC1 point for a NIST P-384 public key
    /// (`0x04 || X || Y`, 97 bytes).
    P384(Vec<u8>),
    /// RSA-2048 public key for RSASSA-PSS with SHA-256 (PS256). The
    /// modulus `n_be` MUST be exactly 256 bytes; a shorter or longer
    /// buffer yields [`SignatureError::PublicKeyParse`] on verify.
    Rsa2048Pss {
        /// Big-endian modulus, exactly 256 bytes.
        n_be: Vec<u8>,
        /// Big-endian public exponent (typically 3 bytes for `0x010001`).
        e: Vec<u8>,
    },
    /// RSA-3072 public key for RSASSA-PSS with SHA-256 (PS256). The
    /// modulus `n_be` MUST be exactly 384 bytes.
    Rsa3072Pss {
        /// Big-endian modulus, exactly 384 bytes.
        n_be: Vec<u8>,
        /// Big-endian public exponent.
        e: Vec<u8>,
    },
    /// RSA-4096 public key for RSASSA-PSS with SHA-256 (PS256). The
    /// modulus `n_be` MUST be exactly 512 bytes.
    Rsa4096Pss {
        /// Big-endian modulus, exactly 512 bytes.
        n_be: Vec<u8>,
        /// Big-endian public exponent.
        e: Vec<u8>,
    },
}

impl PublicKey {
    /// Return `true` iff this key material is compatible with the given
    /// COSE algorithm.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_signature::{Algorithm, PublicKey};
    /// let key = PublicKey::Ed25519([0u8; 32]);
    /// assert!(key.matches_algorithm(Algorithm::EdDSA));
    /// assert!(!key.matches_algorithm(Algorithm::ES256));
    /// ```
    pub fn matches_algorithm(&self, alg: Algorithm) -> bool {
        matches!(
            (self, alg),
            (PublicKey::Ed25519(_), Algorithm::EdDSA)
                | (PublicKey::P256(_), Algorithm::ES256)
                | (PublicKey::P384(_), Algorithm::ES384)
                | (PublicKey::Rsa2048Pss { .. }, Algorithm::PS256)
                | (PublicKey::Rsa3072Pss { .. }, Algorithm::PS256)
                | (PublicKey::Rsa4096Pss { .. }, Algorithm::PS256)
        )
    }

    /// Short human-readable curve/family label used in error messages.
    /// Kept as `&'static str` so it can flow through `SignatureError`
    /// without allocation.
    fn family_name(&self) -> &'static str {
        match self {
            PublicKey::Ed25519(_) => "Ed25519",
            PublicKey::P256(_) => "P-256",
            PublicKey::P384(_) => "P-384",
            PublicKey::Rsa2048Pss { .. } => "RSA-2048",
            PublicKey::Rsa3072Pss { .. } => "RSA-3072",
            PublicKey::Rsa4096Pss { .. } => "RSA-4096",
        }
    }
}

/// Errors surfaced while parsing or verifying a signature table.
#[derive(Debug, Error)]
pub enum SignatureError {
    /// Underlying COSE decode failure.
    ///
    /// The wrapped string is `coset::CoseError`'s [`Display`] rendering;
    /// coset's error type is not re-exported to keep this crate's error
    /// surface stable across coset minor bumps.
    ///
    /// [`Display`]: core::fmt::Display
    #[error("COSE decode: {0}")]
    CoseDecode(String),

    /// A required protected header (`alg` or `fc.signer`) was absent.
    #[error("missing required protected header: {0}")]
    MissingRequiredHeader(&'static str),

    /// The `alg` protected header names an algorithm FC-0006 does not
    /// accept at revision 0.1.
    #[error("unsupported COSE algorithm: {0}")]
    UnsupportedAlgorithm(String),

    /// The `fc.signer` protected header was structurally invalid — not
    /// a two-entry map, or a required field was missing / of the wrong
    /// CBOR type.
    #[error("malformed fc.signer header: {0}")]
    MalformedSigner(&'static str),

    /// The `fc.signer` principal named a `type` FC-0003 does not
    /// define.
    #[error("unknown signer principal type: {0}")]
    UnknownSignerType(String),

    /// The `fc.issued-at` protected header was not a signed integer, or
    /// its value did not fit in `i64`.
    #[error("malformed fc.issued-at header: {0}")]
    MalformedIssuedAt(&'static str),

    /// The COSE_Sign structure had no payload (detached payloads are
    /// not accepted at this revision).
    #[error("COSE payload absent — detached payloads are not supported")]
    MissingPayload,

    /// The COSE_Sign structure carried an empty `signatures` array.
    #[error("signature table is empty")]
    EmptySignatureTable,

    /// The public key does not match the algorithm named on the
    /// signature entry.
    ///
    /// This is intentionally a distinct error from
    /// [`Self::VerificationFailed`]: a mismatched key is a callsite
    /// bug (the caller resolved the wrong key material), not evidence
    /// of tampering, and callers may want to retry with a different
    /// key. The variant carries only the algorithm and a static curve
    /// family label — never key bytes.
    #[error("algorithm/key mismatch: signature is {sig:?}, public key is {key}")]
    AlgorithmKeyMismatch {
        /// The algorithm named in the signature's protected header.
        sig: Algorithm,
        /// The family of the public key the caller supplied
        /// (`"Ed25519"`, `"P-256"`, `"P-384"`).
        key: &'static str,
    },

    /// A public-key byte string was structurally invalid (wrong length,
    /// not on the curve, malformed encoding, …).
    ///
    /// The wrapped message is the underlying library's rendering; it
    /// SHALL NOT contain key material.
    #[error("public key parse: {0}")]
    PublicKeyParse(String),

    /// Cryptographic verification failed.
    ///
    /// The wrapped message is a short human-readable reason (e.g. the
    /// signature length was wrong, or the underlying library rejected
    /// the signature). It SHALL NOT contain key material or a decoded
    /// signature — logging the message must be safe.
    #[error("verification failed: {0}")]
    VerificationFailed(String),
}

impl SignatureTable {
    /// Parse a `COSE_Sign_Tagged` byte slice — typically the
    /// [`fc_artifact::Envelope::cose_sign_bytes`] value — into a
    /// structured signature table.
    ///
    /// This function performs no cryptographic verification. It
    /// validates only that:
    ///
    /// * the input is a well-formed `COSE_Sign_Tagged` structure (CBOR
    ///   tag 98),
    /// * a payload is attached,
    /// * the `signatures` array is non-empty,
    /// * every entry carries an `alg` and an `fc.signer`,
    /// * every `alg` is one of the four algorithms registered at
    ///   FC-0006 revision 0.1.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use fc_signature::SignatureTable;
    /// let cose_bytes: Vec<u8> = std::fs::read("cose.bin").unwrap();
    /// let table = SignatureTable::parse(&cose_bytes).unwrap();
    /// for entry in &table.entries {
    ///     println!("{:?} by {:?}", entry.algorithm, entry.signer);
    /// }
    /// ```
    pub fn parse(cose_bytes: &[u8]) -> Result<Self, SignatureError> {
        let cose_sign = CoseSign::from_tagged_slice(cose_bytes)
            .map_err(|e| SignatureError::CoseDecode(e.to_string()))?;
        let payload = cose_sign
            .payload
            .clone()
            .ok_or(SignatureError::MissingPayload)?;
        if cose_sign.signatures.is_empty() {
            return Err(SignatureError::EmptySignatureTable);
        }
        // `ProtectedHeader::from_cbor_bstr` always populates
        // `original_data` for wire-parsed inputs (even for the empty
        // short-cut). `unwrap_or_default()` is defensive against the
        // (impossible-in-practice) `None` case rather than a real code
        // path.
        let body_protected_bytes = cose_sign.protected.original_data.clone().unwrap_or_default();
        let mut entries = Vec::with_capacity(cose_sign.signatures.len());
        for sig in cose_sign.signatures {
            entries.push(parse_entry(sig)?);
        }
        Ok(Self {
            entries,
            payload,
            body_protected_bytes,
        })
    }

    /// Verify the signature bytes on `entry` against `public_key`, using
    /// `external_aad` (see FC-0002 § External AAD).
    ///
    /// The exact steps performed are, in order:
    ///
    /// 1. Reject with [`SignatureError::AlgorithmKeyMismatch`] if the
    ///    algorithm on `entry` and the family of `public_key` disagree.
    /// 2. Reconstruct the RFC 9052 §4.4 `Sig_structure`:
    ///
    ///    ```text
    ///    Sig_structure = [
    ///        "Signature",
    ///        body_protected  = <self.body_protected_bytes>,
    ///        sign_protected  = <entry.protected_header_bytes>,
    ///        external_aad    = <external_aad>,
    ///        payload         = <self.payload>,
    ///    ]
    ///    ```
    ///
    ///    Serialise it as canonical CBOR.
    /// 3. Dispatch to the per-algorithm verifier: `EdDSA` uses
    ///    `ed25519-dalek`, `ES256` uses `p256`, `ES384` uses `p384`,
    ///    `PS256` uses `rsa` (RSASSA-PSS with SHA-256, MGF1-SHA-256,
    ///    salt length equal to the digest length).
    /// 4. Map every failure to [`SignatureError::VerificationFailed`]
    ///    with a short human-readable reason that does *not* echo key
    ///    or signature bytes.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use fc_artifact::{external_aad, ENVELOPE_VERSION_1};
    /// use fc_signature::{PublicKey, SignatureTable};
    /// # let cose_bytes: Vec<u8> = vec![];
    /// # let key_bytes = [0u8; 32];
    /// let table = SignatureTable::parse(&cose_bytes).unwrap();
    /// let aad = external_aad(ENVELOPE_VERSION_1);
    /// let key = PublicKey::Ed25519(key_bytes);
    /// table.verify(&table.entries[0], &aad, &key).unwrap();
    /// ```
    pub fn verify(
        &self,
        entry: &SignatureEntry,
        external_aad: &[u8],
        public_key: &PublicKey,
    ) -> Result<(), SignatureError> {
        // 1. Reject algorithm/key mismatches up-front so we don't
        //    accidentally attempt cross-curve verification.
        if !public_key.matches_algorithm(entry.algorithm) {
            return Err(SignatureError::AlgorithmKeyMismatch {
                sig: entry.algorithm,
                key: public_key.family_name(),
            });
        }

        // 2. Reconstruct Sig_structure.
        let tbs = build_sig_structure(
            &self.body_protected_bytes,
            &entry.protected_header_bytes,
            external_aad,
            &self.payload,
        );

        // 3. Dispatch by algorithm.
        match (entry.algorithm, public_key) {
            (Algorithm::EdDSA, PublicKey::Ed25519(key_bytes)) => verify_ed25519(
                key_bytes,
                &entry.signature,
                &tbs,
            ),
            (Algorithm::ES256, PublicKey::P256(key_bytes)) => {
                verify_es256(key_bytes, &entry.signature, &tbs)
            }
            (Algorithm::ES384, PublicKey::P384(key_bytes)) => {
                verify_es384(key_bytes, &entry.signature, &tbs)
            }
            (Algorithm::PS256, PublicKey::Rsa2048Pss { n_be, e }) => {
                verify_ps256(n_be, e, 256, &entry.signature, &tbs)
            }
            (Algorithm::PS256, PublicKey::Rsa3072Pss { n_be, e }) => {
                verify_ps256(n_be, e, 384, &entry.signature, &tbs)
            }
            (Algorithm::PS256, PublicKey::Rsa4096Pss { n_be, e }) => {
                verify_ps256(n_be, e, 512, &entry.signature, &tbs)
            }
            // Any other pairing was already rejected by
            // `matches_algorithm` above.
            _ => unreachable!("algorithm/key mismatch is checked above"),
        }
    }
}

/// Build the RFC 9052 §4.4 `Sig_structure` for the `"Signature"`
/// context.
///
/// We assemble the array ourselves rather than reach for
/// [`coset::sig_structure_data`] because:
///
/// * we already hold the exact wire bytes of both protected headers, so
///   there is no need to re-parse them into `coset::ProtectedHeader`
///   just to have `cbor_bstr()` hand back the same bytes,
/// * this keeps the Sig_structure builder ciborium-only, which
///   removes any risk of a `coset` header round-trip changing bytes
///   that were originally not produced by `coset` (deterministic
///   re-encoding is not universal across COSE producers).
fn build_sig_structure(
    body_protected_bytes: &[u8],
    sign_protected_bytes: &[u8],
    external_aad: &[u8],
    payload: &[u8],
) -> Vec<u8> {
    let arr = Value::Array(vec![
        Value::Text("Signature".to_string()),
        Value::Bytes(body_protected_bytes.to_vec()),
        Value::Bytes(sign_protected_bytes.to_vec()),
        Value::Bytes(external_aad.to_vec()),
        Value::Bytes(payload.to_vec()),
    ]);
    // The array has five items with byte-string and text leaves — a
    // shape ciborium always serialises successfully; a serialise error
    // here would indicate an OOM condition on the (in-memory) writer
    // and is not recoverable at this layer.
    let mut out = Vec::new();
    ciborium::ser::into_writer(&arr, &mut out).expect("Sig_structure serialisation");
    out
}

fn verify_ed25519(
    key_bytes: &[u8; 32],
    signature_bytes: &[u8],
    tbs: &[u8],
) -> Result<(), SignatureError> {
    let vk = ed25519_dalek::VerifyingKey::from_bytes(key_bytes)
        .map_err(|e| SignatureError::PublicKeyParse(e.to_string()))?;
    let sig = ed25519_dalek::Signature::from_slice(signature_bytes).map_err(|_| {
        SignatureError::VerificationFailed("Ed25519 signature must be 64 bytes".to_string())
    })?;
    vk.verify(tbs, &sig).map_err(|_| {
        SignatureError::VerificationFailed(
            "Ed25519 signature did not verify against the supplied key".to_string(),
        )
    })
}

fn verify_es256(
    key_bytes: &[u8],
    signature_bytes: &[u8],
    tbs: &[u8],
) -> Result<(), SignatureError> {
    let vk = p256::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
        .map_err(|e| SignatureError::PublicKeyParse(e.to_string()))?;
    // RFC 9053 §2.1: ECDSA COSE signatures are the concatenation of the
    // fixed-width `r` and `s` scalars — no DER wrapper.
    let sig = p256::ecdsa::Signature::from_slice(signature_bytes).map_err(|_| {
        SignatureError::VerificationFailed(
            "ES256 signature must be the 64-byte r||s concatenation".to_string(),
        )
    })?;
    vk.verify(tbs, &sig).map_err(|_| {
        SignatureError::VerificationFailed(
            "ES256 signature did not verify against the supplied key".to_string(),
        )
    })
}

fn verify_es384(
    key_bytes: &[u8],
    signature_bytes: &[u8],
    tbs: &[u8],
) -> Result<(), SignatureError> {
    let vk = p384::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
        .map_err(|e| SignatureError::PublicKeyParse(e.to_string()))?;
    let sig = p384::ecdsa::Signature::from_slice(signature_bytes).map_err(|_| {
        SignatureError::VerificationFailed(
            "ES384 signature must be the 96-byte r||s concatenation".to_string(),
        )
    })?;
    p384::ecdsa::signature::Verifier::verify(&vk, tbs, &sig).map_err(|_| {
        SignatureError::VerificationFailed(
            "ES384 signature did not verify against the supplied key".to_string(),
        )
    })
}

/// Verify a PS256 (RSASSA-PSS with SHA-256, MGF1-SHA-256, salt length
/// equal to the digest length) signature against the modulus `n_be`
/// and exponent `e_be`.
///
/// `expected_modulus_bytes` fixes the modulus width — 256, 384, or 512
/// bytes for RSA-2048/3072/4096 respectively. A mismatch surfaces as
/// [`SignatureError::PublicKeyParse`]: it is a callsite mistake, not
/// evidence of a bad signature, so the caller can retry with the
/// correctly-sized buffer.
///
/// The `rsa` crate's PSS verifier internally applies SHA-256 to `tbs`
/// and validates the salt length (default = digest length = 32), so the
/// caller MUST pass the raw Sig_structure bytes — not a pre-hash.
fn verify_ps256(
    n_be: &[u8],
    e_be: &[u8],
    expected_modulus_bytes: usize,
    signature_bytes: &[u8],
    tbs: &[u8],
) -> Result<(), SignatureError> {
    use rsa::pss::{Signature as PssSignature, VerifyingKey};
    use rsa::signature::Verifier as _;
    use rsa::{BigUint, RsaPublicKey};

    // Fail fast on a wrong-width modulus. This is intentionally a
    // PublicKeyParse (a caller bug) rather than a VerificationFailed
    // (evidence of tampering): the trust configuration handed us the
    // wrong bytes, not a forged signature.
    if n_be.len() != expected_modulus_bytes {
        return Err(SignatureError::PublicKeyParse(format!(
            "RSA-PSS modulus must be exactly {} bytes for the declared width, got {}",
            expected_modulus_bytes,
            n_be.len()
        )));
    }

    let n = BigUint::from_bytes_be(n_be);
    let e = BigUint::from_bytes_be(e_be);
    let rsa_public = RsaPublicKey::new(n, e)
        .map_err(|err| SignatureError::PublicKeyParse(err.to_string()))?;
    let verifying_key = VerifyingKey::<sha2::Sha256>::new(rsa_public);
    let sig = PssSignature::try_from(signature_bytes).map_err(|_| {
        SignatureError::VerificationFailed(
            "PS256 signature bytes were malformed".to_string(),
        )
    })?;
    verifying_key.verify(tbs, &sig).map_err(|_| {
        SignatureError::VerificationFailed(
            "PS256 signature did not verify against the supplied key".to_string(),
        )
    })
}

fn parse_entry(sig: coset::CoseSignature) -> Result<SignatureEntry, SignatureError> {
    let coset::CoseSignature {
        protected,
        unprotected: _,
        signature,
    } = sig;
    let coset::ProtectedHeader {
        original_data,
        header,
    } = protected;

    let alg_field = header
        .alg
        .as_ref()
        .ok_or(SignatureError::MissingRequiredHeader("alg"))?;
    let algorithm = map_algorithm(alg_field)?;

    // `Header::key_id` uses the empty vector as the sentinel for
    // "absent". FC-0006 leaves `kid` optional at the protocol level, so
    // absence is not an error here.
    let kid = if header.key_id.is_empty() {
        None
    } else {
        Some(header.key_id.clone())
    };

    // Custom labels ride under `Header::rest` — coset only surfaces the
    // integer-labelled Generic_Headers (alg, crit, content-type, kid,
    // iv, partial-iv, counter-signature) by name. That means:
    //
    // * `fc.signer` and `fc.issued-at` — both text labels — live here,
    // * `x5chain` (33), Rekor (-65537), TPM (-65538), and every
    //   as-yet-unregistered numeric header live here too, and
    // * anything else with a text label is currently silently ignored.
    //
    // Walking `rest` once suffices because we need the same iteration
    // for both identity fields and evidence extensions.
    let mut signer: Option<Principal> = None;
    let mut issued_at: Option<i64> = None;
    let mut evidence: Vec<EvidenceEntry> = Vec::new();
    for (label, value) in header.rest.iter() {
        match label {
            Label::Text(t) => {
                let text = t.as_str();
                if text == SIGNER_LABEL {
                    signer = Some(parse_principal(value)?);
                } else if text == ISSUED_AT_LABEL {
                    issued_at = Some(parse_issued_at(value)?);
                }
                // Unknown text labels are ignored — FC-0006 does not
                // define a forward-compat bucket for them and the
                // guest surface is numeric-labelled.
            }
            Label::Int(n) => {
                let kind = match *n {
                    HEADER_LABEL_X5CHAIN => EVIDENCE_KIND_X5CHAIN.to_string(),
                    HEADER_LABEL_REKOR => EVIDENCE_KIND_REKOR.to_string(),
                    HEADER_LABEL_TPM => EVIDENCE_KIND_TPM.to_string(),
                    other => format!("cose-header-{other}"),
                };
                evidence.push(EvidenceEntry {
                    kind,
                    data: encode_evidence_value(value),
                });
            }
        }
    }
    let signer = signer.ok_or(SignatureError::MissingRequiredHeader("fc.signer"))?;

    // `original_data` is Some for anything decoded from the wire, since
    // `ProtectedHeader::from_cbor_bstr` always populates it (even for
    // the empty-bstr short-cut).
    let protected_header_bytes = original_data.unwrap_or_default();

    Ok(SignatureEntry {
        algorithm,
        kid,
        signer,
        issued_at,
        signature,
        protected_header_bytes,
        evidence,
    })
}

/// Re-encode a `ciborium::Value` we pulled out of `Header::rest` back
/// into CBOR bytes. Used to surface both the recognised evidence
/// classes (`x5chain`, `rekor-inclusion`, `tpm-attestation`) and the
/// forward-compat `cose-header-N` bucket through
/// [`EvidenceEntry::data`].
///
/// Every value that reaches us here came from a successful ciborium
/// decode of the protected-header bstr, so re-serialising it succeeds
/// unless the in-memory writer runs out of memory — that is not a
/// recoverable condition at this layer, so we panic rather than
/// propagate.
fn encode_evidence_value(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(value, &mut out).expect("evidence value serialisation");
    out
}

fn map_algorithm(alg: &CoseAlg) -> Result<Algorithm, SignatureError> {
    match alg {
        RegisteredLabelWithPrivate::Assigned(iana::Algorithm::EdDSA) => Ok(Algorithm::EdDSA),
        RegisteredLabelWithPrivate::Assigned(iana::Algorithm::ES256) => Ok(Algorithm::ES256),
        RegisteredLabelWithPrivate::Assigned(iana::Algorithm::ES384) => Ok(Algorithm::ES384),
        RegisteredLabelWithPrivate::Assigned(iana::Algorithm::PS256) => Ok(Algorithm::PS256),
        other => Err(SignatureError::UnsupportedAlgorithm(format!("{:?}", other))),
    }
}

fn parse_principal(value: &ciborium::Value) -> Result<Principal, SignatureError> {
    use ciborium::Value;
    let entries = match value {
        Value::Map(entries) => entries,
        _ => return Err(SignatureError::MalformedSigner("expected map")),
    };
    let mut kind: Option<&str> = None;
    let mut val: Option<&str> = None;
    for (k, v) in entries {
        if let Value::Text(t) = k {
            match t.as_str() {
                "type" => match v {
                    Value::Text(text) => kind = Some(text.as_str()),
                    _ => return Err(SignatureError::MalformedSigner("type must be text")),
                },
                "value" => match v {
                    Value::Text(text) => val = Some(text.as_str()),
                    _ => return Err(SignatureError::MalformedSigner("value must be text")),
                },
                _ => {}
            }
        }
    }
    let kind = kind.ok_or(SignatureError::MalformedSigner("missing type"))?;
    let val = val.ok_or(SignatureError::MalformedSigner("missing value"))?;
    match kind {
        "did:web" => Ok(Principal::DidWeb(val.to_owned())),
        "did:key" => Ok(Principal::DidKey(val.to_owned())),
        "spiffe" => Ok(Principal::Spiffe(val.to_owned())),
        "opaque" => Ok(Principal::Opaque(val.to_owned())),
        other => Err(SignatureError::UnknownSignerType(other.to_owned())),
    }
}

fn parse_issued_at(value: &ciborium::Value) -> Result<i64, SignatureError> {
    match value {
        ciborium::Value::Integer(i) => i128::from(*i)
            .try_into()
            .map_err(|_| SignatureError::MalformedIssuedAt("value does not fit in i64")),
        _ => Err(SignatureError::MalformedIssuedAt("must be a CBOR integer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ciborium::Value;
    use coset::{CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder};
    // Same one-import-covers-all logic as the module-level Verifier
    // import: `signature::Signer` is a single trait implemented by
    // every backend, so pulling it in once via `ed25519_dalek::Signer`
    // is enough.
    use ed25519_dalek::Signer as _;

    fn signer_value(kind: &str, val: &str) -> Value {
        Value::Map(vec![
            (
                Value::Text("type".to_string()),
                Value::Text(kind.to_string()),
            ),
            (
                Value::Text("value".to_string()),
                Value::Text(val.to_string()),
            ),
        ])
    }

    fn build_signature(
        alg: Option<iana::Algorithm>,
        kid: Option<Vec<u8>>,
        signer: Option<Value>,
        issued_at: Option<i64>,
    ) -> coset::CoseSignature {
        let mut hb = HeaderBuilder::new();
        if let Some(a) = alg {
            hb = hb.algorithm(a);
        }
        if let Some(k) = kid {
            hb = hb.key_id(k);
        }
        if let Some(s) = signer {
            hb = hb.text_value(SIGNER_LABEL.to_string(), s);
        }
        if let Some(t) = issued_at {
            hb = hb.text_value(ISSUED_AT_LABEL.to_string(), Value::from(t));
        }
        CoseSignatureBuilder::new()
            .protected(hb.build())
            .signature(vec![0x11, 0x22, 0x33])
            .build()
    }

    fn build_cose_sign_bytes(sigs: Vec<coset::CoseSignature>) -> Vec<u8> {
        let mut b = CoseSignBuilder::new().payload(b"canonical manifest".to_vec());
        for s in sigs {
            b = b.add_signature(s);
        }
        b.build().to_tagged_vec().expect("to_tagged_vec")
    }

    // ------------------------------------------------------------------
    // Bring-your-own-signer helpers.
    //
    // These deliberately reach into `coset::CoseSignBuilder::
    // add_created_signature` so we exercise the exact same tbs_data
    // routine a real issuer would use. The verify path then rebuilds
    // Sig_structure from the parsed wire bytes — if those two ever
    // disagree, the roundtrip tests below would fail immediately.
    // ------------------------------------------------------------------

    /// Fixed Ed25519 seed. Chosen so tests are byte-deterministic — do
    /// not use in production.
    const ED25519_SEED_A: [u8; 32] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, //
        0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, //
        0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, //
        0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20,
    ];

    /// A *different* Ed25519 seed used to prove a wrong-key attempt is
    /// rejected.
    const ED25519_SEED_B: [u8; 32] = [
        0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, //
        0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00, //
        0xf0, 0xe1, 0xd2, 0xc3, 0xb4, 0xa5, 0x96, 0x87, //
        0x78, 0x69, 0x5a, 0x4b, 0x3c, 0x2d, 0x1e, 0x0f,
    ];

    /// Fixed P-256 scalar. Any 32-byte value in `[1, n)` is valid; the
    /// low-bit `0x02` avoids the trivial 0/1 keys.
    const P256_SCALAR_A: [u8; 32] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
    ];

    const P256_SCALAR_B: [u8; 32] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
    ];

    const P384_SCALAR_A: [u8; 48] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05,
    ];

    fn ed25519_signing_key(seed: [u8; 32]) -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&seed)
    }

    fn p256_signing_key(scalar: [u8; 32]) -> p256::ecdsa::SigningKey {
        p256::ecdsa::SigningKey::from_bytes(&scalar.into()).expect("valid P-256 scalar")
    }

    fn p384_signing_key(scalar: [u8; 48]) -> p384::ecdsa::SigningKey {
        p384::ecdsa::SigningKey::from_bytes(&scalar.into()).expect("valid P-384 scalar")
    }

    /// Build a `COSE_Sign_Tagged` blob signed by the given Ed25519 key,
    /// returning both the wire bytes and the AAD used during signing so
    /// tests do not accidentally verify against a different AAD than
    /// the one they signed under.
    fn ed25519_signed_cose(
        signing_key: &ed25519_dalek::SigningKey,
        signer_kind: &str,
        signer_val: &str,
        payload: &[u8],
        external_aad: &[u8],
    ) -> Vec<u8> {
        let sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::EdDSA)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value(signer_kind, signer_val),
                    )
                    .build(),
            )
            .build();
        CoseSignBuilder::new()
            .payload(payload.to_vec())
            .add_created_signature(sig, external_aad, |tbs| {
                signing_key.sign(tbs).to_bytes().to_vec()
            })
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec")
    }

    fn es256_signed_cose(
        signing_key: &p256::ecdsa::SigningKey,
        signer_kind: &str,
        signer_val: &str,
        payload: &[u8],
        external_aad: &[u8],
    ) -> Vec<u8> {
        let sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::ES256)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value(signer_kind, signer_val),
                    )
                    .build(),
            )
            .build();
        CoseSignBuilder::new()
            .payload(payload.to_vec())
            .add_created_signature(sig, external_aad, |tbs| {
                let sig: p256::ecdsa::Signature = signing_key.sign(tbs);
                sig.to_bytes().to_vec()
            })
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec")
    }

    fn es384_signed_cose(
        signing_key: &p384::ecdsa::SigningKey,
        signer_kind: &str,
        signer_val: &str,
        payload: &[u8],
        external_aad: &[u8],
    ) -> Vec<u8> {
        let sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::ES384)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value(signer_kind, signer_val),
                    )
                    .build(),
            )
            .build();
        CoseSignBuilder::new()
            .payload(payload.to_vec())
            .add_created_signature(sig, external_aad, |tbs| {
                let sig: p384::ecdsa::Signature = signing_key.sign(tbs);
                sig.to_bytes().to_vec()
            })
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec")
    }

    // ------------------------------------------------------------------
    // Parse tests — preserved verbatim from the pre-verify revision.
    // ------------------------------------------------------------------

    #[test]
    fn single_signer_roundtrip() {
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            Some(b"kid-1".to_vec()),
            Some(signer_value("did:web", "auth.example.com")),
            Some(1_700_000_000),
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        assert_eq!(table.entries.len(), 1);
        let entry = &table.entries[0];
        assert_eq!(entry.algorithm, Algorithm::EdDSA);
        assert_eq!(entry.kid.as_deref(), Some(b"kid-1".as_slice()));
        assert_eq!(
            entry.signer,
            Principal::DidWeb("auth.example.com".to_string())
        );
        assert_eq!(entry.issued_at, Some(1_700_000_000));
        assert_eq!(entry.signature, vec![0x11, 0x22, 0x33]);
        assert!(!entry.protected_header_bytes.is_empty());
        // Regression guard: a signature carrying no evidence-extension
        // headers must surface as an empty `evidence` list — never
        // `None`, never spuriously populated by the identity fields we
        // walk in the same loop.
        assert!(
            entry.evidence.is_empty(),
            "expected no evidence entries, got {:?}",
            entry.evidence
        );
        assert_eq!(table.payload, b"canonical manifest".to_vec());
    }

    #[test]
    fn multi_signer_parse() {
        let sigs = vec![
            build_signature(
                Some(iana::Algorithm::EdDSA),
                Some(b"kid-A".to_vec()),
                Some(signer_value("did:web", "issuer.example.com")),
                Some(1),
            ),
            build_signature(
                Some(iana::Algorithm::ES256),
                Some(b"kid-B".to_vec()),
                Some(signer_value("spiffe", "spiffe://example.com/svc")),
                Some(2),
            ),
            build_signature(
                Some(iana::Algorithm::PS256),
                Some(b"kid-C".to_vec()),
                Some(signer_value("did:key", "z6MkiTBz1")),
                None,
            ),
        ];
        let bytes = build_cose_sign_bytes(sigs);
        let table = SignatureTable::parse(&bytes).expect("parse");

        assert_eq!(table.entries.len(), 3);
        assert_eq!(table.payload, b"canonical manifest".to_vec());

        assert_eq!(table.entries[0].algorithm, Algorithm::EdDSA);
        assert_eq!(table.entries[0].kid.as_deref(), Some(b"kid-A".as_slice()));
        assert_eq!(
            table.entries[0].signer,
            Principal::DidWeb("issuer.example.com".to_string())
        );
        assert_eq!(table.entries[0].issued_at, Some(1));

        assert_eq!(table.entries[1].algorithm, Algorithm::ES256);
        assert_eq!(
            table.entries[1].signer,
            Principal::Spiffe("spiffe://example.com/svc".to_string())
        );
        assert_eq!(table.entries[1].issued_at, Some(2));

        assert_eq!(table.entries[2].algorithm, Algorithm::PS256);
        assert_eq!(
            table.entries[2].signer,
            Principal::DidKey("z6MkiTBz1".to_string())
        );
        assert!(table.entries[2].issued_at.is_none());
    }

    #[test]
    fn missing_alg_rejected() {
        let sig = build_signature(
            None,
            Some(b"kid".to_vec()),
            Some(signer_value("did:web", "auth.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::MissingRequiredHeader("alg"))
        ));
    }

    #[test]
    fn missing_signer_rejected() {
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            Some(b"kid".to_vec()),
            None,
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::MissingRequiredHeader("fc.signer"))
        ));
    }

    #[test]
    fn unsupported_alg_rejected() {
        let sig = build_signature(
            Some(iana::Algorithm::ES512),
            Some(b"kid".to_vec()),
            Some(signer_value("did:web", "auth.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::UnsupportedAlgorithm(_))
        ));
    }

    #[test]
    fn missing_payload_rejected() {
        // CoseSignBuilder with no `.payload(...)` call leaves payload
        // as `None`, which we treat as "detached" and reject.
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            Some(b"kid".to_vec()),
            Some(signer_value("did:web", "auth.example.com")),
            None,
        );
        let bytes = CoseSignBuilder::new()
            .add_signature(sig)
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec");
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::MissingPayload)
        ));
    }

    #[test]
    fn empty_signatures_rejected() {
        let bytes = CoseSignBuilder::new()
            .payload(b"canonical manifest".to_vec())
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec");
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::EmptySignatureTable)
        ));
    }

    #[test]
    fn unknown_signer_type_rejected() {
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            Some(b"kid".to_vec()),
            Some(signer_value("did:mars", "auth.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        assert!(matches!(
            SignatureTable::parse(&bytes),
            Err(SignatureError::UnknownSignerType(_))
        ));
    }

    #[test]
    fn missing_kid_is_ok() {
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            None,
            Some(signer_value("did:web", "auth.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");
        assert!(table.entries[0].kid.is_none());
    }

    #[test]
    fn signer_types_cover_every_principal_variant() {
        // FC-0003 defines exactly four principal shapes; assert we
        // recognise all four so an out-of-band rename in FC-0003 is
        // caught here rather than silently.
        for (kind, expected) in [
            ("did:web", Principal::DidWeb("x".to_string())),
            ("did:key", Principal::DidKey("x".to_string())),
            ("spiffe", Principal::Spiffe("x".to_string())),
            ("opaque", Principal::Opaque("x".to_string())),
        ] {
            let sig = build_signature(
                Some(iana::Algorithm::EdDSA),
                None,
                Some(signer_value(kind, "x")),
                None,
            );
            let bytes = build_cose_sign_bytes(vec![sig]);
            let table = SignatureTable::parse(&bytes).expect("parse");
            assert_eq!(table.entries[0].signer, expected);
        }
    }

    // ------------------------------------------------------------------
    // Verification tests.
    // ------------------------------------------------------------------

    #[test]
    fn ed25519_signature_roundtrip() {
        let key = ed25519_signing_key(ED25519_SEED_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ed25519_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let public = PublicKey::Ed25519(key.verifying_key().to_bytes());
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("verify should succeed");
    }

    #[test]
    fn ed25519_wrong_key_rejected() {
        let signer = ed25519_signing_key(ED25519_SEED_A);
        let attacker = ed25519_signing_key(ED25519_SEED_B);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ed25519_signed_cose(
            &signer,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let wrong_public = PublicKey::Ed25519(attacker.verifying_key().to_bytes());
        let err = table
            .verify(&table.entries[0], &aad, &wrong_public)
            .expect_err("wrong key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn ed25519_wrong_payload_rejected() {
        let key = ed25519_signing_key(ED25519_SEED_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ed25519_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let mut table = SignatureTable::parse(&bytes).expect("parse");

        // Flip a byte in the payload; the signature was over the
        // untampered payload so verification must fail.
        assert!(!table.payload.is_empty());
        table.payload[0] ^= 0x01;

        let public = PublicKey::Ed25519(key.verifying_key().to_bytes());
        let err = table
            .verify(&table.entries[0], &aad, &public)
            .expect_err("tampered payload must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn ed25519_wrong_external_aad_rejected() {
        let key = ed25519_signing_key(ED25519_SEED_A);
        let aad_v1 = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ed25519_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad_v1,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        // Pretend we're on envelope v2 — the exact scenario the AAD
        // envelope binding is meant to defeat.
        let aad_v2 = fc_artifact::external_aad(0x02);
        let public = PublicKey::Ed25519(key.verifying_key().to_bytes());
        let err = table
            .verify(&table.entries[0], &aad_v2, &public)
            .expect_err("different AAD must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn ed25519_wrong_algorithm_matches() {
        // Signature is EdDSA but the caller supplies a P-256 key: the
        // mismatch is caught before any crypto happens.
        let key = ed25519_signing_key(ED25519_SEED_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ed25519_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        // A syntactically-plausible-but-otherwise-arbitrary SEC1
        // encoding. We never expect the mismatch check to reach curve
        // parsing.
        let p256_key = PublicKey::P256(vec![0x04; 65]);
        let err = table
            .verify(&table.entries[0], &aad, &p256_key)
            .expect_err("algorithm/key mismatch must be rejected");
        assert!(
            matches!(
                err,
                SignatureError::AlgorithmKeyMismatch {
                    sig: Algorithm::EdDSA,
                    key: "P-256",
                }
            ),
            "expected AlgorithmKeyMismatch (EdDSA, P-256), got {err:?}"
        );
    }

    #[test]
    fn es256_signature_roundtrip() {
        let key = p256_signing_key(P256_SCALAR_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = es256_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        // SEC1 uncompressed = 0x04 || X || Y. `to_encoded_point(false)`
        // yields that form.
        let public_bytes = key
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        let public = PublicKey::P256(public_bytes);
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("verify should succeed");
    }

    #[test]
    fn es256_wrong_key_rejected() {
        let signer = p256_signing_key(P256_SCALAR_A);
        let attacker = p256_signing_key(P256_SCALAR_B);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = es256_signed_cose(
            &signer,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let wrong_public = PublicKey::P256(
            attacker
                .verifying_key()
                .to_encoded_point(false)
                .as_bytes()
                .to_vec(),
        );
        let err = table
            .verify(&table.entries[0], &aad, &wrong_public)
            .expect_err("wrong key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn es384_signature_roundtrip() {
        let key = p384_signing_key(P384_SCALAR_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = es384_signed_cose(
            &key,
            "did:web",
            "auth.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let public = PublicKey::P384(
            key.verifying_key()
                .to_encoded_point(false)
                .as_bytes()
                .to_vec(),
        );
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("verify should succeed");
    }

    // ------------------------------------------------------------------
    // PS256 helpers and tests.
    //
    // RSA-2048 key generation is expensive (~200-800 ms per key on
    // x86_64). We cache one keypair per role — signer, attacker — in a
    // process-wide `OnceLock` seeded with a deterministic ChaCha20 RNG,
    // so every test in this binary pays the RSA generation cost at most
    // twice, no matter how many PS256 tests run.
    // ------------------------------------------------------------------

    fn rsa_signing_key_a() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| generate_test_rsa_key([0xA1u8; 32]))
    }

    fn rsa_signing_key_b() -> &'static rsa::RsaPrivateKey {
        static KEY: std::sync::OnceLock<rsa::RsaPrivateKey> = std::sync::OnceLock::new();
        KEY.get_or_init(|| generate_test_rsa_key([0xB2u8; 32]))
    }

    fn generate_test_rsa_key(seed: [u8; 32]) -> rsa::RsaPrivateKey {
        use rand_chacha::rand_core::SeedableRng;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed(seed);
        rsa::RsaPrivateKey::new(&mut rng, 2048).expect("test RSA key generation")
    }

    /// Extract the modulus/exponent of an [`rsa::RsaPrivateKey`] as
    /// big-endian byte strings, left-padding the modulus to exactly
    /// `expected_modulus_bytes` — the leading byte of a fresh RSA-2048
    /// modulus can occasionally have its top bit clear, in which case
    /// `to_bytes_be` yields 255 bytes instead of 256.
    fn rsa_public_components(
        key: &rsa::RsaPrivateKey,
        expected_modulus_bytes: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        use rsa::traits::PublicKeyParts;
        let mut n_be = key.n().to_bytes_be();
        if n_be.len() < expected_modulus_bytes {
            let mut padded = vec![0u8; expected_modulus_bytes - n_be.len()];
            padded.extend_from_slice(&n_be);
            n_be = padded;
        }
        assert_eq!(
            n_be.len(),
            expected_modulus_bytes,
            "unexpected RSA modulus width {}",
            n_be.len()
        );
        let e_be = key.e().to_bytes_be();
        (n_be, e_be)
    }

    fn ps256_signed_cose(
        signing_key: &rsa::RsaPrivateKey,
        signer_kind: &str,
        signer_val: &str,
        payload: &[u8],
        external_aad: &[u8],
    ) -> Vec<u8> {
        use rand_chacha::rand_core::SeedableRng;
        use rsa::pss::BlindedSigningKey;
        use rsa::signature::{RandomizedSigner, SignatureEncoding};

        // Independent RNG per call keeps signing deterministic per-test
        // even though PSS is randomised — the salt bytes come from this
        // RNG. The seed is arbitrary; correctness does not depend on it.
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([0x5Au8; 32]);
        let signing_key = BlindedSigningKey::<sha2::Sha256>::new(signing_key.clone());
        let sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::PS256)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value(signer_kind, signer_val),
                    )
                    .build(),
            )
            .build();
        CoseSignBuilder::new()
            .payload(payload.to_vec())
            .add_created_signature(sig, external_aad, |tbs| {
                let sig = signing_key.sign_with_rng(&mut rng, tbs);
                sig.to_bytes().to_vec()
            })
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec")
    }

    #[test]
    fn ps256_signature_roundtrip() {
        let key = rsa_signing_key_a();
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ps256_signed_cose(
            key,
            "did:web",
            "rsa.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let (n_be, e) = rsa_public_components(key, 256);
        let public = PublicKey::Rsa2048Pss { n_be, e };
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("verify should succeed");
    }

    #[test]
    fn ps256_wrong_key_rejected() {
        let signer = rsa_signing_key_a();
        let attacker = rsa_signing_key_b();
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ps256_signed_cose(
            signer,
            "did:web",
            "rsa.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let (n_be, e) = rsa_public_components(attacker, 256);
        let wrong_public = PublicKey::Rsa2048Pss { n_be, e };
        let err = table
            .verify(&table.entries[0], &aad, &wrong_public)
            .expect_err("wrong RSA key must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn ps256_wrong_payload_rejected() {
        let key = rsa_signing_key_a();
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ps256_signed_cose(
            key,
            "did:web",
            "rsa.example.com",
            b"canonical manifest",
            &aad,
        );
        let mut table = SignatureTable::parse(&bytes).expect("parse");

        // Flip a byte in the payload; the PS256 signature was over the
        // untampered payload so verification must fail.
        assert!(!table.payload.is_empty());
        table.payload[0] ^= 0x01;

        let (n_be, e) = rsa_public_components(key, 256);
        let public = PublicKey::Rsa2048Pss { n_be, e };
        let err = table
            .verify(&table.entries[0], &aad, &public)
            .expect_err("tampered payload must be rejected");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "expected VerificationFailed, got {err:?}"
        );
    }

    #[test]
    fn ps256_algorithm_key_mismatch() {
        // Signature is PS256 but the caller supplies an Ed25519 key: the
        // mismatch is caught before any crypto happens.
        let sig = build_signature(
            Some(iana::Algorithm::PS256),
            Some(b"kid-rsa".to_vec()),
            Some(signer_value("did:web", "rsa.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let ed_key = PublicKey::Ed25519([0u8; 32]);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let err = table
            .verify(&table.entries[0], &aad, &ed_key)
            .expect_err("algorithm/key mismatch must be rejected");
        assert!(
            matches!(
                err,
                SignatureError::AlgorithmKeyMismatch {
                    sig: Algorithm::PS256,
                    key: "Ed25519",
                }
            ),
            "expected AlgorithmKeyMismatch (PS256, Ed25519), got {err:?}"
        );
    }

    #[test]
    fn ps256_wrong_modulus_width_returns_public_key_parse() {
        // Sign with a real RSA-2048 key, then hand verify a
        // `Rsa2048Pss` whose modulus is the wrong length: the width
        // check runs before RsaPublicKey construction, so this must
        // surface as PublicKeyParse (a caller-config bug) rather than
        // VerificationFailed (evidence of tampering).
        let key = rsa_signing_key_a();
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let bytes = ps256_signed_cose(
            key,
            "did:web",
            "rsa.example.com",
            b"canonical manifest",
            &aad,
        );
        let table = SignatureTable::parse(&bytes).expect("parse");

        let (mut n_be, e) = rsa_public_components(key, 256);
        // Truncate one byte: 255 bytes is not a valid RSA-2048 modulus.
        n_be.pop();
        let public = PublicKey::Rsa2048Pss { n_be, e };
        let err = table
            .verify(&table.entries[0], &aad, &public)
            .expect_err("wrong-width modulus must be rejected");
        assert!(
            matches!(err, SignatureError::PublicKeyParse(_)),
            "expected PublicKeyParse, got {err:?}"
        );
    }

    #[test]
    fn multi_signer_both_verify_independently() {
        let ed_key = ed25519_signing_key(ED25519_SEED_A);
        let es_key = p256_signing_key(P256_SCALAR_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let payload = b"canonical manifest".to_vec();

        // Build a multi-signer COSE_Sign whose two signatures are both
        // real — one Ed25519 and one ES256 — over the same payload
        // and AAD.
        let ed_sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::EdDSA)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value("did:web", "ed.example.com"),
                    )
                    .build(),
            )
            .build();
        let es_sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::ES256)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value("spiffe", "spiffe://es.example.com/svc"),
                    )
                    .build(),
            )
            .build();
        let bytes = CoseSignBuilder::new()
            .payload(payload.clone())
            .add_created_signature(ed_sig, &aad, |tbs| {
                ed_key.sign(tbs).to_bytes().to_vec()
            })
            .add_created_signature(es_sig, &aad, |tbs| {
                let sig: p256::ecdsa::Signature = es_key.sign(tbs);
                sig.to_bytes().to_vec()
            })
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec");
        let table = SignatureTable::parse(&bytes).expect("parse");

        assert_eq!(table.entries.len(), 2);

        let ed_public = PublicKey::Ed25519(ed_key.verifying_key().to_bytes());
        table
            .verify(&table.entries[0], &aad, &ed_public)
            .expect("Ed25519 leg verifies");

        let es_public = PublicKey::P256(
            es_key
                .verifying_key()
                .to_encoded_point(false)
                .as_bytes()
                .to_vec(),
        );
        table
            .verify(&table.entries[1], &aad, &es_public)
            .expect("ES256 leg verifies");

        // Cross-verification (right algorithm family, wrong specific
        // key) is caught by VerificationFailed, not by
        // AlgorithmKeyMismatch — the key parses but the signature does
        // not check out.
        let other_ed = PublicKey::Ed25519(
            ed25519_signing_key(ED25519_SEED_B).verifying_key().to_bytes(),
        );
        let err = table
            .verify(&table.entries[0], &aad, &other_ed)
            .expect_err("cross-verify with wrong Ed25519 key must fail");
        assert!(
            matches!(err, SignatureError::VerificationFailed(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn public_key_matches_algorithm_covers_all_pairs() {
        // Sanity check that the `matches_algorithm` helper matches the
        // dispatch table in `verify` — if this table drifts, verify's
        // `unreachable!` guard would misfire.
        let ed = PublicKey::Ed25519([0u8; 32]);
        let es = PublicKey::P256(vec![0x04; 65]);
        let es384 = PublicKey::P384(vec![0x04; 97]);
        // Byte content is irrelevant for `matches_algorithm` — the check
        // is discriminant-only.
        let rsa2048 = PublicKey::Rsa2048Pss {
            n_be: vec![0u8; 256],
            e: vec![0x01, 0x00, 0x01],
        };
        let rsa3072 = PublicKey::Rsa3072Pss {
            n_be: vec![0u8; 384],
            e: vec![0x01, 0x00, 0x01],
        };
        let rsa4096 = PublicKey::Rsa4096Pss {
            n_be: vec![0u8; 512],
            e: vec![0x01, 0x00, 0x01],
        };

        assert!(ed.matches_algorithm(Algorithm::EdDSA));
        assert!(!ed.matches_algorithm(Algorithm::ES256));
        assert!(!ed.matches_algorithm(Algorithm::ES384));
        assert!(!ed.matches_algorithm(Algorithm::PS256));

        assert!(es.matches_algorithm(Algorithm::ES256));
        assert!(!es.matches_algorithm(Algorithm::EdDSA));
        assert!(!es.matches_algorithm(Algorithm::PS256));

        assert!(es384.matches_algorithm(Algorithm::ES384));
        assert!(!es384.matches_algorithm(Algorithm::ES256));
        assert!(!es384.matches_algorithm(Algorithm::PS256));

        // Every RSA-PSS width matches PS256 and nothing else.
        for rsa in [&rsa2048, &rsa3072, &rsa4096] {
            assert!(rsa.matches_algorithm(Algorithm::PS256));
            assert!(!rsa.matches_algorithm(Algorithm::EdDSA));
            assert!(!rsa.matches_algorithm(Algorithm::ES256));
            assert!(!rsa.matches_algorithm(Algorithm::ES384));
        }
    }

    // ------------------------------------------------------------------
    // FC-0006 evidence-extension parsing.
    //
    // We build the COSE_Signature protected header directly via
    // `HeaderBuilder::value` because `coset` already accepts arbitrary
    // integer labels through that entry point, and it walks through the
    // exact same `Header::rest` slot the wire decoder populates on
    // parse — so there's no reason to hand-patch the CBOR after
    // signing. Signing itself is exercised by the roundtrip tests
    // above; here we only need to prove that the parser surfaces the
    // ancillary evidence, not that we can also compute a valid
    // signature over it.
    // ------------------------------------------------------------------

    /// Concrete DER-cert stand-in bytes. The parser is deliberately
    /// opaque about certificate contents — it only re-serialises the
    /// CBOR array — so a two-element bstr array with recognisable
    /// contents is enough to prove round-tripping.
    const X5CHAIN_LEAF_DER: &[u8] = b"\x30\x82leaf-cert-der-placeholder";
    const X5CHAIN_ROOT_DER: &[u8] = b"\x30\x82root-cert-der-placeholder";

    fn x5chain_value() -> Value {
        Value::Array(vec![
            Value::Bytes(X5CHAIN_LEAF_DER.to_vec()),
            Value::Bytes(X5CHAIN_ROOT_DER.to_vec()),
        ])
    }

    /// A stand-in Rekor inclusion-proof envelope — opaque CBOR bytes
    /// per FC-0006. The parser must preserve them byte-for-byte after
    /// re-serialisation, so we pick a nested map that has enough shape
    /// to catch a wrong-type extraction.
    fn rekor_value() -> Value {
        Value::Map(vec![
            (
                Value::Text("logIndex".to_string()),
                Value::Integer(42_i64.into()),
            ),
            (
                Value::Text("rootHash".to_string()),
                Value::Bytes(vec![0xAAu8; 32]),
            ),
        ])
    }

    /// A stand-in TPM quote blob. Opaque bytes per FC-0006.
    fn tpm_value() -> Value {
        Value::Bytes(b"tpm-quote-blob-placeholder".to_vec())
    }

    fn build_signature_with_extras(
        alg: Option<iana::Algorithm>,
        signer: Option<Value>,
        extras: Vec<(Label, Value)>,
    ) -> coset::CoseSignature {
        let mut hb = HeaderBuilder::new();
        if let Some(a) = alg {
            hb = hb.algorithm(a);
        }
        if let Some(s) = signer {
            hb = hb.text_value(SIGNER_LABEL.to_string(), s);
        }
        for (label, value) in extras {
            hb = match label {
                Label::Int(n) => hb.value(n, value),
                Label::Text(t) => hb.text_value(t, value),
            };
        }
        CoseSignatureBuilder::new()
            .protected(hb.build())
            .signature(vec![0x11, 0x22, 0x33])
            .build()
    }

    #[test]
    fn evidence_x5chain_roundtrip() {
        let sig = build_signature_with_extras(
            Some(iana::Algorithm::EdDSA),
            Some(signer_value("did:web", "auth.example.com")),
            vec![(Label::Int(HEADER_LABEL_X5CHAIN), x5chain_value())],
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 1);
        assert_eq!(entry.evidence[0].kind, EVIDENCE_KIND_X5CHAIN);
        // Data must be a CBOR-encoded array carrying the exact two DER
        // certs we planted, in order.
        let decoded: Value =
            ciborium::de::from_reader(entry.evidence[0].data.as_slice()).expect("decode x5chain");
        assert_eq!(decoded, x5chain_value());
    }

    #[test]
    fn evidence_rekor_roundtrip() {
        let sig = build_signature_with_extras(
            Some(iana::Algorithm::EdDSA),
            Some(signer_value("did:web", "auth.example.com")),
            vec![(Label::Int(HEADER_LABEL_REKOR), rekor_value())],
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 1);
        assert_eq!(entry.evidence[0].kind, EVIDENCE_KIND_REKOR);
        let decoded: Value =
            ciborium::de::from_reader(entry.evidence[0].data.as_slice()).expect("decode rekor");
        assert_eq!(decoded, rekor_value());
    }

    #[test]
    fn evidence_tpm_roundtrip() {
        let sig = build_signature_with_extras(
            Some(iana::Algorithm::EdDSA),
            Some(signer_value("did:web", "auth.example.com")),
            vec![(Label::Int(HEADER_LABEL_TPM), tpm_value())],
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 1);
        assert_eq!(entry.evidence[0].kind, EVIDENCE_KIND_TPM);
        let decoded: Value =
            ciborium::de::from_reader(entry.evidence[0].data.as_slice()).expect("decode tpm");
        assert_eq!(decoded, tpm_value());
    }

    #[test]
    fn evidence_all_three_preserved_in_order() {
        // All three recognised evidence classes on one signature. The
        // parser must preserve on-wire order so callers can expose an
        // evidence-id derived from position.
        let sig = build_signature_with_extras(
            Some(iana::Algorithm::EdDSA),
            Some(signer_value("did:web", "auth.example.com")),
            vec![
                (Label::Int(HEADER_LABEL_X5CHAIN), x5chain_value()),
                (Label::Int(HEADER_LABEL_REKOR), rekor_value()),
                (Label::Int(HEADER_LABEL_TPM), tpm_value()),
            ],
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 3);
        assert_eq!(entry.evidence[0].kind, EVIDENCE_KIND_X5CHAIN);
        assert_eq!(entry.evidence[1].kind, EVIDENCE_KIND_REKOR);
        assert_eq!(entry.evidence[2].kind, EVIDENCE_KIND_TPM);
    }

    #[test]
    fn evidence_unknown_int_label_bucketed() {
        // A signer stamps a numeric header we don't recognise (say,
        // some future SLSA-attestation label). We must not drop it;
        // instead it surfaces under `cose-header-<N>` with its CBOR
        // bytes intact so callers can pass it through unchanged.
        let unknown_positive = 9_999_i64;
        let unknown_negative = -12_345_i64;
        let extra_value = Value::Bytes(b"future-slsa-attestation-blob".to_vec());
        let extra_map = Value::Map(vec![(
            Value::Text("kind".to_string()),
            Value::Text("future".to_string()),
        )]);

        let sig = build_signature_with_extras(
            Some(iana::Algorithm::EdDSA),
            Some(signer_value("did:web", "auth.example.com")),
            vec![
                (Label::Int(unknown_positive), extra_value.clone()),
                (Label::Int(unknown_negative), extra_map.clone()),
            ],
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 2);
        assert_eq!(
            entry.evidence[0].kind,
            format!("cose-header-{unknown_positive}")
        );
        assert_eq!(
            entry.evidence[1].kind,
            format!("cose-header-{unknown_negative}")
        );
        let decoded_first: Value = ciborium::de::from_reader(entry.evidence[0].data.as_slice())
            .expect("decode unknown positive");
        assert_eq!(decoded_first, extra_value);
        let decoded_second: Value = ciborium::de::from_reader(entry.evidence[1].data.as_slice())
            .expect("decode unknown negative");
        assert_eq!(decoded_second, extra_map);
    }

    #[test]
    fn evidence_ed25519_signature_still_verifies_with_extras() {
        // Regression guard tying the two halves of this crate together:
        // an evidence-carrying signature signed for real must still
        // verify. If evidence extraction ever mutated the protected
        // header bytes we'd lose the `Sig_structure` binding and this
        // would fail before we ever looked at `evidence`.
        let signing_key = ed25519_signing_key(ED25519_SEED_A);
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let sig = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::EdDSA)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        signer_value("did:web", "auth.example.com"),
                    )
                    .value(HEADER_LABEL_X5CHAIN, x5chain_value())
                    .value(HEADER_LABEL_REKOR, rekor_value())
                    .build(),
            )
            .build();
        let bytes = CoseSignBuilder::new()
            .payload(b"canonical manifest".to_vec())
            .add_created_signature(sig, &aad, |tbs| signing_key.sign(tbs).to_bytes().to_vec())
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec");
        let table = SignatureTable::parse(&bytes).expect("parse");

        assert_eq!(table.entries[0].evidence.len(), 2);
        assert_eq!(table.entries[0].evidence[0].kind, EVIDENCE_KIND_X5CHAIN);
        assert_eq!(table.entries[0].evidence[1].kind, EVIDENCE_KIND_REKOR);

        let public = PublicKey::Ed25519(signing_key.verifying_key().to_bytes());
        table
            .verify(&table.entries[0], &aad, &public)
            .expect("evidence-carrying signature must still verify");
    }
}
