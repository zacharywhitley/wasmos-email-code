//! FortuneCookie envelope issuer.
//!
//! Normative references:
//!
//! * FC-0002 (Artifact Format) — envelope framing, canonical CBOR,
//!   external AAD.
//! * FC-0006 (Signature and Evidence Model) — `Sig_structure`, the
//!   protected-header fields `alg` / `kid` / `fc.signer`, and the
//!   registered COSE algorithms.
//! * FC-0003 (Manifest Schema) — the manifest layout consumed here.
//!
//! This crate provides the *producer* half of the two-stage
//! sign / verify pipeline: [`issue`] takes a manifest, a bag of
//! embedded component bytes, and a pluggable [`Signer`], and returns
//! a fully-formed `.fc` envelope.
//!
//! It is the mirror of `fc-artifact` (framing) plus `fc-signature`
//! (parsing) — together those three crates round-trip an envelope.
//!
//! ## Sig_structure construction
//!
//! Per RFC 9052 §4.4 the to-be-signed bytes are:
//!
//! ```text
//! Sig_structure = [
//!     "Signature",
//!     body_protected,   ; COSE_Sign protected header (empty here)
//!     sign_protected,   ; per-signature protected header
//!     external_aad,     ; 5-byte envelope header per FC-0002
//!     payload,          ; canonical CBOR manifest
//! ]
//! ```
//!
//! Both `body_protected` and `sign_protected` are the `bstr` wrappers
//! that RFC 9052 §3 uses for protected headers. `body_protected` is
//! empty (no COSE_Sign-level protected fields defined by
//! FortuneCookie), which per RFC 9052 §3 encodes as the empty byte
//! string `h''`.
//!
//! The `external_aad` is the constant returned by
//! [`fc_artifact::external_aad`] for the target envelope version. This
//! binds every signature to the file-type magic and envelope-version
//! byte, so a well-signed manifest cannot be re-served under a
//! different envelope version (see FC-0002 §External AAD).
//!
//! ## Embedded-bag consistency
//!
//! [`issue`] validates that:
//!
//! 1. every bag entry's key equals `SHA-256(value)` (mirrors the
//!    check `fc_artifact::Envelope::parse` performs on read); and
//! 2. every manifest declaration with `source: embedded` has a
//!    corresponding entry in the bag.
//!
//! It does not require the bag to be *exactly* the set of embedded
//! declarations — extra entries are permitted so long as they hash
//! correctly, which keeps the door open for content-addressed staging
//! caches.

#![deny(missing_docs)]

use std::collections::BTreeMap;

use ciborium::Value as CborValue;
use coset::{
    iana, CoseSignBuilder, CoseSignature, CoseSignatureBuilder, HeaderBuilder,
    TaggedCborSerializable,
};
use thiserror::Error;

use fc_artifact::{component_id, external_aad, Envelope, ENVELOPE_VERSION_1};
use fc_manifest::{ComponentSource, Manifest};
use fc_signature::{Algorithm, SIGNER_LABEL};

// Re-export the two upstream types the [`Signer`] trait signature
// mentions so callers can pull everything they need from this crate
// without also depending on `fc_signature` / `fc_manifest` directly.
pub use fc_manifest::Principal;

/// A pluggable signature backend.
///
/// `fc-issuer` deliberately does not know how to sign — it only knows
/// how to assemble the byte string that must be signed (per RFC 9052
/// §4.4). Callers implement this trait against whatever key backend
/// they use: an in-memory Ed25519 key for tests, a PKCS#11 module for
/// production, a KMS RPC client, etc.
pub trait Signer {
    /// The COSE algorithm this signer uses. Written to the `alg`
    /// protected header (FC-0006 § Registered algorithms).
    fn algorithm(&self) -> Algorithm;

    /// The `kid` protected header value. Return an empty vector to
    /// omit the `kid` header entirely — FC-0006 leaves `kid` optional
    /// at the protocol level.
    fn kid(&self) -> Vec<u8>;

