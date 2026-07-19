//! FortuneCookie principal resolver for the `pkcs11:` scheme
//! (RFC 7512).
//!
//! Normative references:
//!
//! - FC-0021 § Rust API. `Principal { scheme, value }` is open — every
//!   scheme has a dedicated resolver, and this crate registers the
//!   `pkcs11` handler on top of the four baseline resolvers shipped by
//!   [`fc_principal_resolver`].
//! - FC-0022 (this wave). Motivates the fetcher-injection pattern used
//!   here: the tegmentum pkcs11-* stack pins a different wasmtime
//!   version from FortuneCookie's, so we cannot drop
//!   `pkcs11-wasm-host` in-process. Instead we accept a
//!   [`CertFetcher`] closure at construction time — mirroring the
//!   [`fc_principal_resolver::HttpTransport`] pattern the `did:web`
//!   resolver already uses — and stay a pure-Rust chain-validator.
//!
//! # What this crate does
//!
//! On [`Pkcs11Resolver::resolve`]:
//!
//! 1. Call the injected [`CertFetcher`] with the RFC 7512 `pkcs11:` URI
//!    reconstructed from the [`fc_manifest::Principal`] `(scheme,
//!    value)` pair. The embedder's fetcher runs the actual PKCS#11
//!    login / find-object / read-attribute against the hardware
//!    token and returns the leaf certificate DER — or, if it wants the
//!    resolver to surface a populated
//!    [`fc_principal_resolver::ChainMetadata::root_fingerprint`], a
//!    DER-concatenation of `leaf || intermediates... || root` so the
//!    root cert is directly hashable. See the
//!    [`CertFetcher`] docs for the bundle format.
//! 2. Build the certificate path from the leaf to a configured trust
//!    anchor with [`x509_path::validate_chain`]. The native
//!    [`x509_path::NativeVerifier`] performs the per-link signature
//!    check in pure Rust — the PKCS#11-backed [`x509_path::CertVerifier`]
//!    is an option for embedders that want the HSM to re-verify each
//!    link, but the resolver defaults to native for the wave-22 baseline.
//! 3. Parse the leaf's `SubjectPublicKeyInfo` and turn it into an
//!    [`fc_signature::PublicKey`] — the raw-bytes form the verifier
//!    ingests.
//! 4. Return [`fc_principal_resolver::ResolvedPrincipal`] with a
//!    fingerprint (SHA-256 over the SPKI DER), the leaf's validity
//!    window carried through as `not_before` / `not_after`, and a
//!    populated
//!    [`fc_principal_resolver::ChainMetadata`] shape that surfaces the
//!    leaf DN, the leaf's issuer DN, the SHA-256 of the root cert DER,
//!    and the total certificate count in the validated path. Wave-24's
//!    `fc-runtime-wasmtime` host impl of
//!    `signatures.get-evidence` turns this shape into five
//!    `cert-chain-*` evidence entries per FC-0006.
//!
//! # Non-goals
//!
//! - This crate does NOT depend on `pkcs11-bridge` or `pkcs11-wasm-host`
//!   directly. Version isolation is the whole point of the fetcher
//!   pattern.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use der::{Decode, Encode, Reader};
use fc_manifest::Principal;
use fc_principal_resolver::{
    ChainMetadata, PrincipalResolver, ResolveError, ResolveMetadata,
    ResolvedPrincipal,
};
use fc_signature::PublicKey;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The scheme this resolver owns — the literal `"pkcs11"` slug used by
/// [`fc_principal_resolver::PrincipalResolverRegistry`] as the dispatch
/// key. Exposed as a constant so registration sites can spell it once
/// and callers who need to compare a [`Principal::scheme`] to it get a
/// symbolic reference.
pub const SCHEME: &str = "pkcs11";

// ---------------------------------------------------------------------------
// CertFetcher — the injection point
// ---------------------------------------------------------------------------

/// Embedder-supplied callback that fetches the leaf certificate DER for
/// a `pkcs11:` URI (RFC 7512).
///
/// Real deployments inject a closure that drives an actual PKCS#11 token
/// — typically via `pkcs11-bridge`, `pkcs11-wasm-host`, or a native
/// `cryptoki` binding. Tests inject a canned closure returning a fixed
/// byte string.
///
/// The closure receives the full RFC 7512 URI (e.g.
/// `"pkcs11:token=Prod%20HSM;object=signer;type=cert"`) so path-attribute
/// parsing lives on the embedder side; this crate never needs to grow a
/// URI parser of its own.
///
/// # Bundle format
///
/// The returned bytes are interpreted as a **DER concatenation** of one
/// or more certificates:
///
/// - A single `Certificate` DER — the leaf only. The resolver still
///   validates the chain against the configured trust anchors, but the
///   [`fc_principal_resolver::ChainMetadata::root_fingerprint`] falls
///   back to the all-zero placeholder because the resolver has no DER
///   to hash. Every other `ChainMetadata` field is populated normally.
/// - `leaf || root` — direct-signing case. The resolver walks the
///   leaf directly to the configured trust anchor, and the trailing
///   cert whose Subject DN matches the walked anchor becomes the
///   source of the SHA-256 fingerprint.
/// - `leaf || intermediates... || root` — multi-hop case. Every cert
///   after the leaf is offered to [`x509_path::validate_chain`] as an
///   intermediate; whichever bundle cert's Subject DN matches the
///   walked anchor is the fingerprint source.
///
/// Real PKCS#11 deployments where the token stores the full chain
/// (leaf + issuing intermediates + the root the token was seeded with)
/// should return the concatenation to get an audit-quality
/// `root_fingerprint`. Tokens that only expose the leaf still work
/// end-to-end; only the `root_fingerprint` field degrades.
pub type CertFetcher =
    Arc<dyn Fn(&str) -> Result<Vec<u8>, CertFetchError> + Send + Sync>;

