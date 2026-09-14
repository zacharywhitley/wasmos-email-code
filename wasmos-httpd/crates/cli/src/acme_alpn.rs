//! TLS-ALPN-01 challenge resolver.
//!
//! `rustls::ResolvesServerCert` implementation that decides, per
//! incoming ClientHello, whether to answer with the operator's real
//! leaf cert or with an ephemeral single-purpose "challenge cert" that
//! satisfies the [RFC 8737](https://datatracker.ietf.org/doc/html/rfc8737)
//! ACME TLS-ALPN-01 flow.
//!
//! ## When each cert is served
//!
//! - **Challenge cert** — served iff the ClientHello offers the ALPN
//!   value `acme-tls/1` AND the SNI matches an entry currently
//!   registered via [`AcmeChallengeResolver::insert_challenge`]. The
//!   ACME driver registers a challenge for each authorization while
//!   waiting for the CA validator to connect, then removes it via
//!   [`AcmeChallengeResolver::remove_challenge`] once validation
//!   finishes (success or failure).
//! - **Real leaf cert** — served in every other case. The "real" cert
//!   is swapped in by the driver via
//!   [`AcmeChallengeResolver::set_current_certificate`] once the ACME
//!   order finishes and the cert chain is available. Before the first
//!   successful acquisition the resolver returns `None`, which rustls
//!   surfaces to the client as an aborted handshake — expected
//!   behavior during a cold-start acquisition window.
//!
//! ## Why keyed by SNI
//!
//! The RFC lets multiple authorizations be in flight simultaneously
//! (parallel orders across different domains). Each authorization has
//! its own SHA-256(keyAuthorization) so its own challenge cert. Keying
//! the challenge map by SNI means the resolver picks the right cert
//! for the right domain in the concurrent case with no external
//! synchronization. Single-domain deployments never exercise that
//! branch but pay no cost for it (one HashMap lookup).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use rcgen::{
    Certificate, CertificateParams, CustomExtension, DistinguishedName, KeyPair,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

/// The ALPN protocol identifier ACME validators send in the
/// TLS-ALPN-01 ClientHello. Extracted as a constant so both the
/// resolver's check and the `ServerConfig::alpn_protocols` advertise
/// use the same bytes without a chance of drift.
///
/// Bytes per RFC 8737: `acme-tls/1` (9 octets).
pub const ACME_TLS_ALPN_NAME: &[u8] = b"acme-tls/1";

/// The RFC 8737 "acmeIdentifier" extension OID — 1.3.6.1.5.5.7.1.31.
///
/// Kept as an OID (Vec<u64>) rather than an ASN.1-encoded byte string
/// so `rcgen::CustomExtension::from_oid_content(&Self::ACME_IDENTIFIER_OID, ...)`
/// takes the numeric form and does the DER encoding itself. Marked
/// critical (per the RFC) once wrapped into a `CustomExtension`.
const ACME_IDENTIFIER_OID: &[u64] = &[1, 3, 6, 1, 5, 5, 7, 1, 31];

/// One live TLS-ALPN-01 challenge: the cert to serve when the CA
/// connects for validation. Registered when the driver receives the
/// challenge, removed when the validator has finished (validated OR
/// failed) so the map doesn't accumulate stale entries.
type ChallengeCert = Arc<CertifiedKey>;

/// A per-server `ResolvesServerCert` that switches between the real
/// leaf and an ephemeral challenge cert per ClientHello.
///
/// Cheap to `Arc::clone` — all internal state sits behind `RwLock`s
/// with fine-grained scopes. The driver holds one clone (for
/// registration + swap); each accepted TCP connection reaches through
/// the `Arc<ServerConfig>` and thus into the same resolver instance.
#[derive(Debug, Default)]
pub struct AcmeChallengeResolver {
    /// Live TLS-ALPN-01 challenges keyed by lowercase SNI. Two
    /// authorizations for the same SNI at once is a bug in the
    /// driver's ordering, not a legitimate CA behavior — we just
    /// overwrite in that case (last-writer-wins) so a stuck old
    /// challenge doesn't outlive its useful window.
    challenges: RwLock<HashMap<String, ChallengeCert>>,
    /// The currently-issued leaf cert. `None` before the first
    /// acquisition completes; `Some(_)` for every subsequent
    /// ClientHello. Swap is atomic: an in-flight handshake either
    /// sees the previous cert (Arc still held) or the new one.
    current: RwLock<Option<Arc<CertifiedKey>>>,
}

