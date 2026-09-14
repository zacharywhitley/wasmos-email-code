//! Fulcio-root trust check + leaf-cert validity window.
//!
//! **What the MVP does today:**
//! - Compute the SHA-256 fingerprint of the last cert in the received
//!   `x5chain` (assumed to be the presented root) and compare it
//!   against the configured `FULCIO_ROOT_SPKI_SHA256` fingerprint.
//! - Extract the end-entity cert's `NotBefore` / `NotAfter` validity
//!   window and confirm the Rekor `integratedTime` falls inside it
//!   (with an optional operator-configured clock-skew tolerance).
//!
//! **What a full X.509 path-validating implementation would do (TODO):**
//! - Walk the chain from leaf to root, verifying each cert's
//!   signature against the next cert's public key.
//! - Enforce Fulcio-specific path constraints: extendedKeyUsage
//!   MUST include `codeSigning`, path-length basicConstraints,
//!   and every intermediate's own `NotBefore` / `NotAfter`.
//!
//! The MVP fingerprint check is enough for a reference deployment
//! where the deployer configures the exact root they trust; a
//! self-hosted Fulcio pinning its own single-cert root will pass this
//! check. It is NOT enough for the public sigstore infrastructure
//! (which rotates roots + intermediates); a follow-up must reach for
//! a real path-validation crate.

use sha2::{Digest, Sha256};
use x509_cert::der::{Decode, Encode};
use x509_cert::time::Time;
use x509_cert::Certificate;

/// Compare the last cert in `chain` (presumed root) against the
/// configured Fulcio-root fingerprint.
///
/// Returns:
/// - `Ok(())` if the fingerprints match (or if no Fulcio root is
///   configured, matching the "unconfigured build" contract in
///   `build.rs` — the caller in `src/lib.rs` decides what to do
///   with the unconfigured case).
/// - `Err(...)` describing why the check failed.
pub fn check_root_fingerprint(
    chain: &[Vec<u8>],
    expected_sha256: Option<&[u8; 32]>,
) -> Result<(), String> {
    let Some(expected) = expected_sha256 else {
        // No Fulcio root configured — return Ok so the caller in
        // lib.rs can enforce whatever unconfigured-build policy it
        // chooses. The caller in the unconfigured case explicitly
        // denies any sigstore-evidenced signature; letting this
        // helper return Ok keeps the policy decision in one place.
        return Ok(());
    };
    let Some(root_der) = chain.last() else {
        return Err("x5chain is empty; no root to check".to_string());
    };
    let actual = sha256(root_der);
    if actual == *expected {
        Ok(())
    } else {
        Err(format!(
            "presented chain root SHA-256 {} does not match configured Fulcio-root fingerprint {}",
            hex_bytes(&actual),
            hex_bytes(expected),
        ))
    }
}

/// A Fulcio leaf cert's validity window, in POSIX seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertValidity {
    pub not_before: i64,
    pub not_after: i64,
}

/// Extract the leaf certificate's `NotBefore` / `NotAfter` window,
/// converted to POSIX seconds.
pub fn extract_validity(leaf_der: &[u8]) -> Result<CertValidity, String> {
    let cert = Certificate::from_der(leaf_der)
        .map_err(|e| format!("parse leaf DER: {e}"))?;
    let validity = cert.tbs_certificate.validity;
    Ok(CertValidity {
        not_before: time_to_posix(validity.not_before)?,
        not_after: time_to_posix(validity.not_after)?,
    })
}

/// Verify that `integrated_time` falls inside the leaf cert's
/// `[NotBefore, NotAfter]` window, tolerating `skew_secs` of clock
/// drift on either edge. This is the sigstore-specific replay defence:
/// Fulcio certs are ~10 minutes long, so a Rekor entry timestamped
/// outside the cert's validity window is evidence the signature was
/// not actually produced during the cert's lifetime.
///
/// `skew_secs` MUST be `>= 0`; a negative value is treated as `0`.
pub fn validate_integrated_time_in_window(
    validity: &CertValidity,
    integrated_time: i64,
    skew_secs: i64,
) -> Result<(), String> {
    let skew = skew_secs.max(0);
    let lower = validity.not_before.saturating_sub(skew);
    let upper = validity.not_after.saturating_add(skew);
    if integrated_time < lower {
        return Err(format!(
            "Rekor integratedTime {integrated_time} is before Fulcio cert NotBefore \
             {} (with {skew}s skew, effective lower bound {lower})",
            validity.not_before
        ));
    }
    if integrated_time > upper {
        return Err(format!(
            "Rekor integratedTime {integrated_time} is after Fulcio cert NotAfter \
             {} (with {skew}s skew, effective upper bound {upper})",
            validity.not_after
        ));
    }
    Ok(())
}