    /// The signer principal, written to the `fc.signer` protected
    /// header as `{ "type": …, "value": … }` per FC-0006 §Signer
    /// identification.
    ///
    /// This is the *signer* principal — see FC-0006 §Signer
    /// identification for how it may differ from the manifest issuer.
    fn signer_principal(&self) -> Principal;

    /// Produce a raw signature over `message`. `message` is the
    /// canonical CBOR encoding of the RFC 9052 §4.4 `Sig_structure`.
    /// Implementations MUST NOT re-hash or re-frame `message` — the
    /// COSE algorithm registration already specifies which hash the
    /// signature uses internally.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError>;
}

/// A signature-backend failure surfaced through [`Signer::sign`].
#[derive(Debug, Error)]
pub enum SignerError {
    /// Opaque backend-level error. The wrapped string is written
    /// verbatim into the outer [`IssuerError::Signer`] display.
    #[error("signer backend: {0}")]
    Backend(String),
}

/// Errors surfaced by [`issue`].
#[derive(Debug, Error)]
pub enum IssuerError {
    /// The manifest could not be encoded to canonical CBOR (e.g. an
    /// out-of-range nonce, or an unsupported schema version).
    #[error("manifest encoding: {0}")]
    Manifest(#[from] fc_manifest::ManifestError),

    /// The pluggable signer refused to sign — see [`SignerError`].
    #[error("signer error: {0}")]
    Signer(#[from] SignerError),

    /// The COSE library refused to serialise the assembled
    /// `COSE_Sign_Tagged` structure. This is treated as an internal
    /// error — every field is constructed by this crate, so any
    /// failure indicates a coset invariant we misuse.
    #[error("COSE assembly: {0}")]
    Cose(String),

    /// The final envelope failed framing (e.g. a bag-integrity
    /// invariant `fc_artifact::Envelope::write` refuses). This is
    /// treated as an internal error by construction.
    #[error("artifact: {0}")]
    Artifact(#[from] fc_artifact::ArtifactError),

    /// A bag entry was keyed under a byte string that is not the
    /// SHA-256 of its value. `declared` is the offending bag key
    /// (hex); `actual` is what the bytes actually hash to.
    #[error(
        "embedded-component id mismatch: manifest declared {declared}, bag key {actual}"
    )]
    ComponentIdMismatch {
        /// The offending bag key (hex).
        declared: String,
        /// The SHA-256 of the bag value (hex).
        actual: String,
    },

    /// The manifest declared a component with `source: embedded`, but
    /// no entry with the declared id appeared in the bag.
    #[error("missing embedded bytes for declared component {0}")]
    MissingEmbeddedComponent(String),
}

/// Assemble a signed `.fc` envelope from `manifest`, an embedded-
/// component `bag`, and a [`Signer`].
///
/// # Steps
///
/// 1. The manifest is encoded to canonical CBOR via
///    [`Manifest::write`].
/// 2. Every bag entry is checked against its SHA-256 key. Every
///    manifest declaration with `source: embedded` is checked for the
///    presence of a matching bag entry. Failures return
///    [`IssuerError::ComponentIdMismatch`] or
///    [`IssuerError::MissingEmbeddedComponent`].
/// 3. A COSE_Sign protected header (empty) and per-signature
///    protected header (`alg`, optional `kid`, `fc.signer`) are
///    built.
/// 4. The RFC 9052 §4.4 `Sig_structure` is constructed, using
///    [`fc_artifact::external_aad`] for the version-`0x01` envelope
///    as `external_aad`. Its canonical CBOR bytes are handed to
///    `signer.sign`.
/// 5. The resulting COSE_Sign_Tagged bytes are wrapped in an
///    [`Envelope`] and serialised.
///
/// The returned byte string is a well-formed `.fc` envelope
/// (`fc_artifact::Envelope::parse` will accept it).
///
/// # Examples
///
/// ```no_run
/// use std::collections::BTreeMap;
/// use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
///
/// # struct MySigner;
/// # impl fc_issuer::Signer for MySigner {
/// #     fn algorithm(&self) -> fc_signature::Algorithm { fc_signature::Algorithm::EdDSA }
/// #     fn kid(&self) -> Vec<u8> { vec![] }
/// #     fn signer_principal(&self) -> Principal { Principal::DidWeb("me".into()) }
/// #     fn sign(&self, _: &[u8]) -> Result<Vec<u8>, fc_issuer::SignerError> { Ok(vec![]) }
/// # }
/// let manifest = Manifest {
///     version: MANIFEST_VERSION,
///     issuer: Principal::DidWeb("auth.example.com".into()),
///     issued: 1_789_430_400,
///     not_before: None,
///     expires: None,
///     nonce: None,
///     components: vec![],
///     graph: None,
///     delegation: None,
///     metadata: Default::default(),
/// };
/// let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &MySigner).unwrap();
/// assert!(fc_artifact::Envelope::parse(&bytes).is_ok());
/// ```
pub fn issue(
    manifest: &Manifest,
    embedded_components: &BTreeMap<[u8; 32], Vec<u8>>,
    signer: &dyn Signer,
) -> Result<Vec<u8>, IssuerError> {
    // 1. Encode the manifest as canonical CBOR — the COSE payload.
    let manifest_bytes = manifest.write()?;

    // 2. Bag consistency.
    check_embedded_bag(manifest, embedded_components)?;

    // 3. Build the per-signature protected header. The COSE_Sign-
    //    level (body) protected header is left empty — FortuneCookie
    //    defines no envelope-level headers.
    let mut hb = HeaderBuilder::new().algorithm(alg_to_iana(signer.algorithm()));
    let kid = signer.kid();
    if !kid.is_empty() {
        hb = hb.key_id(kid);
    }
    hb = hb.text_value(
        SIGNER_LABEL.to_string(),
        principal_to_cbor(&signer.signer_principal()),
    );
    let sig_entry: CoseSignature = CoseSignatureBuilder::new().protected(hb.build()).build();

    // 4. Build the COSE_Sign with the payload attached, then have
    //    coset construct the RFC 9052 §4.4 Sig_structure and hand it
    //    to the signer. `try_add_created_signature` is coset's
    //    contract-preserving path — the closure sees exactly the
    //    canonical Sig_structure bytes.
    let aad = external_aad(ENVELOPE_VERSION_1);
    let signed = CoseSignBuilder::new()
        .payload(manifest_bytes)
        .try_add_created_signature::<_, SignerError>(sig_entry, &aad, |tbs| signer.sign(tbs))?
        .build();

    let cose_sign_bytes = signed
        .to_tagged_vec()
        .map_err(|e| IssuerError::Cose(e.to_string()))?;

    // 5. Wrap the COSE bytes with the component bag into an envelope
    //    and emit its canonical bytes.
    let mut bag: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for (key, value) in embedded_components {
        bag.insert(key.to_vec(), value.clone());
    }
    let envelope = Envelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes,
        component_bag: bag,
    };
    Ok(envelope.write()?)
}