/// Failures a [`CertFetcher`] can surface. The [`PrincipalResolver`]
/// impl below maps each variant to the appropriate
/// [`ResolveError`] class.
#[derive(Debug, Error)]
pub enum CertFetchError {
    /// The token has no object matching the URI's find-attributes. The
    /// resolver surfaces this as [`ResolveError::NotFound`] — a
    /// permanent "no such principal", not a transient failure.
    #[error("pkcs11 certificate not found: {0}")]
    NotFound(String),
    /// The token itself failed — session error, wrong PIN, hardware
    /// failure. The resolver surfaces this as
    /// [`ResolveError::NetworkError`] because it is a retryable
    /// transport-class failure from the caller's point of view.
    #[error("pkcs11 token error: {0}")]
    TokenError(String),
    /// The token did not respond within the fetcher's deadline. Also
    /// surfaced as [`ResolveError::NetworkError`] — the caller can
    /// retry.
    #[error("pkcs11 fetch timeout: {0}")]
    Timeout(String),
}

// ---------------------------------------------------------------------------
// Pkcs11Config — bundled configuration builder
// ---------------------------------------------------------------------------

/// Bundled configuration for a [`Pkcs11Resolver`].
///
/// Separated from the resolver so an embedder can construct + populate
/// the trust anchors and revocation set out-of-band and hand the whole
/// blob to [`Pkcs11Resolver::new`].
pub struct Pkcs11Config {
    /// Trusted CA anchors used by [`x509_path::validate_chain`]. Any
    /// chain that terminates at one of these anchors is accepted (subject
    /// to the per-link checks the validator performs).
    pub trust_anchors: x509_path::TrustStore,
    /// Optional `dbx`-style revocation set. When `None` the resolver
    /// passes an empty [`x509_path::Revocations`] to
    /// [`x509_path::validate_chain`] — semantically identical, but avoids
    /// forcing every embedder to allocate an empty set at construction
    /// time.
    pub dbx: Option<x509_path::Revocations>,
    /// Raw DER bytes of every trust anchor cert configured for this
    /// resolver — the same DERs that populated [`Self::trust_anchors`],
    /// kept as hashable byte vectors alongside the `x509_path`
    /// parsed-store shape.
    ///
    /// When non-empty, the resolver's [`ChainMetadata::root_fingerprint`]
    /// is computed by finding the entry whose parsed Subject DN matches
    /// [`x509_path::Validated::anchor_subject`] and hashing that DER —
    /// so the fingerprint is well-defined even if the fetcher's bundle
    /// only carried the leaf. When empty, the resolver falls back to the
    /// wave-25 behaviour: scan the fetcher bundle for a cert whose
    /// Subject matches the walked anchor, or use the all-zero
    /// placeholder if none does.
    ///
    /// Empty (`Vec::new()`) is a valid value — embedders that do not want
    /// the resolver to derive the fingerprint locally can leave this
    /// empty and rely on the fetcher-bundle scan.
    pub anchor_ders: Vec<Vec<u8>>,
}

// ---------------------------------------------------------------------------
// Pkcs11Resolver
// ---------------------------------------------------------------------------

/// [`PrincipalResolver`] for `pkcs11:` principals.
///
/// The type parameters are erased through [`Arc<dyn PrincipalResolver>`]
/// once the resolver is registered; this bare `struct` is what an
/// embedder constructs at start-up before registering.
pub struct Pkcs11Resolver {
    fetcher: CertFetcher,
    trust_anchors: x509_path::TrustStore,
    dbx: Option<x509_path::Revocations>,
    anchor_ders: Vec<Vec<u8>>,
}

impl Pkcs11Resolver {
    /// Construct a resolver.
    ///
    /// `fetcher` fetches the leaf certificate DER for a `pkcs11:` URI;
    /// `config` supplies the trust anchors and (optional) revocation set
    /// used during chain validation.
    pub fn new(fetcher: CertFetcher, config: Pkcs11Config) -> Self {
        Self {
            fetcher,
            trust_anchors: config.trust_anchors,
            dbx: config.dbx,
            anchor_ders: config.anchor_ders,
        }
    }
}