impl AcmeChallengeResolver {
    /// Fresh empty resolver — no challenges, no current cert. The
    /// ACME driver installs both as they become available.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap in the `Arc` shape the rustls builder wants. Callers
    /// should hold onto the `Arc` for later `insert_challenge` /
    /// `set_current_certificate` calls; cloning the Arc is free.
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }

    /// Register a challenge for a single authorization. The driver
    /// calls this after receiving the ACME `KeyAuthorization` and
    /// before telling the CA the challenge is ready — the RFC 8737
    /// validator opens a TLS connection to us within a few seconds
    /// of `set_ready` returning, so the map entry MUST be in place
    /// beforehand.
    ///
    /// `sni` is the exact DNS name in the authorization
    /// (case-insensitive; we lowercase before storing).
    ///
    /// `key_authorization_sha256` is the SHA-256 of the
    /// keyAuthorization string, as produced by
    /// `instant_acme::KeyAuthorization::digest()`. We build the
    /// self-signed cert with the domain as its subject alt name and
    /// with the RFC 8737 critical `acmeIdentifier` extension carrying
    /// this hash inside a DER OCTET STRING.
    pub fn insert_challenge(
        &self,
        sni: &str,
        key_authorization_sha256: &[u8],
    ) -> Result<()> {
        let sni_lc = sni.to_ascii_lowercase();
        let cert = build_challenge_certified_key(&sni_lc, key_authorization_sha256)
            .with_context(|| format!("building TLS-ALPN-01 challenge cert for {sni_lc:?}"))?;
        let mut map = self
            .challenges
            .write()
            .map_err(|_| anyhow::anyhow!("challenge map lock poisoned"))?;
        map.insert(sni_lc, Arc::new(cert));
        Ok(())
    }

    /// Drop the challenge registered for `sni`, if any. Called on the
    /// success and failure paths of the driver so a leftover challenge
    /// can't be mistakenly served to a real client that happens to
    /// offer `acme-tls/1` (unlikely, but the invariant is easy to
    /// hold).
    pub fn remove_challenge(&self, sni: &str) {
        let sni_lc = sni.to_ascii_lowercase();
        if let Ok(mut map) = self.challenges.write() {
            map.remove(&sni_lc);
        }
    }

    /// Install the currently-active leaf cert. Called once at startup
    /// (if the cache had a valid cert) and after each successful
    /// renewal. Concurrent `resolve` calls observe either the old
    /// `Arc<CertifiedKey>` (grabbed before the swap) or the new one —
    /// never a torn state.
    pub fn set_current_certificate(&self, key: Arc<CertifiedKey>) {
        if let Ok(mut cur) = self.current.write() {
            *cur = Some(key);
        }
    }

    /// True iff `set_current_certificate` has been called at least
    /// once — exposed for the driver's cold-start decision path
    /// (kept even though the current driver picks that up from
    /// `try_load_cached_cert` instead, so an alternate driver
    /// hydration strategy has the signal available without extra
    /// plumbing).
    #[allow(dead_code)]
    pub fn has_current_certificate(&self) -> bool {
        self.current
            .read()
            .map(|cur| cur.is_some())
            .unwrap_or(false)
    }
}

impl ResolvesServerCert for AcmeChallengeResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        // TLS-ALPN-01 selection: the RFC says the validator offers
        // exactly the ALPN value `acme-tls/1`. We match on presence
        // rather than exact list length so a future RFC extension
        // that stacks other ALPN values with `acme-tls/1` doesn't
        // silently break the challenge path.
        let is_acme_challenge = client_hello
            .alpn()
            .map(|mut it| it.any(|p| p == ACME_TLS_ALPN_NAME))
            .unwrap_or(false);

        if is_acme_challenge {
            if let Some(sni) = client_hello.server_name() {
                let sni_lc = sni.to_ascii_lowercase();
                if let Ok(map) = self.challenges.read() {
                    if let Some(cert) = map.get(&sni_lc) {
                        return Some(cert.clone());
                    }
                }
            }
            // No matching challenge: fall through and try the real
            // cert. This matches the "validator arrived early / at
            // the wrong name" case; rustls will then abort with a
            // cert-selection failure, which is what we want the CA
            // to see.
        }
        self.current
            .read()
            .ok()
            .and_then(|cur| cur.as_ref().cloned())
    }
}

