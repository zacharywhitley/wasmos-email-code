//! Native integration test — bakes a Fulcio-shaped X.509 cert by
//! hand (no rcgen dep), stamps it with an OIDC-issuer extension +
//! an rfc822Name SAN, and runs `oidc::extract` against the resulting
//! DER.
//!
//! We do not verify the cert's signature, so the "signature" bytes
//! are zeros — the OIDC extraction path only reads the TBS
//! extensions. A future test that exercises the Fulcio-root
//! fingerprint check can synthesise a matching root against
//! `fulcio::check_root_fingerprint`.

use const_oid::ObjectIdentifier;
use der::{
    asn1::{BitString, OctetString, Utf8StringRef, UtcTime},
    Any, Decode, Encode,
};
use x509_cert::{
    ext::{
        pkix::{name::GeneralName, SubjectAltName},
        Extension,
    },
    name::Name,
    serial_number::SerialNumber,
    spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned},
    time::{Time, Validity},
    Certificate, TbsCertificate, Version,
};

use verifier_sigstore::oidc;

/// Ed25519 algorithm identifier (RFC 8410). We use it for both the
/// SPKI and the outer signature algorithm — no signing happens, so
/// the specific choice does not affect the test.
const OID_ED25519: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.3.101.112");

fn build_fulcio_shaped_cert(issuer_url: &str, oidc_subject: &str) -> Vec<u8> {
    // Minimal Name: single RDN with CN=fulcio-mock. x509-cert's Name
    // is a wrapper over RdnSequence; parsing it from RFC 4514 text
    // saves hand-assembling the SET/SEQUENCE structure.
    let issuer_name: Name = "CN=fulcio-mock".parse().expect("parse name");
    let subject_name: Name = "CN=leaf".parse().expect("parse name");

    // A 32-byte "Ed25519 pubkey" of all-ones. Content doesn't matter
    // for OIDC extraction.
    let dummy_pubkey = [0x11u8; 32];
    let spki = SubjectPublicKeyInfoOwned {
        algorithm: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        subject_public_key: BitString::from_bytes(&dummy_pubkey)
            .expect("bitstring"),
    };

    // Validity: 2024-01-01T00:00:00Z .. 2035-01-01T00:00:00Z. Wide
    // enough that any test clock passes.
    let not_before = UtcTime::from_unix_duration(std::time::Duration::from_secs(
        1_704_067_200,
    ))
    .expect("utctime")
    .into();
    let not_after = UtcTime::from_unix_duration(std::time::Duration::from_secs(
        2_051_222_400,
    ))
    .expect("utctime")
    .into();
    let validity = Validity {
        not_before: Time::UtcTime(not_before),
        not_after: Time::UtcTime(not_after),
    };

    // ─── SubjectAlternativeName: rfc822Name = oidc_subject ─────────
    let rfc822 = der::asn1::Ia5String::new(oidc_subject).expect("ia5");
    let san = SubjectAltName(vec![GeneralName::Rfc822Name(rfc822)]);
    let san_der = san.to_der().expect("encode SAN");
    let san_ext = Extension {
        extn_id: <SubjectAltName as const_oid::AssociatedOid>::OID,
        critical: false,
        extn_value: OctetString::new(san_der).expect("octet string"),
    };

    // ─── Fulcio OIDC-issuer extension (v2, DER UTF8String) ─────────
    let utf8 = Utf8StringRef::new(issuer_url).expect("utf8");
    let issuer_val = utf8.to_der().expect("encode utf8 string");
    let issuer_ext = Extension {
        extn_id: oidc::OID_FULCIO_OIDC_ISSUER_V2,
        critical: false,
        extn_value: OctetString::new(issuer_val).expect("octet string"),
    };

    let tbs = TbsCertificate {
        version: Version::V3,
        serial_number: SerialNumber::from(1u32),
        signature: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        issuer: issuer_name,
        validity,
        subject: subject_name,
        subject_public_key_info: spki,
        issuer_unique_id: None,
        subject_unique_id: None,
        extensions: Some(vec![san_ext, issuer_ext]),
    };

    let signature = BitString::from_bytes(&[0u8; 64]).expect("bitstring");
    let cert = Certificate {
        tbs_certificate: tbs,
        signature_algorithm: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        signature,
    };

    cert.to_der().expect("encode cert")
}

#[test]
fn extract_pulls_v2_issuer_and_email_subject_from_fulcio_shaped_cert() {
    let der = build_fulcio_shaped_cert(
        "https://accounts.google.com",
        "alice@example.com",
    );

    // Sanity: the DER parses as an X.509 cert.
    let _cert = x509_cert::Certificate::from_der(&der).expect("parse cert");

    // The extractor produces the exact (issuer, subject) we stamped.
    let identity = oidc::extract(&der).expect("extract");
    assert_eq!(identity.issuer, "https://accounts.google.com");
    assert_eq!(identity.subject, "alice@example.com");
}

#[test]
fn extract_fails_when_oidc_issuer_extension_missing() {
    // Bake a cert with a SAN but no Fulcio OIDC-issuer extension.
    // We cheat and reuse the builder: we build the full cert, then
    // strip the trailing issuer extension by rebuilding without it.
    let rfc822 = der::asn1::Ia5String::new("alice@example.com").unwrap();
    let san = SubjectAltName(vec![GeneralName::Rfc822Name(rfc822)]);
    let san_der = san.to_der().unwrap();
    let san_ext = Extension {
        extn_id: <SubjectAltName as const_oid::AssociatedOid>::OID,
        critical: false,
        extn_value: OctetString::new(san_der).unwrap(),
    };

    let issuer_name: Name = "CN=fulcio-mock".parse().unwrap();
    let subject_name: Name = "CN=leaf".parse().unwrap();
    let dummy_pubkey = [0x11u8; 32];
    let spki = SubjectPublicKeyInfoOwned {
        algorithm: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        subject_public_key: BitString::from_bytes(&dummy_pubkey).unwrap(),
    };
    let validity = Validity {
        not_before: Time::UtcTime(
            UtcTime::from_unix_duration(std::time::Duration::from_secs(
                1_704_067_200,
            ))
            .unwrap(),
        ),
        not_after: Time::UtcTime(
            UtcTime::from_unix_duration(std::time::Duration::from_secs(
                2_051_222_400,
            ))
            .unwrap(),
        ),
    };
    let tbs = TbsCertificate {
        version: Version::V3,
        serial_number: SerialNumber::from(1u32),
        signature: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        issuer: issuer_name,
        validity,
        subject: subject_name,
        subject_public_key_info: spki,
        issuer_unique_id: None,
        subject_unique_id: None,
        extensions: Some(vec![san_ext]),
    };
    let cert = Certificate {
        tbs_certificate: tbs,
        signature_algorithm: AlgorithmIdentifierOwned {
            oid: OID_ED25519,
            parameters: None,
        },
        signature: BitString::from_bytes(&[0u8; 64]).unwrap(),
    };
    let der = cert.to_der().unwrap();

    let err = oidc::extract(&der).expect_err("must fail");
    assert!(
        err.contains("OIDC-issuer"),
        "expected OIDC-issuer error, got: {err}"
    );
}

// Silence the unused import warning for tests that only use a subset
// of the imported symbols. `Any` is imported because it appears in
// public re-exports x509-cert's builder types depend on and its
// presence makes the imports self-documenting.
#[allow(dead_code)]
fn _unused_any(_: Any) {}
