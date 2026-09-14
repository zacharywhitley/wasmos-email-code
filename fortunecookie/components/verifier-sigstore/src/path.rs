//! X.509 path validation for Fulcio-issued cert chains.
//!
//! Walks a leaf → intermediate(s) → root chain, verifying:
//!
//! - Each hop's `issuer` name equals the next hop's `subject` name
//!   (name chaining).
//! - Each hop's signature verifies under the next hop's SPKI (crypto
//!   chaining).
//! - The root's signature verifies under its own SPKI (self-signed).
//! - Every cert in the chain is valid at the caller-supplied "now"
//!   time (Rekor's `integratedTime` in the verifier's wire-in).
//! - The chain terminates at the caller's configured Fulcio-root
//!   SHA-256 fingerprint.
//! - The leaf cert's ExtendedKeyUsage extension includes
//!   `codeSigning` (Fulcio-specific).
//! - Intermediates carry `basicConstraints.cA = true`.
//!
//! **Scope.** Only ECDSA-P256 signatures are supported. Fulcio issues
//! P-256 leaves + intermediates almost universally today; a Fulcio
//! deployment issuing anything else is either misconfigured or a
//! curveball Fulcio release change, and this validator will reject
//! it with a distinct error rather than fall back to a weaker check.
//! Add P-384 / RSA support here when a deployment actually needs it.
//!
//! **Not covered here.** basicConstraints.pathLenConstraint is not
//! enforced (Fulcio chains are short — 2 or 3 hops; a real path-length
//! attack on this shape is not currently a realistic risk). Name
//! constraints, policy constraints, and inhibitAnyPolicy are likewise
//! unenforced. A production-grade validator that ingests Fulcio-adjacent
//! chains from unrelated PKIs would need to grow those checks.

use const_oid::db::rfc5912::{
    ECDSA_WITH_SHA_256, ID_CE_BASIC_CONSTRAINTS, ID_CE_EXT_KEY_USAGE,
    ID_KP_CODE_SIGNING,
};
use p256::ecdsa::{signature::Verifier, Signature as P256Signature, VerifyingKey as P256VerifyingKey};
use sha2::{Digest, Sha256};
use x509_cert::der::{Decode, Encode};
use x509_cert::ext::pkix::{BasicConstraints, ExtendedKeyUsage};
use x509_cert::Certificate;