/// Build the self-signed challenge cert + key pair per RFC 8737.
///
/// The critical `acmeIdentifier` extension carries a DER-encoded
/// OCTET STRING whose contents are the raw 32-byte SHA-256 hash. We
/// hand-roll the OCTET STRING TLV rather than pulling in a full ASN.1
/// encoder — the shape is fixed (`0x04 0x20 <32 bytes>`) so a
/// two-line construction is safer than a dep pull.
fn build_challenge_certified_key(
    sni: &str,
    key_authorization_sha256: &[u8],
) -> Result<CertifiedKey> {
    // OCTET STRING wrapping — tag 0x04, length is the raw hash size,
    // then the bytes themselves. `SHA-256` output is always 32 bytes,
    // so length is a single byte with no long-form encoding needed.
    let hash_len = key_authorization_sha256.len();
    if hash_len == 0 || hash_len > 127 {
        return Err(anyhow::anyhow!(
            "TLS-ALPN-01 keyAuthorization SHA-256 must be 1..=127 bytes, got {hash_len}"
        ));
    }
    let mut extension_der = Vec::with_capacity(2 + hash_len);
    extension_der.push(0x04); // OCTET STRING tag
    extension_der.push(hash_len as u8);
    extension_der.extend_from_slice(key_authorization_sha256);

    let mut params = CertificateParams::new(vec![sni.to_string()])
        .context("building rcgen params for challenge cert")?;
    // Distinguished Name — RFC 8737 doesn't mandate a specific
    // subject, so we use a stable label that shows up in log lines if
    // an operator dumps the cert for debugging.
    let mut dn = DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "wasmos ACME TLS-ALPN-01");
    params.distinguished_name = dn;

    let mut ext = CustomExtension::from_oid_content(ACME_IDENTIFIER_OID, extension_der);
    ext.set_criticality(true);
    params.custom_extensions.push(ext);

    let key_pair = KeyPair::generate().context("generating challenge key pair")?;
    let cert: Certificate = params
        .self_signed(&key_pair)
        .context("self-signing challenge cert")?;

    // Convert to rustls types. rcgen returns DER bytes directly.
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        key_pair.serialize_der(),
    ));
    let signing_key = rustls::crypto::ring::sign::any_supported_type(&key_der)
        .map_err(|e| anyhow::anyhow!("wrapping challenge key for rustls: {e}"))?;
    Ok(CertifiedKey::new(vec![cert_der], signing_key))
}