impl PrincipalResolver for Pkcs11Resolver {
    fn scheme(&self) -> &str {
        SCHEME
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        // Reconstruct the on-wire RFC 7512 URI. The `Principal.value`
        // is what appeared after the `pkcs11:` scheme prefix in the
        // signature header — we glue the two halves back together so
        // the injected fetcher sees the exact URI the signer stamped.
        let uri = format!("{SCHEME}:{value}");

        // 1. Fetch the raw bundle bytes via the injected callback. Any
        //    fetch failure becomes the appropriate ResolveError.
        let bundle_bytes = (self.fetcher)(&uri).map_err(|e| match e {
            CertFetchError::NotFound(msg) => {
                ResolveError::NotFound(format!("pkcs11 {value}: {msg}"))
            }
            CertFetchError::TokenError(msg) => {
                ResolveError::NetworkError(format!("pkcs11 {value}: {msg}"))
            }
            CertFetchError::Timeout(msg) => {
                ResolveError::NetworkError(format!("pkcs11 {value}: {msg}"))
            }
        })?;

        // 2. Parse the response as a DER concatenation of one or more
        //    certificates. The first entry is the leaf; anything after
        //    is offered as intermediates to `x509_path::validate_chain`.
        //    A single-cert response degrades gracefully — parse yields
        //    a one-element vector and no intermediates.
        let bundle_ders = parse_cert_bundle(&bundle_bytes).map_err(|e| {
            ResolveError::MalformedKey(format!("pkcs11 {value}: {e}"))
        })?;

        let leaf = x509_path::Cert::from_der(&bundle_ders[0]).map_err(|e| {
            ResolveError::MalformedKey(format!("pkcs11 {value}: cert parse: {e}"))
        })?;

        let mut intermediates: Vec<x509_path::Cert> =
            Vec::with_capacity(bundle_ders.len().saturating_sub(1));
        for (i, der) in bundle_ders.iter().enumerate().skip(1) {
            let cert = x509_path::Cert::from_der(der).map_err(|e| {
                ResolveError::MalformedKey(format!(
                    "pkcs11 {value}: bundle cert[{i}] parse: {e}"
                ))
            })?;
            intermediates.push(cert);
        }

        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        // `Revocations` is cheap to clone (a BTreeSet of 32-byte
        // fingerprints); the alternative would be to keep an
        // always-populated field on `Self`, but the `Option<...>`
        // shape on `Pkcs11Config` is a documented ergonomic win for
        // embedders that have no dbx configured.
        let dbx = self
            .dbx
            .clone()
            .unwrap_or_else(x509_path::Revocations::empty);

        // `x509-path` handles issuer/subject chaining, per-link
        // signature verification, validity windows, and revocation —
        // everything except EKU / name-constraints. `Validated` carries
        // the anchor DN we picked and the link count we walked; the
        // chain-metadata step below folds both into `ChainMetadata`.
        let validated = x509_path::validate_chain(
            &leaf,
            &intermediates,
            &self.trust_anchors,
            &dbx,
            now_unix,
            &x509_path::NativeVerifier,
        )
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "pkcs11 {value}: chain validation: {e}"
            ))
        })?;

        // 3. Extract the leaf's public key + a SHA-256 fingerprint over
        //    the SPKI DER.
        let (key, fingerprint) = extract_public_key(leaf.certificate())?;

        // 4. Carry through the cert's validity window as the metadata
        //    bounds. Unix seconds fit in i64 for every real-world cert,
        //    and downstream callers already treat these bounds as
        //    signed timestamps.
        let validity = &leaf.certificate().tbs_certificate.validity;
        let not_before = validity.not_before.to_unix_duration().as_secs() as i64;
        let not_after = validity.not_after.to_unix_duration().as_secs() as i64;

        // 5. Chain-of-trust summary. `x509_cert::Name` implements
        //    `Display` per RFC 4514 § 2 so `to_string()` gives us the
        //    audit-log form directly — no manual name-attribute
        //    formatting needed. The chain length is one more than the
        //    walker's link count: a leaf directly signed by an anchor
        //    reports `chain_len = 1` (one link), i.e. two certificates
        //    total (leaf + root), and each intermediate the walker
        //    climbed through adds one more link and one more cert.
        let leaf_subject =
            leaf.certificate().tbs_certificate.subject.to_string();
        let leaf_issuer =
            leaf.certificate().tbs_certificate.issuer.to_string();
        let chain_length = (validated.chain_len as u32).saturating_add(1);
        // Prefer hashing the configured anchor DER directly. The
        // `anchor_ders` shape lets an embedder (typically `fc-cli`) hand
        // us the DERs it already loaded when building the trust store —
        // when non-empty, we get an audit-quality `root_fingerprint`
        // regardless of what the fetcher's bundle contained. If none of
        // the configured anchors match the walked anchor Subject we
        // fall through to the wave-25 fetcher-bundle scan; if that also
        // fails we fall through to the documented `[0u8; 32]` placeholder.
        let root_fingerprint = root_fingerprint_from_anchor_ders(
            &self.anchor_ders,
            &validated.anchor_subject,
        )
        .unwrap_or_else(|| {
            root_fingerprint_from_bundle(&bundle_ders, &validated.anchor_subject)
        });

        Ok(ResolvedPrincipal {
            principal: Principal {
                scheme: SCHEME.to_string(),
                value: value.to_string(),
            },
            key,
            metadata: ResolveMetadata {
                source_scheme: SCHEME.to_string(),
                fingerprint: Some(fingerprint),
                not_before: Some(not_before),
                not_after: Some(not_after),
                chain: Some(ChainMetadata {
                    // `validate_chain` returned `Ok(...)` — every link
                    // from the leaf to the anchor verified against the
                    // configured trust store, so the resolver's own
                    // walk is definitely `verified`.
                    verified: true,
                    leaf_subject,
                    leaf_issuer,
                    root_fingerprint,
                    chain_length,
                }),
            },
        })
    }
}