/// Validate `chain` as a Fulcio-issued cert chain (leaf first).
///
/// - `chain[0]` is the end-entity cert used for the FC signature.
/// - `chain[last]` is presumed to be the presented root (self-signed).
/// - Every intermediate at `chain[1..last]` bridges the two by signing
///   the cert at position `i-1` and being signed by the cert at
///   position `i+1`.
///
/// `expected_root_sha256` is compared against `SHA-256(chain[last])`;
/// a mismatch is a hard deny even if every other check passes.
///
/// `now` is the wall-clock second the cert validity windows are
/// checked against. The verifier wire-in passes Rekor's
/// `integratedTime` so ancient signatures whose certs were valid at
/// signing time (but are long-expired now) still admit — sigstore's
/// short-lived cert model requires this. Pass `None` to skip the
/// temporal validity check entirely; the caller uses that when the
/// signature carries no Rekor entry (`--no-rekor` mode) and there is
/// no authoritative signing-time anchor.
///
/// `skew_secs` widens each cert's `[NotBefore, NotAfter]` window by
/// that many seconds on both edges, to tolerate clock drift between
/// the signer and the timestamp source. Negative values are treated
/// as `0` (so a bad env var cannot tighten policy).
///
/// Returns `Ok(())` on a valid chain, `Err(reason)` on any check
/// failure. Error messages name the offending position and the
/// specific check that failed so an operator can debug.
pub fn validate_chain(
    chain: &[Vec<u8>],
    expected_root_sha256: Option<&[u8; 32]>,
    now: Option<i64>,
    skew_secs: i64,
) -> Result<(), String> {
    if chain.is_empty() {
        return Err("x5chain is empty".to_string());
    }

    // Parse every DER once. A parse failure at any position is a
    // hard fail — we never fall back to fingerprint-only when a
    // cert is unparseable, because that would let a malformed
    // intermediate silently bypass chain checks.
    let parsed: Vec<Certificate> = chain
        .iter()
        .enumerate()
        .map(|(i, der)| {
            Certificate::from_der(der)
                .map_err(|e| format!("parse cert[{i}]: {e}"))
        })
        .collect::<Result<_, _>>()?;

    // Root fingerprint check first: cheapest, and a mismatch means
    // the whole chain is worthless even if the signatures verify.
    if let Some(expected) = expected_root_sha256 {
        let actual: [u8; 32] = Sha256::digest(chain.last().unwrap()).into();
        if actual != *expected {
            return Err(format!(
                "presented chain root SHA-256 {} does not match configured Fulcio-root fingerprint {}",
                hex_lower(&actual),
                hex_lower(expected),
            ));
        }
    }

    let skew = skew_secs.max(0);

    // Walk every hop.
    for i in 0..parsed.len() {
        let cert = &parsed[i];

        // ─── Validity window (per hop) ────────────────────────────
        if let Some(t) = now {
            let nb = time_to_posix(cert.tbs_certificate.validity.not_before)?;
            let na = time_to_posix(cert.tbs_certificate.validity.not_after)?;
            let lower = nb.saturating_sub(skew);
            let upper = na.saturating_add(skew);
            if t < lower {
                return Err(format!(
                    "cert[{i}] NotBefore ({nb}) is after `now` ({t}) \
                     (with {skew}s skew, effective lower bound {lower})"
                ));
            }
            if t > upper {
                return Err(format!(
                    "cert[{i}] NotAfter ({na}) is before `now` ({t}) \
                     (with {skew}s skew, effective upper bound {upper})"
                ));
            }
        }

        // ─── Signature chaining ───────────────────────────────────
        //
        // For the root (i == parsed.len() - 1) we verify the
        // signature under the root's own SPKI (self-signed). For
        // every other hop we verify under the next cert up.
        let signer_cert = if i + 1 < parsed.len() {
            &parsed[i + 1]
        } else {
            cert
        };

        // Name chaining (skipped for the root; a self-signed cert
        // has issuer == subject by construction and re-checking
        // that adds no signal).
        if i + 1 < parsed.len() {
            if cert.tbs_certificate.issuer != signer_cert.tbs_certificate.subject {
                return Err(format!(
                    "cert[{i}].issuer does not match cert[{}].subject",
                    i + 1
                ));
            }
        }

        // Signature algorithm dispatch. Only ECDSA-P256 today.
        if cert.signature_algorithm.oid != ECDSA_WITH_SHA_256 {
            return Err(format!(
                "cert[{i}] uses unsupported signature algorithm {} (only ecdsa-with-SHA256 is supported today)",
                cert.signature_algorithm.oid
            ));
        }
        verify_ecdsa_p256(cert, signer_cert)
            .map_err(|e| format!("cert[{i}] signature verify: {e}"))?;
    }

    // ─── Leaf checks (position 0) ─────────────────────────────────
    check_leaf_eku_code_signing(&parsed[0])?;

    // ─── Intermediate checks (positions 1..last) ──────────────────
    for i in 1..parsed.len() {
        check_intermediate_is_ca(&parsed[i], i)?;
    }

    Ok(())
}