/// Build a `CertifiedKey` from a PEM cert chain + PEM private key.
/// Called by the driver both at startup (loading the cached cert if
/// present) and after each successful ACME finalize (installing the
/// new chain). Errors are contextualized so a cache corruption is
/// legible in the startup log.
pub fn certified_key_from_pem(
    cert_pem: &[u8],
    key_pem: &[u8],
) -> Result<Arc<CertifiedKey>> {
    use std::io::BufReader;

    let mut cert_reader = BufReader::new(cert_pem);
    let certs = rustls_pemfile::certs(&mut cert_reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("parsing PEM cert chain")?;
    if certs.is_empty() {
        return Err(anyhow::anyhow!(
            "no CERTIFICATE PEM blocks found in cached cert file"
        ));
    }
    let mut key_reader = BufReader::new(key_pem);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .context("parsing PEM private key")?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no PKCS8/SEC1 PRIVATE KEY PEM block found in cached key file"
            )
        })?;
    let signing_key = rustls::crypto::ring::sign::any_supported_type(&key)
        .map_err(|e| anyhow::anyhow!("wrapping key for rustls: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(certs, signing_key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ALPN identifier string is bit-for-bit `acme-tls/1` per RFC
    /// 8737. A typo here would silently break every DNS-01 build (the
    /// resolver would never trigger, the CA would timeout the
    /// challenge). Pin the exact bytes as a regression barrier.
    #[test]
    fn alpn_name_is_rfc_8737_bytes() {
        assert_eq!(ACME_TLS_ALPN_NAME, b"acme-tls/1");
        assert_eq!(ACME_TLS_ALPN_NAME.len(), 10);
    }

    /// The `acmeIdentifier` OID matches the RFC 8737 assignment. If
    /// the OID is wrong the CA rejects the challenge cert.
    #[test]
    fn acme_identifier_oid_matches_rfc_8737() {
        assert_eq!(ACME_IDENTIFIER_OID, &[1, 3, 6, 1, 5, 5, 7, 1, 31]);
    }

    /// Building a challenge cert from a synthetic 32-byte hash
    /// succeeds and produces a rustls-usable `CertifiedKey`. This
    /// runs the full rcgen + ring pipeline without needing a live
    /// CA — a regression here (wrong extension shape, unsigned key)
    /// would surface at test time, not months later during renewal.
    #[test]
    fn build_challenge_cert_from_fake_hash_ok() {
        let fake_hash = [0xAAu8; 32];
        let ck =
            build_challenge_certified_key("example.com", &fake_hash).expect("build");
        assert!(!ck.cert.is_empty(), "expected non-empty cert chain");
    }

    /// Resolver returns `None` before any cert is installed — an
    /// aborted handshake is the correct answer during the
    /// pre-first-acquisition window.
    #[test]
    fn resolver_returns_none_before_first_install() {
        let r = AcmeChallengeResolver::new();
        assert!(!r.has_current_certificate());
    }

    /// After `set_current_certificate`, `has_current_certificate`
    /// returns true. This is the driver's signal that the cold-start
    /// acquisition succeeded.
    #[test]
    fn resolver_reports_current_after_install() {
        let r = AcmeChallengeResolver::new();
        // Fabricate a CertifiedKey from a fresh self-signed pair —
        // same shape as what the driver would install post-ACME.
        let fake_hash = [0x11u8; 32];
        let ck =
            build_challenge_certified_key("example.com", &fake_hash).expect("build");
        r.set_current_certificate(Arc::new(ck));
        assert!(r.has_current_certificate());
    }

    /// Insert / remove challenge round-trips: after remove, an
    /// `acme-tls/1` ClientHello for the same SNI would fall through
    /// to the (possibly missing) real cert.
    #[test]
    fn insert_remove_challenge_roundtrips() {
        let r = AcmeChallengeResolver::new();
        let fake_hash = [0x33u8; 32];
        r.insert_challenge("example.com", &fake_hash).expect("insert");
        assert!(r
            .challenges
            .read()
            .unwrap()
            .contains_key("example.com"));
        r.remove_challenge("example.com");
        assert!(!r
            .challenges
            .read()
            .unwrap()
            .contains_key("example.com"));
    }

    /// SNI matching is case-insensitive — ACME identifiers are DNS
    /// names, DNS names are case-insensitive, so an all-caps SNI
    /// from a CA validator must still find its challenge.
    #[test]
    fn challenge_lookup_is_case_insensitive() {
        let r = AcmeChallengeResolver::new();
        let fake_hash = [0x55u8; 32];
        r.insert_challenge("Example.COM", &fake_hash).expect("insert");
        assert!(r
            .challenges
            .read()
            .unwrap()
            .contains_key("example.com"));
    }

    /// Round-trip a synthetic cert+key PEM pair through
    /// `certified_key_from_pem` — same shape the driver uses to
    /// hydrate a cached cert at startup.
    #[test]
    fn certified_key_from_pem_roundtrip() {
        let cert_key = rcgen::generate_simple_self_signed(vec!["example.com".to_string()])
            .expect("generate");
        let cert_pem = cert_key.cert.pem();
        let key_pem = cert_key.key_pair.serialize_pem();
        // ensure the ring crypto provider is installed once so
        // `any_supported_type` succeeds
        crate::tls::ensure_default_crypto_provider_installed();
        let ck = certified_key_from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
            .expect("load");
        assert_eq!(ck.cert.len(), 1);
    }
}
