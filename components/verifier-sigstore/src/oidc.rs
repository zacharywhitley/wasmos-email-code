//! Extract the OIDC identity Fulcio bound to a signing cert.
//!
//! Sigstore's Fulcio issues short-lived X.509 certs whose OIDC
//! identity is stapled into the cert in two places:
//!
//! - **OIDC subject** lands in the SubjectAlternativeName extension —
//!   as an `rfc822Name` (email identity), a
//!   `uniformResourceIdentifier` (workload identity such as a GitHub
//!   Actions run URL), or an `OtherName` with a Sigstore-registered
//!   type OID (rare in practice; not covered by the MVP).
//! - **OIDC issuer** lands in one of two Sigstore-defined X.509
//!   extensions:
//!     - `1.3.6.1.4.1.57264.1.1` — v1, raw UTF-8 bytes as the
//!       extension value (no DER envelope).
//!     - `1.3.6.1.4.1.57264.1.8` — v2, DER-encoded UTF8String.
//!
//! The reference spec is <https://github.com/sigstore/fulcio/blob/
//! main/docs/oid-info.md>. We only support the two issuer OIDs and
//! the two common SAN shapes above; a follow-up can widen to the
//! full Sigstore GitHub-actions extension family and to other SAN
//! shapes as concrete deployments demand it.

use const_oid::ObjectIdentifier;
use der::Decode;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::Certificate;

/// Sigstore-registered X.509 extension OID for the OIDC issuer,
/// v1 (raw UTF-8 bytes as the extension value).
pub const OID_FULCIO_OIDC_ISSUER_V1: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.1");

/// Sigstore-registered X.509 extension OID for the OIDC issuer,
/// v2 (DER-encoded UTF8String as the extension value).
pub const OID_FULCIO_OIDC_ISSUER_V2: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.8");

/// The OIDC identity Fulcio bound to a signing cert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcIdentity {
    /// The OIDC issuer URL (e.g. `https://accounts.google.com`,
    /// `https://token.actions.githubusercontent.com`).
    pub issuer: String,
    /// The OIDC subject — an email address for interactive human
    /// identities, or a workload-identity URI for automated signers.
    pub subject: String,
}

/// Parse the end-entity cert of a Fulcio-issued chain and return the
/// OIDC identity Fulcio bound to it.
///
/// `leaf_der` is the raw DER of the first cert in `x5chain` (end
/// entity first — RFC 9360 §2).
pub fn extract(leaf_der: &[u8]) -> Result<OidcIdentity, String> {
    let cert = Certificate::from_der(leaf_der)
        .map_err(|e| format!("leaf cert DER parse: {e}"))?;

    let extensions = cert
        .tbs_certificate
        .extensions
        .as_ref()
        .ok_or_else(|| "leaf cert has no extensions".to_string())?;

    // ─── Issuer — one of two Sigstore extension OIDs ────────────────
    let mut issuer: Option<String> = None;
    for ext in extensions.iter() {
        if ext.extn_id == OID_FULCIO_OIDC_ISSUER_V1 {
            // v1: raw UTF-8 bytes (no DER envelope).
            let raw = ext.extn_value.as_bytes();
            let s = std::str::from_utf8(raw).map_err(|e| {
                format!("fulcio OIDC-issuer v1 extension is not UTF-8: {e}")
            })?;
            issuer = Some(s.to_string());
            break;
        }
        if ext.extn_id == OID_FULCIO_OIDC_ISSUER_V2 {
            // v2: DER-encoded UTF8String.
            let raw = ext.extn_value.as_bytes();
            let utf8_str = der::asn1::Utf8StringRef::from_der(raw).map_err(|e| {
                format!("fulcio OIDC-issuer v2 extension DER decode: {e}")
            })?;
            issuer = Some(utf8_str.as_str().to_string());
            break;
        }
    }
    let issuer = issuer.ok_or_else(|| {
        "leaf cert carries no Fulcio OIDC-issuer extension \
         (looked for OIDs 1.3.6.1.4.1.57264.1.1 and \
         1.3.6.1.4.1.57264.1.8)"
            .to_string()
    })?;

    // ─── Subject — Subject Alternative Name ─────────────────────────
    let san_ext = extensions
        .iter()
        .find(|e| e.extn_id == SubjectAltName_oid())
        .ok_or_else(|| "leaf cert has no SubjectAlternativeName extension".to_string())?;
    let san = SubjectAltName::from_der(san_ext.extn_value.as_bytes())
        .map_err(|e| format!("SubjectAlternativeName DER decode: {e}"))?;

    let subject = san
        .0
        .iter()
        .find_map(|name| match name {
            // email identity
            GeneralName::Rfc822Name(s) => Some(s.as_str().to_string()),
            // workload identity (e.g. GitHub Actions run URL)
            GeneralName::UniformResourceIdentifier(s) => Some(s.as_str().to_string()),
            _ => None,
        })
        .ok_or_else(|| {
            "SubjectAlternativeName contains no rfc822Name or \
             uniformResourceIdentifier entry — the OIDC subject \
             cannot be extracted. OtherName-based SAN entries are \
             not supported by this reference verifier"
                .to_string()
        })?;

    Ok(OidcIdentity { issuer, subject })
}