/// Verify the DER-encoded ECDSA-P256 signature on `cert` under the
/// `signer_cert`'s SubjectPublicKeyInfo. `signer_cert == cert` for
/// self-signed roots.
fn verify_ecdsa_p256(cert: &Certificate, signer_cert: &Certificate) -> Result<(), String> {
    // TBS bytes are what the signature covers. Re-encoding
    // .tbs_certificate to DER yields byte-exact reproduction of the
    // signed range because x509-cert preserves the parsed encoding.
    let tbs = cert
        .tbs_certificate
        .to_der()
        .map_err(|e| format!("re-encode TBS: {e}"))?;

    // Extract the signer's SEC1-encoded pubkey. Fulcio uses
    // uncompressed SEC1 (0x04 || X || Y, 65 bytes) — that is what
    // ECDSA-P256 pubkeys look like on the wire.
    let spki = &signer_cert.tbs_certificate.subject_public_key_info;
    let pubkey_bytes = spki
        .subject_public_key
        .as_bytes()
        .ok_or_else(|| "SPKI subjectPublicKey has non-byte-aligned length".to_string())?;
    let verifying_key = P256VerifyingKey::from_sec1_bytes(pubkey_bytes)
        .map_err(|e| format!("parse P-256 pubkey from SEC1: {e}"))?;

    // Signature is DER-encoded ECDSA (SEQUENCE of two INTEGERs).
    let sig_bytes = cert
        .signature
        .as_bytes()
        .ok_or_else(|| "signature bitstring has non-byte-aligned length".to_string())?;
    let signature = P256Signature::from_der(sig_bytes)
        .map_err(|e| format!("parse ECDSA-DER signature: {e}"))?;

    verifying_key
        .verify(&tbs, &signature)
        .map_err(|e| format!("signature does not verify: {e}"))
}

fn check_leaf_eku_code_signing(cert: &Certificate) -> Result<(), String> {
    let Some(exts) = cert.tbs_certificate.extensions.as_ref() else {
        return Err(
            "leaf cert has no X.509 extensions at all; extKeyUsage / codeSigning absent"
                .to_string(),
        );
    };
    for ext in exts {
        if ext.extn_id == ID_CE_EXT_KEY_USAGE {
            let eku = ExtendedKeyUsage::from_der(ext.extn_value.as_bytes())
                .map_err(|e| format!("parse extKeyUsage: {e}"))?;
            if eku.0.iter().any(|oid| *oid == ID_KP_CODE_SIGNING) {
                return Ok(());
            }
            return Err(format!(
                "leaf cert extKeyUsage is present but does not include codeSigning; got {} OID(s)",
                eku.0.len()
            ));
        }
    }
    Err("leaf cert has no extKeyUsage extension".to_string())
}

fn check_intermediate_is_ca(cert: &Certificate, index: usize) -> Result<(), String> {
    let Some(exts) = cert.tbs_certificate.extensions.as_ref() else {
        return Err(format!(
            "intermediate cert[{index}] has no X.509 extensions"
        ));
    };
    for ext in exts {
        if ext.extn_id == ID_CE_BASIC_CONSTRAINTS {
            let bc = BasicConstraints::from_der(ext.extn_value.as_bytes())
                .map_err(|e| format!("parse basicConstraints on cert[{index}]: {e}"))?;
            if bc.ca {
                return Ok(());
            }
            return Err(format!(
                "cert[{index}] basicConstraints.cA is false; cannot act as a CA"
            ));
        }
    }
    Err(format!(
        "intermediate cert[{index}] has no basicConstraints extension"
    ))
}

fn time_to_posix(t: x509_cert::time::Time) -> Result<i64, String> {
    let secs = t.to_unix_duration().as_secs();
    i64::try_from(secs).map_err(|e| format!("cert time out of i64 range: {e}"))
}

