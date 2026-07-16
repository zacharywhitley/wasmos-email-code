//! FortuneCookie signature-table parsing.
//!
//! Normative reference: FC-0006 (Signature and Evidence Model).
//!
//! This crate consumes the `COSE_Sign_Tagged` bytes produced by
//! [`fc_artifact`] and yields a [`SignatureTable`] whose entries carry
//! the FortuneCookie-specific protected-header fields (`alg`, `kid`,
//! `fc.signer`, `fc.issued-at`) already extracted.
//!
//! Cryptographic verification is deliberately **out of scope** for this
//! crate revision: [`SignatureTable::verify`] is a stub that returns
//! [`SignatureError::NotYetImplemented`]. A follow-up crate revision
//! will wire per-algorithm verification against `Ed25519`, `ES256`,
//! `ES384`, and `PS256` implementations. Splitting parse from verify
//! lets callers thread the calling convention now and get zero-cost
//! access to structured signature metadata without also pulling in the
//! cryptography backends.

#![deny(missing_docs)]

use coset::{
    iana, Algorithm as CoseAlg, CoseSign, Label, RegisteredLabelWithPrivate,
    TaggedCborSerializable,
};
use thiserror::Error;

/// The custom-label text used by FC-0006 for the signer principal.
pub const SIGNER_LABEL: &str = "fc.signer";

/// The custom-label text used by FC-0006 for the signer-supplied
/// POSIX timestamp.
pub const ISSUED_AT_LABEL: &str = "fc.issued-at";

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

/// Errors surfaced while parsing (or, eventually, verifying) a
/// signature table.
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

    /// Cryptographic verification is not implemented in this crate
    /// revision. See the crate-level docs.
    #[error("signature verification is not implemented at this crate revision")]
    NotYetImplemented,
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
        let mut entries = Vec::with_capacity(cose_sign.signatures.len());
        for sig in cose_sign.signatures {
            entries.push(parse_entry(sig)?);
        }
        Ok(Self { entries, payload })
    }

    /// Verify the signature bytes on `entry` against `public_key`,
    /// using `external_aad` (see FC-0002 § External AAD).
    ///
    /// This is a stub at the current crate revision. It always returns
    /// [`SignatureError::NotYetImplemented`] regardless of input so
    /// callers can already thread the signature-verification calling
    /// convention through their code; the real implementation lands in
    /// a follow-up.
    pub fn verify(
        &self,
        _entry: &SignatureEntry,
        _external_aad: &[u8],
        _public_key: &[u8],
    ) -> Result<(), SignatureError> {
        Err(SignatureError::NotYetImplemented)
    }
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
    // integer-labelled Generic_Headers by name. FC-0006's `fc.signer`
    // and `fc.issued-at` are text labels, so look them up by matching
    // on `Label::Text`.
    let mut signer: Option<Principal> = None;
    let mut issued_at: Option<i64> = None;
    for (label, value) in header.rest.iter() {
        let text = match label {
            Label::Text(t) => t.as_str(),
            Label::Int(_) => continue,
        };
        if text == SIGNER_LABEL {
            signer = Some(parse_principal(value)?);
        } else if text == ISSUED_AT_LABEL {
            issued_at = Some(parse_issued_at(value)?);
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
    })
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
    fn verify_returns_not_yet_implemented() {
        let sig = build_signature(
            Some(iana::Algorithm::EdDSA),
            Some(b"kid".to_vec()),
            Some(signer_value("did:web", "auth.example.com")),
            None,
        );
        let bytes = build_cose_sign_bytes(vec![sig]);
        let table = SignatureTable::parse(&bytes).expect("parse");

        // Concrete inputs a "synthetic caller" would use — the AAD
        // is the FC-0002 constant for envelope v1, and the public
        // key is a placeholder Ed25519 key. The stub is expected
        // to reject regardless of key content.
        let external_aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        let public_key = [0u8; 32];

        let result = table.verify(&table.entries[0], &external_aad, &public_key);
        assert!(matches!(result, Err(SignatureError::NotYetImplemented)));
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
}