/// Convert an X.509 [`Time`] into POSIX seconds.
fn time_to_posix(t: Time) -> Result<i64, String> {
    // `Time` wraps SystemTime under the hood; ask for its DER
    // encoding-equivalent duration since UNIX_EPOCH via the
    // to_system_time() -> Duration path.
    let unix = t.to_unix_duration();
    let secs = unix.as_secs();
    // Fulcio certs are all in the 21st century, so casting to i64
    // is safe for practical inputs; return an error rather than
    // panicking if a distant-future cert ever shows up.
    i64::try_from(secs).map_err(|e| format!("cert time out of i64 range: {e}"))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// Re-encoded from `Certificate::to_der()` when we need the exact
// bytes back — kept out of the hot path for now, but retained so
// downstream users of a follow-on path-validation upgrade can reach
// canonical DER bytes without re-parsing.
#[allow(dead_code)]
pub(crate) fn canonical_der(cert: &Certificate) -> Result<Vec<u8>, String> {
    cert.to_der().map_err(|e| format!("re-encode DER: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_expected_fingerprint_on_configured_root() {
        let root = vec![0xAA; 40];
        let expected = sha256(&root);
        let chain = vec![vec![0xEE; 40], root];
        check_root_fingerprint(&chain, Some(&expected)).expect("match");
    }

    #[test]
    fn rejects_mismatched_root() {
        let root = vec![0xAA; 40];
        let bogus = [0u8; 32];
        let chain = vec![vec![0xEE; 40], root];
        let err = check_root_fingerprint(&chain, Some(&bogus)).expect_err("mismatch");
        assert!(err.contains("does not match"));
    }

    #[test]
    fn empty_chain_with_configured_root_errors() {
        let expected = [0u8; 32];
        let err = check_root_fingerprint(&[], Some(&expected)).expect_err("empty");
        assert!(err.contains("empty"));
    }

    #[test]
    fn unconfigured_root_returns_ok_for_caller_to_decide() {
        // The caller in lib.rs handles the "no Fulcio root
        // configured" case at the top of verify() — this helper
        // stays out of the policy decision.
        let chain = vec![vec![0xAA; 40]];
        check_root_fingerprint(&chain, None).expect("ok");
    }

    #[test]
    fn integrated_time_inside_window_ok() {
        let validity = CertValidity {
            not_before: 1_000,
            not_after: 2_000,
        };
        validate_integrated_time_in_window(&validity, 1_500, 0).expect("inside");
        validate_integrated_time_in_window(&validity, 1_000, 0).expect("at lower edge");
        validate_integrated_time_in_window(&validity, 2_000, 0).expect("at upper edge");
    }

    #[test]
    fn integrated_time_before_window_denied() {
        let validity = CertValidity {
            not_before: 1_000,
            not_after: 2_000,
        };
        let err = validate_integrated_time_in_window(&validity, 999, 0)
            .expect_err("before");
        assert!(err.contains("before"), "unexpected: {err}");
    }

    #[test]
    fn integrated_time_after_window_denied() {
        let validity = CertValidity {
            not_before: 1_000,
            not_after: 2_000,
        };
        let err = validate_integrated_time_in_window(&validity, 2_001, 0)
            .expect_err("after");
        assert!(err.contains("after"), "unexpected: {err}");
    }

    #[test]
    fn skew_tolerance_widens_the_window() {
        // With 60s skew, both edges move outward.
        let validity = CertValidity {
            not_before: 1_000,
            not_after: 2_000,
        };
        validate_integrated_time_in_window(&validity, 941, 60)
            .expect("skew lower ok");
        validate_integrated_time_in_window(&validity, 2_060, 60)
            .expect("skew upper ok");
        let err = validate_integrated_time_in_window(&validity, 939, 60)
            .expect_err("just past skew");
        assert!(err.contains("before"), "unexpected: {err}");
    }

    #[test]
    fn negative_skew_is_treated_as_zero() {
        let validity = CertValidity {
            not_before: 1_000,
            not_after: 2_000,
        };
        // Negative skew must NOT tighten the window (that would flip
        // policy meaning). Treated as 0 → integrated_time = 1000 ok.
        validate_integrated_time_in_window(&validity, 1_000, -60).expect("zero-ish");
    }
}