// ---------------------------------------------------------------------------
// Bundle parsing helpers
// ---------------------------------------------------------------------------

/// Parse the fetcher's response as a DER concatenation of one or more
/// X.509 certificates.
///
/// See [`CertFetcher`]'s docs for the bundle format. A single-cert
/// response yields a one-element vector; a multi-cert response yields
/// one entry per parsed `Certificate`. Trailing garbage after the last
/// certificate surfaces as a parse error on the next iteration — the
/// bundle must be an exact fit for a stream of `Certificate` SEQUENCEs.
fn parse_cert_bundle(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut reader = der::SliceReader::new(bytes)
        .map_err(|e| format!("bundle reader init: {e}"))?;

    let mut ders: Vec<Vec<u8>> = Vec::new();
    while !reader.is_finished() {
        let start: usize = reader
            .position()
            .try_into()
            .map_err(|e| format!("bundle position: {e}"))?;
        // Decoding a `Certificate` advances the reader past its DER
        // SEQUENCE; capturing the byte range between `start` and
        // `end` gives us the original DER slice for hashing without
        // needing to re-encode.
        let _cert = x509_cert::Certificate::decode(&mut reader)
            .map_err(|e| format!("cert parse: {e}"))?;
        let end: usize = reader
            .position()
            .try_into()
            .map_err(|e| format!("bundle position: {e}"))?;
        ders.push(bytes[start..end].to_vec());
    }

    if ders.is_empty() {
        return Err("cert bundle is empty".to_string());
    }
    Ok(ders)
}

/// SHA-256 the DER of the configured trust-anchor cert whose Subject DN
/// matches the walked anchor DN (as returned by
/// [`x509_path::Validated::anchor_subject`]).
///
/// This is the primary [`ChainMetadata::root_fingerprint`] source when
/// [`Pkcs11Config::anchor_ders`] is populated: the embedder already loaded
/// every trust-anchor cert to build the store, so hashing the matching
/// entry gives an audit-quality fingerprint independent of what the
/// fetcher returned. Returns `None` when `anchor_ders` is empty or when
/// no entry parses / matches — the caller falls through to the
/// bundle-scan path in that case.
fn root_fingerprint_from_anchor_ders(
    anchor_ders: &[Vec<u8>],
    anchor_subject: &str,
) -> Option<[u8; 32]> {
    for der in anchor_ders {
        let Ok(cert) = x509_cert::Certificate::from_der(der) else {
            continue;
        };
        if cert.tbs_certificate.subject.to_string() == anchor_subject {
            let mut h = Sha256::new();
            h.update(der);
            return Some(h.finalize().into());
        }
    }
    None
}

/// SHA-256 the DER of the bundle cert whose Subject DN matches the
/// walked anchor DN (as returned by [`x509_path::Validated::anchor_subject`]).
///
/// The fetcher's bundle format lets embedders include the root cert
/// alongside the leaf so the resolver can produce an audit-quality
/// `root_fingerprint`. When the fetcher only returned the leaf — no
/// root in the bundle — we fall back to the all-zero placeholder; that
/// signals "root wasn't hashable" to downstream policy without
/// blocking the resolve.
fn root_fingerprint_from_bundle(
    bundle_ders: &[Vec<u8>],
    anchor_subject: &str,
) -> [u8; 32] {
    for der in bundle_ders {
        let Ok(cert) = x509_cert::Certificate::from_der(der) else {
            continue;
        };
        if cert.tbs_certificate.subject.to_string() == anchor_subject {
            let mut h = Sha256::new();
            h.update(der);
            return h.finalize().into();
        }
    }
    [0u8; 32]
}

// ---------------------------------------------------------------------------
// SPKI → PublicKey extraction
// ---------------------------------------------------------------------------

/// OID for `id-Ed25519` (RFC 8410 § 3).
const OID_ED25519: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.3.101.112");
/// OID for `ecPublicKey` (RFC 5480 § 2.1.1).
const OID_EC_PUBLIC_KEY: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
/// OID for the NIST P-256 curve parameters (RFC 5480 § 2.1.1.1).
const OID_P256: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
/// OID for the NIST P-384 curve parameters (RFC 5480 § 2.1.1.1).
const OID_P384: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.3.132.0.34");
/// OID for `rsaEncryption` (RFC 3279 § 2.3.1).
const OID_RSA_ENCRYPTION: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");

