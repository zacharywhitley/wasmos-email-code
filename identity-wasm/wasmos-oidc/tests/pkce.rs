//! PKCE helper tests (RFC 7636).

use wasmos_oidc::{PkceChallengeMethod, PkceVerifier};

/// RFC 7636 §4.3 test vector: verifier
/// `dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk` produces S256
/// challenge `E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM`.
#[test]
fn pkce_s256_matches_rfc7636_example() {
    let verifier = PkceVerifier::from_str("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
        .expect("verifier accepts the RFC vector");
    let challenge = verifier.challenge_s256();
    assert_eq!(
        challenge.as_str(),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert_eq!(challenge.method(), PkceChallengeMethod::S256);
    assert_eq!(challenge.method().to_string(), "S256");
}

/// [`PkceVerifier::random`] MUST produce a verifier in the
/// RFC-required 43..=128 character range, from the URL-unreserved
/// character set.
#[test]
fn pkce_verifier_length_within_rfc_bounds() {
    for _ in 0..8 {
        let v = PkceVerifier::random();
        let s = v.as_str();
        assert!(
            (43..=128).contains(&s.len()),
            "verifier length {} outside RFC 7636 43..=128",
            s.len()
        );
        assert!(
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')),
            "verifier contains character outside RFC 7636 unreserved set: {s:?}"
        );
    }
}

/// [`PkceVerifier`]'s `Debug` impl MUST redact — the verifier is a
/// secret in transit (design §29 S1 no-secret-leakage).
#[test]
fn pkce_secret_string_never_leaks_via_debug() {
    let verifier = PkceVerifier::from_str("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
        .expect("verifier");
    let debug = format!("{verifier:?}");
    assert!(
        !debug.contains("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "Debug impl leaked verifier plaintext: {debug}"
    );
    assert!(debug.contains("PkceVerifier"), "Debug output: {debug}");
    assert!(debug.contains("redacted"), "Debug output: {debug}");
}

/// The `plain` method is available for spec completeness; verify it
/// echoes the verifier byte-for-byte.
#[test]
fn pkce_plain_challenge_matches_verifier() {
    let verifier = PkceVerifier::from_str("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
        .expect("verifier");
    let challenge = verifier.challenge_plain();
    assert_eq!(challenge.as_str(), verifier.as_str());
    assert_eq!(challenge.method().to_string(), "plain");
}