/// OID of the SubjectAlternativeName extension (RFC 5280 §4.2.1.6).
/// Wrapped in a helper to keep the const-oid import scope tight.
#[allow(non_snake_case)]
fn SubjectAltName_oid() -> ObjectIdentifier {
    <SubjectAltName as const_oid::AssociatedOid>::OID
}

/// Check whether `identity` appears in the (issuer, subject) allowlist.
/// Comparison is exact-string equality; whitespace / case is not
/// normalised.
pub fn is_allowed(identity: &OidcIdentity, allowlist: &[(&str, &str)]) -> bool {
    allowlist
        .iter()
        .any(|(iss, sub)| *iss == identity.issuer && *sub == identity.subject)
}

// Encode helper exposed so tests can synthesise Fulcio-shaped certs
// without depending on a full producer stack. Wraps a raw UTF-8
// string in a DER UTF8String — matches the v2 extension format.
#[cfg(test)]
pub fn encode_utf8string_der(s: &str) -> Vec<u8> {
    use der::asn1::Utf8StringRef;
    use der::Encode;
    let utf8 = Utf8StringRef::new(s).expect("valid utf8");
    utf8.to_der().expect("encode utf8string")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Full round-trip tests would need a real Fulcio-cert generator.
    // rcgen supports adding custom extensions and SANs, but pulling
    // it in as a dev-dep just to synthesise fixtures inflates the
    // build closure. Instead, unit tests target the individual
    // helpers below; a `tests/` integration test exercises the full
    // flow against a hand-baked DER fixture.

    #[test]
    fn allowlist_matches_exact_identity() {
        let id = OidcIdentity {
            issuer: "https://accounts.google.com".to_string(),
            subject: "alice@example.com".to_string(),
        };
        let allowlist = &[
            ("https://accounts.google.com", "alice@example.com"),
            ("https://token.actions.githubusercontent.com", "urn:workload"),
        ];
        assert!(is_allowed(&id, allowlist));
    }

    #[test]
    fn allowlist_rejects_mismatched_issuer() {
        let id = OidcIdentity {
            issuer: "https://phony.example".to_string(),
            subject: "alice@example.com".to_string(),
        };
        let allowlist = &[
            ("https://accounts.google.com", "alice@example.com"),
        ];
        assert!(!is_allowed(&id, allowlist));
    }

    #[test]
    fn allowlist_rejects_mismatched_subject() {
        let id = OidcIdentity {
            issuer: "https://accounts.google.com".to_string(),
            subject: "mallory@example.com".to_string(),
        };
        let allowlist = &[
            ("https://accounts.google.com", "alice@example.com"),
        ];
        assert!(!is_allowed(&id, allowlist));
    }

    #[test]
    fn empty_allowlist_rejects_everything() {
        let id = OidcIdentity {
            issuer: "any".to_string(),
            subject: "any".to_string(),
        };
        assert!(!is_allowed(&id, &[]));
    }

    #[test]
    fn utf8string_der_round_trip() {
        // Sanity check on the test helper — a DER UTF8String has
        // tag 0x0C, length byte(s), then the raw UTF-8 bytes.
        let der = encode_utf8string_der("hi");
        assert_eq!(der, vec![0x0C, 0x02, b'h', b'i']);
    }
}
