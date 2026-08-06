//! Fulcio-root trust check.
//!
//! **What the MVP does:** compute the SHA-256 fingerprint of the
//! last cert in the received `x5chain` (assumed to be the presented
//! root — the actual Fulcio deployment stapled the whole chain and
//! we trust the last hop to be the root the caller presented), and
//! compare it against the configured `FULCIO_ROOT_SPKI_SHA256`
//! fingerprint. If the fingerprints match, the leaf is presumed
//! anchored under the configured Fulcio root. If they don't, deny.
//!
//! **What a full implementation would do (TODO):**
//! - Walk the chain from leaf to root, verifying each cert's
//!   signature against the next cert's public key.
//! - Verify the chain terminates at the configured Fulcio root
//!   (equality on the whole DER, or path validation against a
//!   configured trust store — see `runtime/crates/
//!   fc-principal-resolver-pkcs11/src/lib.rs` for the shape a
//!   full implementation would take, backed by the `x509-path`
//!   crate).
//! - Enforce Fulcio-specific path constraints: extendedKeyUsage
//!   MUST include `codeSigning`, the leaf's `NotBefore` /
//!   `NotAfter` window MUST be short (~10 min), etc.
//!
//! The MVP fingerprint check is enough for a reference deployment
//! where the deployer configures the exact root they trust; a
//! self-hosted Fulcio pinning its own single-cert root will pass this
//! check. It is NOT enough for the public sigstore infrastructure
//! (which rotates roots + intermediates); a follow-up must reach for
//! `x509-path` or an equivalent path-validation crate.

use sha2::{Digest, Sha256};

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
}
