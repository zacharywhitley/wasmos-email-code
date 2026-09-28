//! Slice D.d partial — RFC 8705 x5t#S256 thumbprint helpers.

use wasmos_oidc::{compute_x5t_s256, verify_x5t_s256, MtlsBinding};

/// A tiny stand-in for a real DER-encoded X.509. RFC 8705 §3.1 hashes
/// whatever bytes come across the wire — no X.509 parsing happens
/// here, so any distinct byte slice works for shape testing.
const CERT_A: &[u8] = &[
    0x30, 0x82, 0x03, 0x00, 0x30, 0x82, 0x02, 0x1c, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x1a,
    0x2b, 0x3c, 0x4d, 0x5e, 0x6f,
];
const CERT_B: &[u8] = &[
    0x30, 0x82, 0x03, 0x00, 0x30, 0x82, 0x02, 0x1c, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0xff,
    0xee, 0xdd, 0xcc, 0xbb, 0xaa,
];

/// RFC 8705 §3.1: `x5t#S256 = base64url(sha256(cert_der))` no padding.
/// SHA-256 is 32 bytes; base64url(32) with no padding is 43 chars.
#[test]
fn compute_x5t_s256_matches_rfc8705_shape() {
    let thumbprint = compute_x5t_s256(CERT_A);
    assert_eq!(
        thumbprint.len(),
        43,
        "RFC 8705 thumbprint should be 43 chars (base64url of 32 bytes, no padding)"
    );
    // No padding character allowed per RFC 4648 §5 (which RFC 8705 §3
    // uses via "base64url-encoded without padding").
    assert!(
        !thumbprint.contains('='),
        "base64url-no-pad output must not carry '=' padding"
    );
    // Only URL-safe base64 alphabet.
    for c in thumbprint.chars() {
        assert!(
            c.is_ascii_alphanumeric() || c == '-' || c == '_',
            "unexpected character {c:?} in thumbprint"
        );
    }
}

#[test]
fn verify_x5t_s256_round_trip() {
    let claim = compute_x5t_s256(CERT_A);
    assert!(verify_x5t_s256(&claim, CERT_A));
}

#[test]
fn verify_x5t_s256_rejects_different_cert() {
    let claim = compute_x5t_s256(CERT_A);
    assert!(
        !verify_x5t_s256(&claim, CERT_B),
        "thumbprint of CERT_A must not verify against CERT_B"
    );
}

#[test]
fn mtls_binding_matches_cert() {
    let binding = MtlsBinding::from_cert_der(CERT_A);
    assert!(binding.matches_cert(CERT_A), "binding must match its own cert");
    assert!(
        !binding.matches_cert(CERT_B),
        "binding must not match a different cert"
    );
    // Thumbprint accessor returns the same value the free function
    // would compute.
    assert_eq!(binding.thumbprint(), compute_x5t_s256(CERT_A));
}

#[test]
fn mtls_binding_round_trips_thumbprint() {
    // Callers extracting a thumbprint from a `cnf.x5t#S256` claim can
    // rebuild an `MtlsBinding` from just the string.
    let original = MtlsBinding::from_cert_der(CERT_A);
    let restored = MtlsBinding::from_thumbprint(original.thumbprint().to_string());
    assert_eq!(original, restored);
    assert!(restored.matches_cert(CERT_A));
}