/// Enforce the two directional invariants between the manifest and
/// the embedded-component bag.
fn check_embedded_bag(
    manifest: &Manifest,
    bag: &BTreeMap<[u8; 32], Vec<u8>>,
) -> Result<(), IssuerError> {
    // (a) every bag entry hashes to its key.
    for (key, bytes) in bag {
        let computed = component_id(bytes);
        if computed != *key {
            return Err(IssuerError::ComponentIdMismatch {
                declared: hex(key),
                actual: hex(&computed),
            });
        }
    }
    // (b) every declared-embedded manifest component is present.
    for comp in &manifest.components {
        if matches!(comp.source, ComponentSource::Embedded) && !bag.contains_key(&comp.id) {
            return Err(IssuerError::MissingEmbeddedComponent(hex(&comp.id)));
        }
    }
    Ok(())
}

fn alg_to_iana(alg: Algorithm) -> iana::Algorithm {
    match alg {
        Algorithm::EdDSA => iana::Algorithm::EdDSA,
        Algorithm::ES256 => iana::Algorithm::ES256,
        Algorithm::ES384 => iana::Algorithm::ES384,
        Algorithm::PS256 => iana::Algorithm::PS256,
    }
}

/// Encode a signer principal to the `fc.signer` header value: a
/// two-entry CBOR map `{ "type": …, "value": … }`.
///
/// The map is emitted in `type` → `value` insertion order. FC-0006's
/// parser (see `fc-signature`) matches by key rather than by
/// position, so on-wire order does not affect verifier behaviour.
fn principal_to_cbor(p: &Principal) -> CborValue {
    let (ty, val) = match p {
        Principal::DidWeb(s) => ("did:web", s.as_str()),
        Principal::DidKey(s) => ("did:key", s.as_str()),
        Principal::Spiffe(s) => ("spiffe", s.as_str()),
        Principal::Opaque(s) => ("opaque", s.as_str()),
    };
    CborValue::Map(vec![
        (CborValue::Text("type".into()), CborValue::Text(ty.into())),
        (CborValue::Text("value".into()), CborValue::Text(val.into())),
    ])
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;

    use fc_manifest::{
        ComponentDecl, ComponentRole, ComponentSource, MANIFEST_VERSION,
    };
    use fc_signature::{
        Principal as SigPrincipal, SignatureTable,
    };
    use sha2::{Digest, Sha256};

    /// A minimal deterministic Signer for tests. `sign` returns
    /// SHA-256 of the message, and captures every message it was
    /// asked to sign so the test can inspect the exact
    /// `Sig_structure` bytes.
    struct StubSigner {
        kid: Vec<u8>,
        principal: Principal,
        /// Every message passed to `sign`.
        seen: RefCell<Vec<Vec<u8>>>,
    }

    impl StubSigner {
        fn new() -> Self {
            Self {
                kid: b"stub-kid".to_vec(), // fixed 8 bytes
                principal: Principal::DidWeb("test.example.com".into()),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl Signer for StubSigner {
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
            self.seen.borrow_mut().push(message.to_vec());
            let mut h = Sha256::new();
            h.update(message);
            Ok(h.finalize().to_vec())
        }
    }

    fn minimal_manifest(components: Vec<ComponentDecl>) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::DidWeb("auth.example.com".into()),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
        }
    }

    fn embedded_component(name: &str, bytes: &[u8]) -> (ComponentDecl, Vec<u8>) {
        let id = component_id(bytes);
        let decl = ComponentDecl {
            id,
            name: name.into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        (decl, bytes.to_vec())
    }

    #[test]
    fn empty_manifest_roundtrips_via_envelope_and_signature() {
        let manifest = minimal_manifest(vec![]);
        let signer = StubSigner::new();

        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        // Envelope framing round-trip.
        let env = Envelope::parse(&bytes).expect("envelope parses");
        assert_eq!(env.version, ENVELOPE_VERSION_1);
        assert!(env.component_bag.is_empty());

        // Signature table round-trip: exactly one signer, EdDSA,
        // matching kid + principal.
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        assert_eq!(table.entries.len(), 1);
        let entry = &table.entries[0];
        assert_eq!(entry.algorithm, Algorithm::EdDSA);
        assert_eq!(entry.kid.as_deref(), Some(b"stub-kid".as_slice()));
        assert_eq!(
            entry.signer,
            SigPrincipal::DidWeb("test.example.com".into())
        );
        // The COSE payload IS the canonical manifest bytes.
        assert_eq!(table.payload, manifest.write().unwrap());
    }

    #[test]
    fn single_embedded_component_is_carried_in_bag() {
        let (decl, bytes) = embedded_component("policy", b"component-bytes");
        let id = decl.id;
        let manifest = minimal_manifest(vec![decl]);
        let mut bag = BTreeMap::new();
        bag.insert(id, bytes.clone());

        let signer = StubSigner::new();
        let envelope_bytes = issue(&manifest, &bag, &signer).expect("issue");

        let env = Envelope::parse(&envelope_bytes).expect("parse");
        assert_eq!(env.component_bag.len(), 1);
        let stored = env
            .component_bag
            .get(id.as_slice())
            .expect("component in bag");
        assert_eq!(stored, &bytes);
    }

    #[test]
    fn component_id_mismatch_is_caught() {
        // Manifest is fine (declares "correct" bytes' hash), but the
        // bag we hand issue() has a key that doesn't hash to its
        // bytes. This is the "wrong key over given bytes" mismatch.
        let (decl, bytes) = embedded_component("policy", b"correct-bytes");
        let manifest = minimal_manifest(vec![decl]);
        let wrong_key = component_id(b"different-bytes");
        let mut bag = BTreeMap::new();
        bag.insert(wrong_key, bytes.clone());

        let signer = StubSigner::new();
        match issue(&manifest, &bag, &signer) {
            Err(IssuerError::ComponentIdMismatch { .. }) => {}
            other => panic!("expected ComponentIdMismatch, got {:?}", other),
        }
    }

    #[test]
    fn missing_embedded_component_is_caught() {
        // Manifest declares a component with source=embedded, but the
        // bag is empty.
        let (decl, _bytes) = embedded_component("policy", b"needed-bytes");
        let manifest = minimal_manifest(vec![decl]);
        let bag = BTreeMap::new();

        let signer = StubSigner::new();
        match issue(&manifest, &bag, &signer) {
            Err(IssuerError::MissingEmbeddedComponent(_)) => {}
            other => panic!("expected MissingEmbeddedComponent, got {:?}", other),
        }
    }

    #[test]
    fn external_aad_is_the_envelope_v1_constant() {
        // Sig_structure per RFC 9052 §4.4 is
        //   ["Signature", body_protected, sign_protected, external_aad, payload]
        // so index 3 is the external AAD. Confirm the issuer used the
        // exact FC-0002 constant.
        let manifest = minimal_manifest(vec![]);
        let signer = StubSigner::new();

        let _ = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let seen = signer.seen.borrow();
        assert_eq!(seen.len(), 1, "signer.sign called exactly once");
        let sig_structure_bytes = &seen[0];

        // Decode the Sig_structure back into a ciborium Value and
        // inspect element 3.
        let value: ciborium::Value =
            ciborium::de::from_reader(sig_structure_bytes.as_slice()).expect("cbor decode");
        let arr = match value {
            ciborium::Value::Array(a) => a,
            other => panic!("expected Sig_structure to be an array, got {:?}", other),
        };
        assert_eq!(arr.len(), 5, "Sig_structure has 5 elements");
        // Element 0: context string "Signature".
        assert_eq!(arr[0], ciborium::Value::Text("Signature".into()));
        // Element 3: external_aad — must equal
        // fc_artifact::external_aad(ENVELOPE_VERSION_1).
        let aad = match &arr[3] {
            ciborium::Value::Bytes(b) => b.clone(),
            other => panic!("expected external_aad to be a byte string, got {:?}", other),
        };
        assert_eq!(aad, external_aad(ENVELOPE_VERSION_1).to_vec());
        // Element 4: payload — must equal the canonical manifest.
        let payload = match &arr[4] {
            ciborium::Value::Bytes(b) => b.clone(),
            other => panic!("expected payload to be a byte string, got {:?}", other),
        };
        assert_eq!(payload, manifest.write().unwrap());
    }

    #[test]
    fn signer_backend_error_propagates_as_signer_error() {
        struct FailingSigner;
        impl Signer for FailingSigner {
            fn algorithm(&self) -> Algorithm {
                Algorithm::EdDSA
            }
            fn kid(&self) -> Vec<u8> {
                vec![]
            }
            fn signer_principal(&self) -> Principal {
                Principal::DidWeb("f.example.com".into())
            }
            fn sign(&self, _message: &[u8]) -> Result<Vec<u8>, SignerError> {
                Err(SignerError::Backend("nope".into()))
            }
        }

        let manifest = minimal_manifest(vec![]);
        let err = issue(&manifest, &BTreeMap::new(), &FailingSigner).unwrap_err();
        assert!(matches!(err, IssuerError::Signer(SignerError::Backend(_))));
    }

    #[test]
    fn empty_kid_omits_kid_header() {
        // A signer that returns an empty kid must not attach one — a
        // legitimate absent-kid case per FC-0006 (kid is optional).
        struct NoKid;
        impl Signer for NoKid {
            fn algorithm(&self) -> Algorithm {
                Algorithm::EdDSA
            }
            fn kid(&self) -> Vec<u8> {
                vec![]
            }
            fn signer_principal(&self) -> Principal {
                Principal::DidKey("z6MkExample".into())
            }
            fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
                Ok(message.to_vec())
            }
        }

        let manifest = minimal_manifest(vec![]);
        let bytes = issue(&manifest, &BTreeMap::new(), &NoKid).expect("issue");
        let env = Envelope::parse(&bytes).expect("envelope");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose");
        assert_eq!(table.entries.len(), 1);
        assert!(table.entries[0].kid.is_none());
    }

    #[test]
    fn every_algorithm_maps_to_its_iana_id() {
        // The IANA integer id per RFC 9053 for each accepted
        // algorithm — pin the mapping so a coset rename would fail
        // here rather than at runtime.
        assert_eq!(alg_to_iana(Algorithm::EdDSA), iana::Algorithm::EdDSA);
        assert_eq!(alg_to_iana(Algorithm::ES256), iana::Algorithm::ES256);
        assert_eq!(alg_to_iana(Algorithm::ES384), iana::Algorithm::ES384);
        assert_eq!(alg_to_iana(Algorithm::PS256), iana::Algorithm::PS256);
    }

    #[test]
    fn principal_encoding_shapes_the_fc_signer_map() {
        // Round-trip every principal variant through
        // principal_to_cbor and confirm the corresponding parser in
        // fc-signature recovers the same discriminant + value.
        for (input, expected) in [
            (
                Principal::DidWeb("a.example.com".into()),
                SigPrincipal::DidWeb("a.example.com".into()),
            ),
            (
                Principal::DidKey("z6MkY".into()),
                SigPrincipal::DidKey("z6MkY".into()),
            ),
            (
                Principal::Spiffe("spiffe://example.com/x".into()),
                SigPrincipal::Spiffe("spiffe://example.com/x".into()),
            ),
            (
                Principal::Opaque("legacy".into()),
                SigPrincipal::Opaque("legacy".into()),
            ),
        ] {
            struct P(Principal);
            impl Signer for P {
                fn algorithm(&self) -> Algorithm {
                    Algorithm::EdDSA
                }
                fn kid(&self) -> Vec<u8> {
                    vec![]
                }
                fn signer_principal(&self) -> Principal {
                    self.0.clone()
                }
                fn sign(&self, m: &[u8]) -> Result<Vec<u8>, SignerError> {
                    Ok(m.to_vec())
                }
            }
            let manifest = minimal_manifest(vec![]);
            let bytes = issue(&manifest, &BTreeMap::new(), &P(input)).unwrap();
            let env = Envelope::parse(&bytes).unwrap();
            let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
            assert_eq!(table.entries[0].signer, expected);
        }
    }
}