fn hex_lower(bytes: &[u8]) -> String {
    const CHARS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(CHARS[(b >> 4) as usize] as char);
        s.push(CHARS[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    //! Chain-validation tests use `rcgen` (dev-dependency only) to
    //! build real ECDSA-P256 certs on the fly. `rcgen` produces
    //! standards-conformant DER — the same shape Fulcio emits — so
    //! the walker exercises every real code path (SPKI parsing, TBS
    //! re-encoding, signature verify, EKU / basicConstraints
    //! extension decoding).

    use super::*;
    use rcgen::{
        BasicConstraints as RcgenBC, Certificate as RcgenCert, CertificateParams,
        DnType, IsCa, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
    };

    struct Root {
        cert: RcgenCert,
        key: KeyPair,
    }

    fn make_root(cn: &str) -> Root {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, cn);
        params.is_ca = IsCa::Ca(RcgenBC::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = params.self_signed(&key).unwrap();
        Root { cert, key }
    }

    fn make_intermediate(name: &str, parent: &Root) -> Root {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(RcgenBC::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = params
            .signed_by(&key, &parent.cert, &parent.key)
            .unwrap();
        Root { cert, key }
    }

    fn make_leaf(cn: &str, parent: &Root, with_eku: bool) -> Root {
        make_leaf_with_window(cn, parent, with_eku, None, None)
    }

    /// Build a leaf whose validity window is a narrow (10-minute)
    /// slice centred on `now`. Rcgen's default is 1975 → 4096, which
    /// is useless for tests that want to observe expiry.
    fn make_leaf_fulcio_shaped(cn: &str, parent: &Root, with_eku: bool) -> Root {
        let center = now();
        make_leaf_with_window(
            cn,
            parent,
            with_eku,
            Some(center - 60),
            Some(center + 540),
        )
    }

    fn make_leaf_with_window(
        cn: &str,
        parent: &Root,
        with_eku: bool,
        not_before: Option<i64>,
        not_after: Option<i64>,
    ) -> Root {
        use rcgen::date_time_ymd;
        use time::{Duration, OffsetDateTime};
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, cn);
        params.is_ca = IsCa::NoCa;
        if with_eku {
            params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning];
        }
        if let Some(nb) = not_before {
            params.not_before =
                OffsetDateTime::from_unix_timestamp(nb).unwrap();
        }
        if let Some(na) = not_after {
            params.not_after =
                OffsetDateTime::from_unix_timestamp(na).unwrap();
        }
        // Silence unused-import warnings for these helpers when
        // rcgen changes them.
        let _ = date_time_ymd;
        let _ = Duration::seconds(0);

        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = params
            .signed_by(&key, &parent.cert, &parent.key)
            .unwrap();
        Root { cert, key }
    }

    fn chain_der(entries: &[&Root]) -> Vec<Vec<u8>> {
        entries.iter().map(|e| e.cert.der().to_vec()).collect()
    }

    fn now() -> i64 {
        // rcgen's default is a 1-year window centred on wall-clock
        // "now", so real-clock `now()` is inside the window. Using
        // wall-clock is fine here because tests are single-shot;
        // determinism is enforced by the chain graph, not the time.
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    #[test]
    fn valid_two_hop_chain_accepted() {
        // Standard shape: leaf signed by root, presented root
        // fingerprint matches. Every hop should verify.
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        let root_sha: [u8; 32] = Sha256::digest(chain.last().unwrap()).into();
        validate_chain(&chain, Some(&root_sha), Some(now()), 0).expect("valid chain");
    }

    #[test]
    fn valid_three_hop_chain_with_intermediate_accepted() {
        let root = make_root("Fulcio Root");
        let intermediate = make_intermediate("Fulcio Intermediate", &root);
        let leaf = make_leaf("subject@example.com", &intermediate, true);
        let chain = chain_der(&[&leaf, &intermediate, &root]);
        let root_sha: [u8; 32] = Sha256::digest(chain.last().unwrap()).into();
        validate_chain(&chain, Some(&root_sha), Some(now()), 0).expect("valid chain");
    }

    #[test]
    fn wrong_configured_root_denied() {
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        let bogus = [0u8; 32];
        let err = validate_chain(&chain, Some(&bogus), Some(now()), 0).expect_err("mismatch");
        assert!(err.contains("does not match"), "unexpected: {err}");
    }

    #[test]
    fn broken_name_chain_denied() {
        // Two independent roots. Sign the leaf under root1, but
        // present root2 in the chain. Name chaining catches this
        // before signature verification.
        let root1 = make_root("Fulcio A");
        let root2 = make_root("Fulcio B");
        let leaf = make_leaf("subject@example.com", &root1, true);
        let chain = chain_der(&[&leaf, &root2]);
        let err = validate_chain(&chain, None, Some(now()), 0).expect_err("bad chain");
        assert!(
            err.contains("issuer does not match"),
            "unexpected: {err}"
        );
    }

    #[test]
    fn missing_code_signing_eku_denied() {
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, /*with_eku=*/ false);
        let chain = chain_der(&[&leaf, &root]);
        let err = validate_chain(&chain, None, Some(now()), 0).expect_err("no EKU");
        assert!(
            err.contains("extKeyUsage") || err.contains("codeSigning"),
            "unexpected: {err}"
        );
    }

    #[test]
    fn now_before_notbefore_denied() {
        // Use a Fulcio-shaped leaf (~10-min validity window). Rewind
        // 1 hour to land before NotBefore. Rcgen's default validity
        // extends to year 4096, so we can't just use "100 years
        // from now" — we need a bounded cert.
        let root = make_root("Fulcio Root");
        let leaf = make_leaf_fulcio_shaped("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        let one_hour_ago = now() - 3600;
        let err = validate_chain(&chain, None, Some(one_hour_ago), 0)
            .expect_err("time before NotBefore");
        assert!(err.contains("NotBefore"), "unexpected: {err}");
    }

    #[test]
    fn now_after_notafter_denied() {
        let root = make_root("Fulcio Root");
        let leaf = make_leaf_fulcio_shaped("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        // Fulcio-shaped leaf is valid for ~10 minutes; land an hour
        // past its NotAfter.
        let one_hour_from_now = now() + 3600;
        let err = validate_chain(&chain, None, Some(one_hour_from_now), 0)
            .expect_err("time after NotAfter");
        assert!(err.contains("NotAfter"), "unexpected: {err}");
    }

    #[test]
    fn empty_chain_denied() {
        let err = validate_chain(&[], None, Some(now()), 0).expect_err("empty");
        assert!(err.contains("empty"), "unexpected: {err}");
    }

    #[test]
    fn unparseable_der_denied() {
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, true);
        // Corrupt the leaf DER by truncating it.
        let mut chain = chain_der(&[&leaf, &root]);
        chain[0].truncate(20);
        let err = validate_chain(&chain, None, Some(now()), 0).expect_err("parse");
        assert!(err.contains("parse cert[0]"), "unexpected: {err}");
    }

    #[test]
    fn none_now_skips_temporal_validity() {
        // A far-future `now` would normally reject the chain
        // (NotAfter is 1 year out), but passing None skips the
        // temporal check entirely — used by the wire-in for the
        // --no-rekor case where there's no authoritative time.
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        validate_chain(&chain, None, None, 0)
            .expect("None `now` skips the temporal check");
    }

    #[test]
    fn skew_widens_temporal_window() {
        // With a `now` 30s past NotAfter, strict mode denies, but
        // a 60s skew tolerance admits.
        let root = make_root("Fulcio Root");
        let leaf = make_leaf_fulcio_shaped("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);

        // Extract the leaf's NotAfter to build a controlled test
        // window rather than assuming rcgen's defaults.
        let parsed_leaf = Certificate::from_der(&chain[0]).unwrap();
        let not_after =
            time_to_posix(parsed_leaf.tbs_certificate.validity.not_after).unwrap();

        let past_edge = not_after + 30;
        // Strict denies.
        let err = validate_chain(&chain, None, Some(past_edge), 0)
            .expect_err("30s past edge denied strictly");
        assert!(err.contains("NotAfter"), "unexpected: {err}");
        // 60s skew admits.
        validate_chain(&chain, None, Some(past_edge), 60)
            .expect("60s skew widens the window");
    }

    #[test]
    fn negative_skew_is_treated_as_zero() {
        let root = make_root("Fulcio Root");
        let leaf = make_leaf("subject@example.com", &root, true);
        let chain = chain_der(&[&leaf, &root]);
        // A live `now` inside the window should still admit even
        // with negative skew — the negative value is clamped to 0
        // so it cannot tighten policy.
        validate_chain(&chain, None, Some(now()), -60)
            .expect("negative skew treated as zero");
    }
}