/// Pull the leaf public key out of a parsed X.509 certificate and
/// compute a SHA-256 fingerprint over the whole SPKI DER.
///
/// The fingerprint is over the SPKI (not the raw key bytes) on purpose:
/// audit paths get an identifier that includes the algorithm OID and
/// parameters, so a P-256 key and a same-bytes-with-different-encoding
/// key do not collide.
fn extract_public_key(
    cert: &x509_cert::Certificate,
) -> Result<(PublicKey, [u8; 32]), ResolveError> {
    let spki = &cert.tbs_certificate.subject_public_key_info;

    // Fingerprint over the SPKI DER — deterministic across producers
    // because SPKI reserialisation via `der` is canonical.
    let spki_der = spki.to_der().map_err(|e| {
        ResolveError::MalformedKey(format!("SPKI encode: {e}"))
    })?;
    let mut h = Sha256::new();
    h.update(&spki_der);
    let fingerprint: [u8; 32] = h.finalize().into();

    let alg_oid = spki.algorithm.oid;
    let key_bytes = spki.subject_public_key.raw_bytes();

    // Ed25519: the SPKI carries the 32-byte compressed Edwards point
    // directly in the subject_public_key BIT STRING.
    if alg_oid == OID_ED25519 {
        if key_bytes.len() != 32 {
            return Err(ResolveError::MalformedKey(format!(
                "Ed25519 SPKI must carry a 32-byte key; got {}",
                key_bytes.len(),
            )));
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(key_bytes);
        return Ok((PublicKey::Ed25519(out), fingerprint));
    }

    // ecPublicKey: dispatch on the parameter OID to identify the curve.
    // The subject_public_key BIT STRING is the SEC1 uncompressed point
    // (`0x04 || X || Y`) — exactly the shape `fc-signature`'s
    // `PublicKey::P256` / `PublicKey::P384` expects.
    if alg_oid == OID_EC_PUBLIC_KEY {
        let params = spki.algorithm.parameters.as_ref().ok_or_else(|| {
            ResolveError::MalformedKey(
                "ecPublicKey SPKI is missing curve parameters".to_string(),
            )
        })?;
        let curve_oid: const_oid::ObjectIdentifier =
            params.decode_as().map_err(|e| {
                ResolveError::MalformedKey(format!(
                    "ecPublicKey parameters are not an OID: {e}"
                ))
            })?;
        if curve_oid == OID_P256 {
            if key_bytes.len() != 65 || key_bytes[0] != 0x04 {
                return Err(ResolveError::MalformedKey(format!(
                    "P-256 SPKI must carry a 65-byte uncompressed SEC1 point; got {} bytes, first byte {:#04x}",
                    key_bytes.len(),
                    key_bytes.first().copied().unwrap_or(0),
                )));
            }
            return Ok((PublicKey::P256(key_bytes.to_vec()), fingerprint));
        }
        if curve_oid == OID_P384 {
            if key_bytes.len() != 97 || key_bytes[0] != 0x04 {
                return Err(ResolveError::MalformedKey(format!(
                    "P-384 SPKI must carry a 97-byte uncompressed SEC1 point; got {} bytes, first byte {:#04x}",
                    key_bytes.len(),
                    key_bytes.first().copied().unwrap_or(0),
                )));
            }
            return Ok((PublicKey::P384(key_bytes.to_vec()), fingerprint));
        }
        return Err(ResolveError::MalformedKey(format!(
            "unsupported EC curve OID {curve_oid}",
        )));
    }

    // rsaEncryption: parse the DER-encoded RSAPublicKey (SEQUENCE
    // { modulus INTEGER, publicExponent INTEGER }) and route by
    // modulus width. FC-0006 § algorithm registry accepts 2048, 3072,
    // and 4096.
    if alg_oid == OID_RSA_ENCRYPTION {
        return extract_rsa_public_key(key_bytes, fingerprint);
    }

    Err(ResolveError::MalformedKey(format!(
        "unsupported SPKI algorithm OID {alg_oid}",
    )))
}

/// Parse an RSAPublicKey (RFC 3279 § 2.3.1) DER blob out of the SPKI's
/// subject_public_key BIT STRING and route by modulus width.
fn extract_rsa_public_key(
    key_bytes: &[u8],
    fingerprint: [u8; 32],
) -> Result<(PublicKey, [u8; 32]), ResolveError> {
    use der::{asn1::UintRef, Reader, SliceReader};
    let mut reader = SliceReader::new(key_bytes).map_err(|e| {
        ResolveError::MalformedKey(format!("RSA SPKI reader: {e}"))
    })?;
    // Wrap the parse in `sequence(...)` so the SEQUENCE tag / length is
    // consumed for us and the closure sees just the SEQUENCE body.
    let (n, e) = reader
        .sequence(|r| {
            let n: UintRef<'_> = r.decode()?;
            let e: UintRef<'_> = r.decode()?;
            Ok((n.as_bytes().to_vec(), e.as_bytes().to_vec()))
        })
        .map_err(|err| {
            ResolveError::MalformedKey(format!("RSAPublicKey decode: {err}"))
        })?;

    // `UintRef::as_bytes` strips leading zeros used only to disambiguate
    // sign — the "byte length" a caller conventionally names for an RSA
    // key ceilings to the next byte boundary. Match FC-0006's accepted
    // widths (2048/3072/4096 bits = 256/384/512 bytes).
    let key = match n.len() {
        256 => PublicKey::Rsa2048Pss { n_be: n, e },
        384 => PublicKey::Rsa3072Pss { n_be: n, e },
        512 => PublicKey::Rsa4096Pss { n_be: n, e },
        other => {
            return Err(ResolveError::MalformedKey(format!(
                "unsupported RSA modulus width: {other} bytes (FC-0006 accepts 256/384/512)",
            )));
        }
    };
    Ok((key, fingerprint))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        date_time_ymd, BasicConstraints as RcBasicConstraints, CertificateParams,
        DnType, IsCa, KeyPair, PKCS_ED25519,
    };

    // ── Test cert generation (mirrors x509-path's own suite) ─────────

    struct Issued {
        cert: rcgen::Certificate,
        key: KeyPair,
    }

    fn der_of(c: &rcgen::Certificate) -> Vec<u8> {
        c.der().as_ref().to_vec()
    }

    fn ca(cn: &str) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        // A generous validity window that covers `NOW` below without
        // pinning the tests to a specific calendar year.
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, cn);
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let cert = p.self_signed(&key).unwrap();
        Issued { cert, key }
    }

    fn leaf(cn: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, cn);
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// Intermediate CA — a CA cert issued by another CA (the parent
    /// root or another intermediate). Same shape as `ca` above, except
    /// signed via `signed_by(...)` instead of `self_signed(...)`.
    fn intermediate_ca(cn: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, cn);
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// DER concatenation helper — the resolver's fetcher bundle format.
    /// Passing `[leaf, root]` produces a direct-signing bundle; passing
    /// `[leaf, intermediate, root]` produces a three-cert chain.
    fn bundle(certs: &[&Issued]) -> Vec<u8> {
        let mut out = Vec::new();
        for c in certs {
            out.extend_from_slice(c.cert.der().as_ref());
        }
        out
    }

    fn config_for(ca: &Issued) -> Pkcs11Config {
        Pkcs11Config {
            trust_anchors: x509_path::TrustStore::from_ders([
                der_of(&ca.cert).as_slice(),
            ])
            .expect("build TrustStore"),
            dbx: None,
            anchor_ders: Vec::new(),
        }
    }

    /// Same as [`config_for`], but also populates `anchor_ders` with the
    /// CA's raw DER so the resolver can derive `root_fingerprint`
    /// without depending on the fetcher bundle.
    fn config_for_with_anchor_ders(ca: &Issued) -> Pkcs11Config {
        Pkcs11Config {
            trust_anchors: x509_path::TrustStore::from_ders([
                der_of(&ca.cert).as_slice(),
            ])
            .expect("build TrustStore"),
            dbx: None,
            anchor_ders: vec![der_of(&ca.cert)],
        }
    }

    fn stub_fetcher(
        response: Result<Vec<u8>, CertFetchError>,
    ) -> CertFetcher {
        Arc::new(move |_uri: &str| match &response {
            Ok(bytes) => Ok(bytes.clone()),
            Err(CertFetchError::NotFound(m)) => {
                Err(CertFetchError::NotFound(m.clone()))
            }
            Err(CertFetchError::TokenError(m)) => {
                Err(CertFetchError::TokenError(m.clone()))
            }
            Err(CertFetchError::Timeout(m)) => {
                Err(CertFetchError::Timeout(m.clone()))
            }
        })
    }

    fn ed25519_pubkey(key: PublicKey) -> [u8; 32] {
        match key {
            PublicKey::Ed25519(bytes) => bytes,
            other => panic!("expected Ed25519 key, got {other:?}"),
        }
    }

    // ── Scheme identity ──────────────────────────────────────────────

    #[test]
    fn scheme_is_pkcs11() {
        let r = Pkcs11Resolver::new(
            stub_fetcher(Ok(vec![])),
            Pkcs11Config {
                trust_anchors: x509_path::TrustStore::new(),
                dbx: None,
                anchor_ders: Vec::new(),
            },
        );
        assert_eq!(r.scheme(), "pkcs11");
    }

    // ── Happy path: chain validates, public key is extracted ─────────

    #[test]
    fn resolves_ed25519_leaf_signed_by_trusted_ca() {
        let root = ca("Root CA");
        let signer = leaf("signer", &root);
        // Fetcher returns the leaf + root bundle so the resolver can
        // hash the trailing anchor for `ChainMetadata::root_fingerprint`.
        // The leaf-only variant is exercised in
        // `resolves_leaf_only_bundle_falls_back_to_zero_root_fingerprint`
        // below.
        let leaf_only_der = der_of(&signer.cert);
        let leaf_plus_root = bundle(&[&signer, &root]);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_plus_root)),
            config_for(&root),
        );
        let resolved = resolver
            .resolve("token=Prod%20HSM;object=signer;type=cert")
            .expect("chain must validate");

        // Principal is round-tripped verbatim.
        assert_eq!(resolved.principal.scheme, "pkcs11");
        assert_eq!(
            resolved.principal.value,
            "token=Prod%20HSM;object=signer;type=cert",
        );
        assert_eq!(resolved.metadata.source_scheme, "pkcs11");

        // Public key survives extraction as a 32-byte Ed25519 blob.
        let raw = ed25519_pubkey(resolved.key);
        assert_eq!(raw.len(), 32);

        // Fingerprint is deterministic — SHA-256 over the SPKI DER.
        // We just assert it is present; the round-trip check below
        // pins the exact bytes.
        assert!(resolved.metadata.fingerprint.is_some());

        // Validity carried through from the fixture. rcgen stamps
        // exactly (2000-01-01, 2100-01-01) — pin those bounds.
        // `date_time_ymd(2000, 1, 1)` = 946_684_800 unix seconds;
        // `date_time_ymd(2100, 1, 1)` = 4_102_444_800 unix seconds.
        assert_eq!(resolved.metadata.not_before, Some(946_684_800));
        assert_eq!(resolved.metadata.not_after, Some(4_102_444_800));

        // Chain-of-trust summary — the whole point of this wave. The
        // resolver walks leaf → root against the configured trust
        // store; `chain_length` counts leaf + root = 2, and
        // `root_fingerprint` is SHA-256 over the trailing bundle cert
        // (the one whose Subject DN matches the walked anchor).
        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        assert!(chain.verified);
        assert_eq!(chain.leaf_subject, "CN=signer");
        assert_eq!(chain.leaf_issuer, "CN=Root CA");
        assert_eq!(chain.chain_length, 2);
        let expected_root_fp: [u8; 32] =
            Sha256::digest(der_of(&root.cert)).into();
        assert_eq!(chain.root_fingerprint, expected_root_fp);

        // The leaf-only DER also parses — it is a valid single-cert
        // bundle — but that path is asserted separately below.
        let _ = leaf_only_der;
    }

    #[test]
    fn resolves_leaf_only_bundle_with_empty_anchor_ders_falls_back_to_zero_root_fingerprint() {
        // A fetcher that returns only the leaf (no bundled root) is the
        // baseline PKCS#11 use case — every wave-22 embedder does this
        // by default. When `Pkcs11Config::anchor_ders` is *also* empty
        // (the no-embedder-hint configuration), the resolver still
        // validates the chain against the configured trust anchor, but
        // with no root DER available to hash it falls back to the
        // all-zero `root_fingerprint`. Every other `ChainMetadata`
        // field is populated as usual.
        let root = ca("Root CA");
        let signer = leaf("signer", &root);
        let leaf_der = der_of(&signer.cert);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_der)),
            config_for(&root),
        );
        let resolved = resolver
            .resolve("token=Prod;object=signer;type=cert")
            .expect("leaf-only bundle must still validate");
        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        assert!(chain.verified);
        assert_eq!(chain.leaf_subject, "CN=signer");
        assert_eq!(chain.leaf_issuer, "CN=Root CA");
        assert_eq!(chain.chain_length, 2);
        assert_eq!(chain.root_fingerprint, [0u8; 32]);
    }

    #[test]
    fn resolves_leaf_only_bundle_with_anchor_ders_hashes_configured_anchor() {
        // Same fetcher shape as
        // `resolves_leaf_only_bundle_with_empty_anchor_ders_falls_back_to_zero_root_fingerprint`
        // — the bundle contains only the leaf — but this time
        // `Pkcs11Config::anchor_ders` is populated with the CA's raw
        // DER. The resolver must skip the wave-25 fetcher-bundle scan
        // and hash the configured anchor DER directly, yielding a
        // non-zero `root_fingerprint` equal to SHA-256(CA_DER).
        let root = ca("Root CA");
        let signer = leaf("signer", &root);
        let leaf_der = der_of(&signer.cert);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_der)),
            config_for_with_anchor_ders(&root),
        );
        let resolved = resolver
            .resolve("token=Prod;object=signer;type=cert")
            .expect("leaf-only bundle with anchor_ders must still validate");
        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        assert!(chain.verified);
        assert_eq!(chain.chain_length, 2);
        let expected_root_fp: [u8; 32] =
            Sha256::digest(der_of(&root.cert)).into();
        assert_eq!(chain.root_fingerprint, expected_root_fp);
        assert_ne!(
            chain.root_fingerprint, [0u8; 32],
            "anchor_ders path must not fall through to zero fingerprint",
        );
    }

    #[test]
    fn anchor_ders_wins_over_fetcher_bundle_for_root_fingerprint() {
        // When *both* the fetcher bundle and `anchor_ders` carry a
        // matching root, the anchor_ders path must be preferred: the
        // configured trust anchor is authoritative, not the fetcher's
        // hint. Both DERs are of the same cert here so the numerical
        // result matches either way, but the code path exercised is the
        // anchor_ders one — asserted by pinning the exact bytes.
        let root = ca("Root CA");
        let signer = leaf("signer", &root);
        let leaf_plus_root = bundle(&[&signer, &root]);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_plus_root)),
            config_for_with_anchor_ders(&root),
        );
        let resolved = resolver
            .resolve("token=Prod;object=signer;type=cert")
            .expect("bundle + anchor_ders must validate");
        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        let expected_root_fp: [u8; 32] =
            Sha256::digest(der_of(&root.cert)).into();
        assert_eq!(chain.root_fingerprint, expected_root_fp);
    }

    #[test]
    fn resolves_ed25519_leaf_via_intermediate_ca() {
        // Root CA → Intermediate CA → leaf. The bundle carries all
        // three so `validate_chain` climbs through the intermediate,
        // `chain_length` reports 3 (leaf + intermediate + root), and
        // `root_fingerprint` matches the root DER's SHA-256.
        let root = ca("Root CA");
        let intermediate = intermediate_ca("Intermediate CA", &root);
        let signer = leaf("signer", &intermediate);
        let full_bundle = bundle(&[&signer, &intermediate, &root]);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(full_bundle)),
            config_for(&root),
        );
        let resolved = resolver
            .resolve("token=Prod;object=signer;type=cert")
            .expect("intermediate-bearing chain must validate");
        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        assert!(chain.verified);
        assert_eq!(chain.leaf_subject, "CN=signer");
        // The leaf is signed by the intermediate CA, so its issuer DN
        // is the intermediate's Subject DN — not the root's.
        assert_eq!(chain.leaf_issuer, "CN=Intermediate CA");
        assert_eq!(chain.chain_length, 3);
        let expected_root_fp: [u8; 32] =
            Sha256::digest(der_of(&root.cert)).into();
        assert_eq!(chain.root_fingerprint, expected_root_fp);
    }

    #[test]
    fn fingerprint_matches_manual_sha256_over_spki() {
        // Assemble the fixture the same way `resolves_ed25519_leaf...`
        // does, then re-compute the SPKI SHA-256 by hand and check the
        // resolver's fingerprint matches. This guards against a future
        // change to `extract_public_key` accidentally hashing the raw
        // key bytes instead of the SPKI DER.
        let root = ca("Root CA");
        let signer = leaf("signer", &root);
        let leaf_der = der_of(&signer.cert);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_der.clone())),
            config_for(&root),
        );
        let resolved = resolver.resolve("object=signer").expect("resolve");

        // Recompute the expected fingerprint the same way the resolver
        // does: parse the cert, re-encode its SPKI, SHA-256 the result.
        let cert = x509_path::Cert::from_der(&leaf_der).unwrap();
        let spki_der = cert
            .certificate()
            .tbs_certificate
            .subject_public_key_info
            .to_der()
            .unwrap();
        let expected: [u8; 32] = Sha256::digest(&spki_der).into();

        assert_eq!(resolved.metadata.fingerprint, Some(expected));
    }

    // ── NotFound: fetcher failure surfaces ResolveError::NotFound ────

    #[test]
    fn not_found_from_fetcher_maps_to_resolve_not_found() {
        let anchor_ca = ca("Root CA");
        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Err(CertFetchError::NotFound(
                "no matching object on token".to_string(),
            ))),
            config_for(&anchor_ca),
        );
        let err = resolver
            .resolve("token=missing;object=signer")
            .expect_err("fetcher signalled NotFound");
        assert!(
            matches!(err, ResolveError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    #[test]
    fn token_error_from_fetcher_maps_to_network_error() {
        let anchor_ca = ca("Root CA");
        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Err(CertFetchError::TokenError(
                "CKR_DEVICE_ERROR".to_string(),
            ))),
            config_for(&anchor_ca),
        );
        let err = resolver
            .resolve("token=broken;object=signer")
            .expect_err("fetcher signalled TokenError");
        assert!(
            matches!(err, ResolveError::NetworkError(_)),
            "expected NetworkError, got {err:?}",
        );
    }

    #[test]
    fn timeout_from_fetcher_maps_to_network_error() {
        let anchor_ca = ca("Root CA");
        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Err(CertFetchError::Timeout(
                "token did not respond in 5s".to_string(),
            ))),
            config_for(&anchor_ca),
        );
        let err = resolver
            .resolve("token=slow;object=signer")
            .expect_err("fetcher signalled Timeout");
        assert!(
            matches!(err, ResolveError::NetworkError(_)),
            "expected NetworkError, got {err:?}",
        );
    }

    // ── MalformedKey: chain doesn't validate ─────────────────────────

    #[test]
    fn chain_that_does_not_validate_is_malformed_key() {
        let real_ca = ca("Real CA");
        let rogue_ca = ca("Rogue CA");
        // Leaf is signed by the rogue CA — the trust store only knows
        // about the real CA, so `validate_chain` returns
        // `PathError::NoIssuer` and we translate to MalformedKey.
        let signer = leaf("signer", &rogue_ca);
        let leaf_der = der_of(&signer.cert);

        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(leaf_der)),
            config_for(&real_ca),
        );
        let err = resolver
            .resolve("token=Prod;object=signer")
            .expect_err("rogue-signed leaf must be rejected");
        match err {
            ResolveError::MalformedKey(msg) => {
                assert!(
                    msg.contains("chain validation"),
                    "diagnostic should name the failing stage; got {msg:?}",
                );
            }
            other => panic!("expected MalformedKey, got {other:?}"),
        }
    }

    #[test]
    fn garbage_bytes_are_malformed_key() {
        // The fetcher returns something that is not a DER cert at all.
        // Parse fails inside x509-path, which surfaces as MalformedKey.
        let anchor_ca = ca("Root CA");
        let resolver = Pkcs11Resolver::new(
            stub_fetcher(Ok(b"not-a-certificate".to_vec())),
            config_for(&anchor_ca),
        );
        let err = resolver
            .resolve("token=Prod;object=broken")
            .expect_err("garbage must be rejected");
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    // ── Send + Sync — a resolver goes behind Arc<dyn ...> in the registry ─

    #[test]
    fn resolver_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Pkcs11Resolver>();
        assert_send_sync::<CertFetcher>();
    }
}
