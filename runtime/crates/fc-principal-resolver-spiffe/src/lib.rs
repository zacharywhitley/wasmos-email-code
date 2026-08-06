//! FortuneCookie principal resolver for the `spiffe` scheme
//! (SPIFFE X.509-SVID).
//!
//! Normative references:
//!
//! - FC-0021 § Reserved scheme names — the `spiffe` scheme name is
//!   reserved for embedder-supplied resolvers. No default implementation
//!   ships in `fc-principal-resolver`; this crate provides the
//!   reference implementation.
//! - SPIFFE X.509-SVID Specification v1.0.4
//!   (<https://github.com/spiffe/spiffe/blob/main/standards/X509-SVID.md>).
//!   The leaf-SVID conformance checks in [`SpiffeResolver::resolve`]
//!   mirror §4 of that spec: URI SAN presence + shape, non-CA leaf, no
//!   `keyCertSign` bit.
//! - FC-0022 (fetcher-injection pattern). Motivates keeping the
//!   Workload-API transport out of this crate — an embedder wires the
//!   fetcher against `spiffe-tls-cert-resolver` or a hand-rolled
//!   ~50-LOC Unix-socket + protobuf client and this crate stays a pure
//!   Rust chain-validator.
//!
//! # What this crate does
//!
//! On [`SpiffeResolver::resolve`]:
//!
//! 1. Confirm `value` reconstructs to a SPIFFE ID of the shape
//!    `spiffe://<trust-domain>/<path>`. The trust-domain slug is what
//!    keys into the [`TrustBundle`] at chain-validation time.
//! 2. Call the injected [`SvidFetcher`] with the full `spiffe://...`
//!    URI. The fetcher returns the leaf X.509-SVID DER, optionally
//!    followed by intermediate DERs concatenated in leaf-to-root order.
//! 3. Enforce the SPIFFE X.509-SVID §4 leaf conformance checks:
//!    - Exactly one `id-ce-subjectAltName` extension carrying at least
//!      one URI SAN matching the requested `spiffe://...` URI byte-for-byte.
//!    - `basicConstraints.cA` MUST be `FALSE` (or the extension absent).
//!    - `keyUsage`, if present, MUST NOT include the `keyCertSign` bit.
//! 4. Walk the chain leaf → intermediates → trust anchor, verifying
//!    each hop's ECDSA-P256-with-SHA-256 signature with the `p256`
//!    crate. Anchors come from the [`TrustBundle`] entry keyed on the
//!    SVID's trust domain. Signature algorithms other than P-256 are
//!    surfaced as [`ResolveError::UnsupportedScheme`] rather than a
//!    silent chain-invalid — this MVP is P-256-only per FC-0022.
//! 5. Extract the leaf's `SubjectPublicKeyInfo` → [`PublicKey::P256`]
//!    (SEC1 uncompressed point), compute a SHA-256 fingerprint over
//!    the SPKI DER, and carry the cert's validity window through as
//!    `not_before` / `not_after` on the resolved metadata.
//!
//! # Non-goals
//!
//! - No direct dep on any SPIFFE SDK crate. Version isolation is the
//!   whole point of the fetcher pattern.
//! - No JWT-SVID support. The SPIFFE JWT-SVID spec is a distinct
//!   verification pipeline (JWS over trust-bundle JWK sets); a follow-on
//!   crate can add it without touching this X.509-SVID surface.
//! - No revocation-set support in this MVP. SPIFFE's canonical
//!   revocation mechanism is short SVID TTLs + workload-API refresh;
//!   layering an FC-side `dbx` on top adds friction without a
//!   documented threat model.
//!
//! # Constructing a resolver
//!
//! Real deployments wire an [`SvidFetcher`] that speaks the SPIFFE
//! Workload API (typically over a Unix domain socket at
//! `unix:///tmp/agent.sock` or wherever `SPIFFE_ENDPOINT_SOCKET`
//! points). Tests wire a synthetic fetcher that returns fixed DER
//! bytes; see the crate's own test suite for the shape.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use der::{Decode, Encode, Reader};
use fc_manifest::Principal;
use fc_principal_resolver::{
    PrincipalResolver, ResolveError, ResolveMetadata, ResolvedPrincipal,
};
use fc_signature::PublicKey;
use sha2::{Digest, Sha256};
use thiserror::Error;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, KeyUsages, SubjectAltName};
use x509_cert::Certificate;

/// The scheme this resolver owns — the literal `"spiffe"` slug used by
/// [`fc_principal_resolver::PrincipalResolverRegistry`] as the dispatch
/// key. Exposed as a constant so registration sites can spell it once
/// and callers who need to compare a [`Principal::scheme`] against it
/// get a symbolic reference.
pub const SVID_SCHEME: &str = "spiffe";

// ---------------------------------------------------------------------------
// OID constants
// ---------------------------------------------------------------------------

/// OID for `ecPublicKey` (RFC 5480 § 2.1.1). SPIFFE X.509-SVIDs almost
/// always carry an ECDSA-P256 key under this algorithm identifier.
const OID_EC_PUBLIC_KEY: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");

/// OID for the NIST P-256 curve parameters (RFC 5480 § 2.1.1.1).
const OID_P256: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");

/// OID for `ecdsa-with-SHA256` (RFC 5758 § 3.2). The only cert-signing
/// algorithm this MVP verifies — any other OID surfaces as
/// [`ResolveError::UnsupportedScheme`].
const OID_ECDSA_WITH_SHA256: const_oid::ObjectIdentifier =
    const_oid::ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");

// ---------------------------------------------------------------------------
// SvidFetcher — the injection point
// ---------------------------------------------------------------------------

/// Embedder-supplied callback that fetches the X.509-SVID DER for a
/// SPIFFE ID.
///
/// The closure receives the full `spiffe://<trust-domain>/<path>` URI
/// reconstructed from the [`Principal`] (`SVID_SCHEME`, `value`) pair so
/// the fetcher sees exactly what the workload was asked to identify.
/// The recommended production implementation wraps
/// `spiffe-tls-cert-resolver` or opens the Workload API endpoint
/// (`SPIFFE_ENDPOINT_SOCKET`) directly against the ~50 LOC of
/// Unix-socket + protobuf glue documented in SPIFFE Workload API v0.7.
///
/// # Bundle format
///
/// The returned bytes are interpreted as a **DER concatenation** of one
/// or more X.509 certificates:
///
/// - A single `Certificate` DER — the leaf X.509-SVID on its own.
///   The chain is walked against whatever anchors the configured
///   [`TrustBundle`] carries for the SVID's trust domain.
/// - `leaf || intermediate(s)` — the leaf followed by any
///   intermediate CAs the Workload API surfaces. The last intermediate
///   MUST chain to an anchor in the [`TrustBundle`] entry for the
///   SVID's trust domain; if it does not, the resolve fails
///   [`ResolveError::MalformedKey`].
///
/// The trust-domain root itself is NOT expected to appear in the
/// bundle — it lives in the [`TrustBundle`] out-of-band. Extra copies
/// of an anchor are tolerated (parsed and skipped at anchor-match
/// time).
pub type SvidFetcher =
    Arc<dyn Fn(&str) -> Result<Vec<u8>, SvidFetchError> + Send + Sync>;

/// Failures a [`SvidFetcher`] can surface. The [`PrincipalResolver`]
/// impl below maps each variant to the appropriate [`ResolveError`]
/// class.
#[derive(Debug, Error)]
pub enum SvidFetchError {
    /// The Workload API has no SVID registered for the requested URI.
    /// Surfaces as [`ResolveError::NotFound`] — a permanent "no such
    /// principal", not a transient failure.
    #[error("SVID not found: {0}")]
    NotFound(String),
    /// The Workload API socket / transport failed — socket refused,
    /// stream reset, protobuf decode error. Surfaces as
    /// [`ResolveError::NetworkError`] because the caller can retry.
    #[error("SPIFFE Workload API transport error: {0}")]
    TransportError(String),
    /// The fetcher gave up waiting for the SVID stream to yield a
    /// response. Also surfaced as [`ResolveError::NetworkError`].
    #[error("SPIFFE Workload API timeout: {0}")]
    Timeout(String),
}

// ---------------------------------------------------------------------------
// TrustBundle
// ---------------------------------------------------------------------------

/// Per-trust-domain X.509 trust anchors for SPIFFE X.509-SVID
/// validation.
///
/// SPIFFE explicitly binds trust anchors to the trust domain of the
/// SVID being validated: a workload in trust domain `example.org`
/// MUST NOT be validated against an anchor federated for
/// `other.example.com`. This struct enforces that at lookup time — the
/// resolver reads the SVID URI, parses its trust domain, and asks the
/// bundle only for anchors under that key.
///
/// Each anchor is stored as a DER-encoded root certificate. Anchors
/// are parsed once at construction so `resolve` never re-parses them
/// on the hot path.
#[derive(Debug, Default, Clone)]
pub struct TrustBundle {
    // Key: trust-domain slug (the `<trust-domain>` half of
    // `spiffe://<trust-domain>/<path>`). Value: the CA certs that
    // terminate a valid chain for that trust domain.
    //
    // The certs are held as parsed `Certificate`s (not raw DER) so the
    // hot path can pull their SPKI + subject DN without re-parsing on
    // every resolve.
    anchors: HashMap<String, Vec<Certificate>>,
}

impl TrustBundle {
    /// Construct an empty bundle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `anchor_ders` (one or more DER-encoded CA certs) as
    /// valid anchors for `trust_domain`.
    ///
    /// Multiple calls under the same `trust_domain` append — a
    /// federated bundle that trusts two CAs for the same trust domain
    /// can register them in either order. Duplicate DERs are stored as
    /// duplicates; the chain walker matches on subject DN + signature
    /// verification so the extra copies are inert.
    pub fn add_trust_domain<'a>(
        &mut self,
        trust_domain: impl Into<String>,
        anchor_ders: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<(), TrustBundleError> {
        let td = trust_domain.into();
        let entry = self.anchors.entry(td.clone()).or_default();
        for der in anchor_ders {
            let cert = Certificate::from_der(der).map_err(|e| {
                TrustBundleError::InvalidAnchor {
                    trust_domain: td.clone(),
                    detail: format!("DER decode: {e}"),
                }
            })?;
            entry.push(cert);
        }
        Ok(())
    }

    /// Look up the anchor list for `trust_domain`. Returns an empty
    /// slice if the bundle has no entry for that trust domain, so
    /// callers can short-circuit with "no anchors → chain cannot
    /// validate".
    pub fn anchors_for(&self, trust_domain: &str) -> &[Certificate] {
        self.anchors
            .get(trust_domain)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Every trust domain currently registered, sorted alphabetically.
    /// Diagnostic-friendly output for "no anchors for trust domain X;
    /// known: [...]" error messages.
    pub fn known_trust_domains(&self) -> Vec<String> {
        let mut out: Vec<String> = self.anchors.keys().cloned().collect();
        out.sort();
        out
    }
}

/// Errors surfaced by [`TrustBundle::add_trust_domain`].
#[derive(Debug, Error)]
pub enum TrustBundleError {
    /// An anchor DER supplied to [`TrustBundle::add_trust_domain`]
    /// failed to parse as an X.509 `Certificate`. The `trust_domain`
    /// field carries the trust-domain slug the caller was trying to
    /// register under so a config-loader can point the operator at the
    /// bad row.
    #[error("invalid trust anchor for trust domain {trust_domain:?}: {detail}")]
    InvalidAnchor {
        /// The trust-domain slug the operator was registering under.
        trust_domain: String,
        /// Human-readable detail about the parse failure.
        detail: String,
    },
}

// ---------------------------------------------------------------------------
// SpiffeConfig / SpiffeResolver
// ---------------------------------------------------------------------------

/// Bundled configuration for a [`SpiffeResolver`].
///
/// Separated from the resolver so an embedder can populate the trust
/// bundle out-of-band and hand the whole blob to
/// [`SpiffeResolver::new`].
pub struct SpiffeConfig {
    /// Per-trust-domain anchors used at chain-validation time. A trust
    /// domain the bundle has no entry for produces
    /// [`ResolveError::NotFound`] — the resolver treats "unknown trust
    /// domain" the same way it treats "unknown SVID URI" because both
    /// are permanent, out-of-band-fixable configuration errors from
    /// the caller's point of view.
    pub trust_bundle: TrustBundle,
}

/// [`PrincipalResolver`] for `spiffe` principals — SPIFFE X.509-SVID
/// validation.
///
/// The type-erasure through `Arc<dyn PrincipalResolver>` happens once
/// the resolver is registered; this bare struct is what an embedder
/// constructs at start-up.
pub struct SpiffeResolver {
    fetcher: SvidFetcher,
    trust_bundle: TrustBundle,
}

impl SpiffeResolver {
    /// Construct a resolver.
    ///
    /// `fetcher` fetches the leaf X.509-SVID (and optionally
    /// intermediates) for a `spiffe://...` URI; `config` supplies the
    /// per-trust-domain anchor set used during chain validation.
    pub fn new(fetcher: SvidFetcher, config: SpiffeConfig) -> Self {
        Self {
            fetcher,
            trust_bundle: config.trust_bundle,
        }
    }
}

impl PrincipalResolver for SpiffeResolver {
    fn scheme(&self) -> &str {
        SVID_SCHEME
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        // Reconstruct the on-wire SPIFFE URI. The `Principal.value`
        // carries the `//trust-domain/path` half (whatever appeared
        // after `spiffe:` in the CBOR envelope); gluing the scheme
        // back on gives the fetcher the exact URI the SVID is bound
        // to.
        let uri = format!("{SVID_SCHEME}:{value}");

        // 1. Parse the URI shape up-front so a garbage `value` fails
        //    before we spend a socket call. The trust domain we extract
        //    here is also the key we use to look up anchors below.
        let trust_domain = parse_spiffe_uri(&uri)?;

        // 2. Fetch the raw bundle bytes via the injected callback.
        let bundle_bytes = (self.fetcher)(&uri).map_err(|e| match e {
            SvidFetchError::NotFound(msg) => {
                ResolveError::NotFound(format!("spiffe {uri}: {msg}"))
            }
            SvidFetchError::TransportError(msg) => {
                ResolveError::NetworkError(format!("spiffe {uri}: {msg}"))
            }
            SvidFetchError::Timeout(msg) => {
                ResolveError::NetworkError(format!("spiffe {uri}: {msg}"))
            }
        })?;

        // 3. Split into leaf + intermediates.
        let bundle_ders = parse_cert_bundle(&bundle_bytes).map_err(|e| {
            ResolveError::MalformedKey(format!("spiffe {uri}: {e}"))
        })?;

        let leaf = Certificate::from_der(&bundle_ders[0]).map_err(|e| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: leaf cert parse: {e}"
            ))
        })?;

        let mut intermediates: Vec<Certificate> =
            Vec::with_capacity(bundle_ders.len().saturating_sub(1));
        for (i, der) in bundle_ders.iter().enumerate().skip(1) {
            let cert = Certificate::from_der(der).map_err(|e| {
                ResolveError::MalformedKey(format!(
                    "spiffe {uri}: bundle cert[{i}] parse: {e}"
                ))
            })?;
            intermediates.push(cert);
        }

        // 4. SPIFFE X.509-SVID §4 leaf conformance checks.
        enforce_leaf_svid_shape(&leaf, &uri)?;

        // 5. Chain walk against the trust-domain-scoped anchor set.
        let anchors = self.trust_bundle.anchors_for(trust_domain);
        if anchors.is_empty() {
            // A trust domain the operator never registered is a
            // permanent config error, not a transient network problem.
            return Err(ResolveError::NotFound(format!(
                "spiffe {uri}: no trust anchors registered for trust domain {trust_domain:?}; known: [{}]",
                self.trust_bundle.known_trust_domains().join(", "),
            )));
        }
        validate_chain(&leaf, &intermediates, anchors, &uri)?;

        // 6. Extract the leaf's public key + fingerprint + validity.
        let (key, fingerprint) = extract_public_key(&leaf, &uri)?;
        let validity = &leaf.tbs_certificate.validity;
        let not_before = validity.not_before.to_unix_duration().as_secs() as i64;
        let not_after = validity.not_after.to_unix_duration().as_secs() as i64;

        // 7. Optional now-window sanity check. The chain walker also
        //    enforces per-hop validity so this is belt-and-braces, but
        //    surfacing "SVID has expired" as a NotFound-adjacent error
        //    on the leaf itself gives clearer diagnostics than
        //    "chain validation failed at leaf".
        let now_unix = current_unix_seconds();
        if now_unix > 0 {
            let now_signed = now_unix as i64;
            if now_signed < not_before {
                return Err(ResolveError::MalformedKey(format!(
                    "spiffe {uri}: SVID not yet valid (not_before={not_before}, now={now_signed})",
                )));
            }
            if now_signed > not_after {
                return Err(ResolveError::MalformedKey(format!(
                    "spiffe {uri}: SVID expired (not_after={not_after}, now={now_signed})",
                )));
            }
        }

        Ok(ResolvedPrincipal {
            principal: Principal {
                scheme: SVID_SCHEME.to_string(),
                value: value.to_string(),
            },
            key,
            metadata: ResolveMetadata {
                source_scheme: SVID_SCHEME.to_string(),
                fingerprint: Some(fingerprint),
                not_before: Some(not_before),
                not_after: Some(not_after),
            },
        })
    }
}

// ---------------------------------------------------------------------------
// SPIFFE URI parsing
// ---------------------------------------------------------------------------

/// Parse a SPIFFE URI (`spiffe://<trust-domain>/<path>`) into its
/// trust-domain slug.
///
/// The URI is validated for the shape SPIFFE mandates:
///
/// - Scheme prefix MUST be exactly `spiffe://` (case-sensitive per
///   SPIFFE ID spec §2).
/// - Trust domain MUST be non-empty and MUST NOT itself contain `/`.
/// - The path portion (everything after the trust domain) MUST begin
///   with `/`. The empty-path form `spiffe://<trust-domain>` (no
///   trailing `/`) is rejected — SPIFFE reserves the trust-domain-only
///   ID for the trust bundle itself, and no workload SVID should carry
///   it.
///
/// Returns the trust-domain slug on success; anything else is
/// [`ResolveError::MalformedKey`].
fn parse_spiffe_uri(uri: &str) -> Result<&str, ResolveError> {
    const PREFIX: &str = "spiffe://";
    let rest = uri.strip_prefix(PREFIX).ok_or_else(|| {
        ResolveError::MalformedKey(format!(
            "SPIFFE URI must start with {PREFIX:?}; got {uri:?}",
        ))
    })?;

    // Split at the first '/' — that separates <trust-domain> from
    // <path>. `find` (rather than `splitn`) keeps the borrow lifetime
    // straight for the return.
    let slash = rest.find('/').ok_or_else(|| {
        ResolveError::MalformedKey(format!(
            "SPIFFE URI is missing a workload path: {uri:?}",
        ))
    })?;
    let trust_domain = &rest[..slash];
    let path = &rest[slash + 1..];

    if trust_domain.is_empty() {
        return Err(ResolveError::MalformedKey(format!(
            "SPIFFE URI has empty trust domain: {uri:?}",
        )));
    }
    if path.is_empty() {
        // A trailing bare slash (`spiffe://td/`) is a workload path of
        // zero length; SPIFFE ID §2 requires a non-empty path.
        return Err(ResolveError::MalformedKey(format!(
            "SPIFFE URI has empty workload path: {uri:?}",
        )));
    }
    Ok(trust_domain)
}

// ---------------------------------------------------------------------------
// Bundle parsing
// ---------------------------------------------------------------------------

/// Parse the fetcher's response as a DER concatenation of one or more
/// X.509 certificates. Mirrors the shape used by
/// `fc-principal-resolver-pkcs11` so operators who ship both resolvers
/// see the same fetcher contract.
fn parse_cert_bundle(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut reader = der::SliceReader::new(bytes)
        .map_err(|e| format!("bundle reader init: {e}"))?;

    let mut ders: Vec<Vec<u8>> = Vec::new();
    while !reader.is_finished() {
        let start: usize = reader
            .position()
            .try_into()
            .map_err(|e| format!("bundle position: {e}"))?;
        // Decoding advances the reader past the cert's SEQUENCE;
        // capturing the byte range between `start` and `end` gives us
        // the original DER slice without re-encoding.
        let _cert = Certificate::decode(&mut reader)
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

// ---------------------------------------------------------------------------
// SPIFFE X.509-SVID §4 leaf conformance
// ---------------------------------------------------------------------------

/// Enforce the SPIFFE X.509-SVID §4 leaf checks:
///
/// - Exactly one `subjectAltName` extension carrying at least one URI
///   SAN, and one of those URI SANs MUST equal the requested `uri`
///   byte-for-byte.
/// - `basicConstraints.cA` MUST be `FALSE` (or the extension absent).
/// - If a `keyUsage` extension is present, it MUST NOT set
///   `keyCertSign`.
///
/// A leaf that violates any of these fails
/// [`ResolveError::MalformedKey`] — the SVID is structurally wrong for
/// its role, distinct from "chain doesn't validate".
fn enforce_leaf_svid_shape(
    leaf: &Certificate,
    uri: &str,
) -> Result<(), ResolveError> {
    // ── URI SAN ─────────────────────────────────────────────────────
    // `TbsCertificateInner::get::<SubjectAltName>()` parses the single
    // SAN extension (id-ce-subjectAltName = 2.5.29.17). RFC 5280 §4.2
    // forbids duplicates of the same extension OID in one cert; `get`
    // returns an error in that case, which we surface as MalformedKey.
    let san = leaf
        .tbs_certificate
        .get::<SubjectAltName>()
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "leaf subjectAltName decode: {e}"
            ))
        })?
        .ok_or_else(|| {
            ResolveError::MalformedKey(
                "leaf SVID is missing the required subjectAltName URI extension"
                    .to_string(),
            )
        })?
        .1;

    let mut matched = false;
    for general_name in san.0.iter() {
        if let GeneralName::UniformResourceIdentifier(ia5) = general_name {
            // `Ia5String::as_str` returns the underlying ASCII slice —
            // no allocation, and SPIFFE IDs are ASCII by spec.
            if ia5.as_str() == uri {
                matched = true;
                break;
            }
        }
    }
    if !matched {
        return Err(ResolveError::MalformedKey(format!(
            "leaf SVID has no URI SAN matching requested principal {uri:?}",
        )));
    }

    // ── BasicConstraints ────────────────────────────────────────────
    // Missing extension defaults to `cA=false`; only the explicit
    // `cA=true` case is a violation.
    if let Some((_critical, bc)) = leaf
        .tbs_certificate
        .get::<BasicConstraints>()
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "leaf basicConstraints decode: {e}"
            ))
        })?
    {
        if bc.ca {
            return Err(ResolveError::MalformedKey(
                "leaf SVID has basicConstraints.cA=true; SPIFFE §4 forbids"
                    .to_string(),
            ));
        }
    }

    // ── KeyUsage ────────────────────────────────────────────────────
    // Extension is optional; when present, it MUST NOT include
    // `keyCertSign` on a leaf SVID.
    if let Some((_critical, ku)) = leaf
        .tbs_certificate
        .get::<KeyUsage>()
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "leaf keyUsage decode: {e}"
            ))
        })?
    {
        if ku.0.contains(KeyUsages::KeyCertSign) {
            return Err(ResolveError::MalformedKey(
                "leaf SVID has keyUsage.keyCertSign set; SPIFFE §4 forbids"
                    .to_string(),
            ));
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Chain validation
// ---------------------------------------------------------------------------

/// Walk `leaf` → `intermediates...` → one of `anchors`, verifying each
/// hop's ECDSA-P256-with-SHA-256 signature.
///
/// The walker is deliberately minimal:
///
/// - Issuer matching is subject DN → issuer DN (byte-exact via
///   `Name::to_der`), the same criterion `x509-path` uses.
/// - Signature verification uses the p256 crate directly. Any
///   signature algorithm other than `ecdsa-with-SHA256` on any hop
///   surfaces as [`ResolveError::UnsupportedScheme`] rather than a
///   silent chain-invalid.
/// - Validity windows are enforced per hop against the current wall
///   clock. `SystemTime::now()` before `UNIX_EPOCH` is treated as "no
///   time source, skip validity checks" — matches the behaviour of
///   `fc-principal-resolver-pkcs11`.
fn validate_chain(
    leaf: &Certificate,
    intermediates: &[Certificate],
    anchors: &[Certificate],
    uri: &str,
) -> Result<(), ResolveError> {
    let now_unix = current_unix_seconds();

    // Cap the walk depth so a maliciously-cyclic bundle can never
    // spin us. In practice SVID chains are 2 or 3 hops.
    const MAX_HOPS: usize = 16;
    let mut current = leaf;
    for _hop in 0..MAX_HOPS {
        check_validity(current, now_unix, uri)?;

        // Try the trust anchors first — the leaf may be directly
        // signed by an anchor in the two-cert SPIFFE-common case.
        if let Some(anchor) = anchors
            .iter()
            .find(|a| dn_equals(&a.tbs_certificate.subject, &current.tbs_certificate.issuer))
        {
            verify_signature(current, anchor, uri)?;
            check_validity(anchor, now_unix, uri)?;
            return Ok(());
        }

        // Otherwise, look for an intermediate whose subject matches
        // the current cert's issuer.
        let issuer = intermediates.iter().find(|c| {
            dn_equals(&c.tbs_certificate.subject, &current.tbs_certificate.issuer)
        });
        let Some(issuer) = issuer else {
            return Err(ResolveError::MalformedKey(format!(
                "spiffe {uri}: chain validation: no issuer found for subject {:?}",
                dn_display(&current.tbs_certificate.subject),
            )));
        };
        verify_signature(current, issuer, uri)?;
        current = issuer;
    }

    Err(ResolveError::MalformedKey(format!(
        "spiffe {uri}: chain validation: exceeded {MAX_HOPS} hops without reaching a trust anchor",
    )))
}

/// Byte-exact DN comparison via `Name::to_der`. Two DNs that differ
/// only in encoding (e.g. `PrintableString` vs `UTF8String` for the
/// same textual value) are treated as distinct — RFC 5280 §4.1.2.4
/// allows either but chain-validators traditionally match on the DER
/// bytes for simplicity and determinism.
fn dn_equals(a: &x509_cert::name::Name, b: &x509_cert::name::Name) -> bool {
    match (a.to_der(), b.to_der()) {
        (Ok(a_der), Ok(b_der)) => a_der == b_der,
        _ => false,
    }
}

/// Human-readable-ish DN rendering for error messages. Falls back to a
/// byte-length placeholder if encoding fails — the caller only uses
/// this to diagnose "which subject was missing an issuer".
fn dn_display(n: &x509_cert::name::Name) -> String {
    match n.to_der() {
        Ok(der) => format!("<DN {}B>", der.len()),
        Err(_) => "<DN unrenderable>".to_string(),
    }
}

/// Enforce that `cert.tbs_certificate.validity` includes `now_unix`.
/// A `now_unix` of 0 disables the check (matches pkcs11-resolver
/// behaviour when the system clock is unavailable).
fn check_validity(
    cert: &Certificate,
    now_unix: u64,
    uri: &str,
) -> Result<(), ResolveError> {
    if now_unix == 0 {
        return Ok(());
    }
    let validity = &cert.tbs_certificate.validity;
    let nb = validity.not_before.to_unix_duration().as_secs();
    let na = validity.not_after.to_unix_duration().as_secs();
    if now_unix < nb {
        return Err(ResolveError::MalformedKey(format!(
            "spiffe {uri}: chain validation: cert not yet valid (nb={nb}, now={now_unix})",
        )));
    }
    if now_unix > na {
        return Err(ResolveError::MalformedKey(format!(
            "spiffe {uri}: chain validation: cert expired (na={na}, now={now_unix})",
        )));
    }
    Ok(())
}

/// Verify that `issuer` signed `child`, using ECDSA-P256-with-SHA-256.
///
/// Any of these failures surface distinctly:
///
/// - Non-`ecdsa-with-SHA256` signature algorithm on the child →
///   [`ResolveError::UnsupportedScheme`]. Callers that want to widen
///   the accepted algorithm set can register a wrapper resolver, but
///   this MVP is P-256-only per FC-0022.
/// - Non-P-256 issuer key → [`ResolveError::UnsupportedScheme`].
/// - Signature bytes that don't decode as an ECDSA-Sig-Value DER
///   SEQUENCE → [`ResolveError::MalformedKey`].
/// - Verification failure → [`ResolveError::MalformedKey`].
fn verify_signature(
    child: &Certificate,
    issuer: &Certificate,
    uri: &str,
) -> Result<(), ResolveError> {
    // Only ecdsa-with-SHA256 on this MVP.
    if child.signature_algorithm.oid != OID_ECDSA_WITH_SHA256 {
        return Err(ResolveError::UnsupportedScheme(format!(
            "spiffe {uri}: cert signature algorithm {} is not ecdsa-with-SHA256 ({})",
            child.signature_algorithm.oid, OID_ECDSA_WITH_SHA256,
        )));
    }

    // Pull the issuer's SEC1 point out of the SPKI. Anything but
    // ecPublicKey / secp256r1 is unsupported here — a downstream
    // release can add P-384 / Ed25519 without disturbing the surface.
    let issuer_spki = &issuer.tbs_certificate.subject_public_key_info;
    if issuer_spki.algorithm.oid != OID_EC_PUBLIC_KEY {
        return Err(ResolveError::UnsupportedScheme(format!(
            "spiffe {uri}: issuer SPKI algorithm {} is not ecPublicKey",
            issuer_spki.algorithm.oid,
        )));
    }
    let curve_oid: const_oid::ObjectIdentifier = issuer_spki
        .algorithm
        .parameters
        .as_ref()
        .ok_or_else(|| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: issuer SPKI missing curve parameters",
            ))
        })?
        .decode_as()
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: issuer SPKI curve parameters not an OID: {e}"
            ))
        })?;
    if curve_oid != OID_P256 {
        return Err(ResolveError::UnsupportedScheme(format!(
            "spiffe {uri}: issuer key curve {curve_oid} is not P-256 (secp256r1)",
        )));
    }
    let sec1 = issuer_spki.subject_public_key.raw_bytes();
    let verifying_key =
        p256::ecdsa::VerifyingKey::from_sec1_bytes(sec1).map_err(|e| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: issuer SEC1 point rejected: {e}",
            ))
        })?;

    // Re-encode the child's TBS SEQUENCE — DER is canonical so this
    // reproduces the original signed bytes for any well-formed input.
    let tbs_der = child.tbs_certificate.to_der().map_err(|e| {
        ResolveError::MalformedKey(format!(
            "spiffe {uri}: TBS re-encode: {e}",
        ))
    })?;

    // The BIT STRING body of `Certificate.signature` is an ECDSA
    // Sig-Value DER SEQUENCE { r INTEGER, s INTEGER }. p256 has a
    // dedicated parser for that shape.
    let sig_bytes = child.signature.as_bytes().ok_or_else(|| {
        ResolveError::MalformedKey(format!(
            "spiffe {uri}: signature BIT STRING has non-byte-aligned length",
        ))
    })?;
    let signature =
        p256::ecdsa::Signature::from_der(sig_bytes).map_err(|e| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: ECDSA signature DER decode: {e}",
            ))
        })?;

    use p256::ecdsa::signature::Verifier;
    verifying_key.verify(&tbs_der, &signature).map_err(|_| {
        ResolveError::MalformedKey(format!(
            "spiffe {uri}: ECDSA-P256 signature verification failed",
        ))
    })?;

    Ok(())
}

// ---------------------------------------------------------------------------
// SPKI → PublicKey extraction
// ---------------------------------------------------------------------------

/// Pull the leaf public key out of a parsed X.509 certificate and
/// compute a SHA-256 fingerprint over the whole SPKI DER.
///
/// The fingerprint is over the SPKI (not the raw key bytes) so audit
/// paths get an identifier that also covers the algorithm OID and
/// curve parameters — a P-256 key and a same-bytes-with-different-
/// encoding key do not collide.
///
/// This MVP only surfaces `PublicKey::P256`. A leaf SVID that carries
/// an Ed25519 key (rare but permitted by SPIFFE X.509-SVID §3.2)
/// returns [`ResolveError::UnsupportedScheme`] — extending here is a
/// mechanical follow-on.
fn extract_public_key(
    cert: &Certificate,
    uri: &str,
) -> Result<(PublicKey, [u8; 32]), ResolveError> {
    let spki = &cert.tbs_certificate.subject_public_key_info;

    let spki_der = spki.to_der().map_err(|e| {
        ResolveError::MalformedKey(format!("spiffe {uri}: SPKI encode: {e}"))
    })?;
    let fingerprint: [u8; 32] = Sha256::digest(&spki_der).into();

    if spki.algorithm.oid != OID_EC_PUBLIC_KEY {
        return Err(ResolveError::UnsupportedScheme(format!(
            "spiffe {uri}: leaf SPKI algorithm {} is not ecPublicKey; this MVP is P-256-only",
            spki.algorithm.oid,
        )));
    }
    let curve_oid: const_oid::ObjectIdentifier = spki
        .algorithm
        .parameters
        .as_ref()
        .ok_or_else(|| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: leaf SPKI missing curve parameters",
            ))
        })?
        .decode_as()
        .map_err(|e| {
            ResolveError::MalformedKey(format!(
                "spiffe {uri}: leaf SPKI curve parameters not an OID: {e}"
            ))
        })?;
    if curve_oid != OID_P256 {
        return Err(ResolveError::UnsupportedScheme(format!(
            "spiffe {uri}: leaf key curve {curve_oid} is not P-256",
        )));
    }
    let key_bytes = spki.subject_public_key.raw_bytes();
    if key_bytes.len() != 65 || key_bytes[0] != 0x04 {
        return Err(ResolveError::MalformedKey(format!(
            "spiffe {uri}: P-256 SPKI must carry a 65-byte uncompressed SEC1 point; got {} bytes, first byte {:#04x}",
            key_bytes.len(),
            key_bytes.first().copied().unwrap_or(0),
        )));
    }
    Ok((PublicKey::P256(key_bytes.to_vec()), fingerprint))
}

/// Current wall-clock time as POSIX seconds. Returns 0 when the system
/// clock is unavailable / before the epoch, which downstream checks
/// interpret as "skip validity windows".
fn current_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        date_time_ymd, BasicConstraints as RcBasicConstraints, CertificateParams,
        DnType, Ia5String, IsCa, KeyPair, KeyUsagePurpose, SanType,
        PKCS_ECDSA_P256_SHA256,
    };

    // ── Test cert generation ──────────────────────────────────────────
    //
    // rcgen 0.13 supports ECDSA-P256 via `PKCS_ECDSA_P256_SHA256`, URI
    // SANs via `SanType::URI`, and disabling `keyCertSign` on a leaf
    // via `key_usages`. That's the full toolbox we need to build
    // SPIFFE-shaped fixtures without leaving the crate.

    struct Issued {
        cert: rcgen::Certificate,
        key: KeyPair,
    }

    fn der_of(c: &rcgen::Certificate) -> Vec<u8> {
        c.der().as_ref().to_vec()
    }

    /// Build a self-signed ECDSA-P256 CA cert with a wide validity
    /// window that covers `now` no matter what year the test runs in.
    fn ca(cn: &str) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, cn);
        // rcgen defaults a CA's keyUsage to (digitalSignature |
        // keyCertSign | cRLSign) when we don't override.
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.self_signed(&key).unwrap();
        Issued { cert, key }
    }

    /// Build an intermediate CA cert signed by `issuer`.
    fn intermediate_ca(cn: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, cn);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// Build a well-formed SVID leaf: URI SAN set to `spiffe_uri`, not
    /// a CA, keyUsage restricted to digitalSignature (no keyCertSign).
    fn svid_leaf(spiffe_uri: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, "svid-leaf");
        p.subject_alt_names = vec![SanType::URI(
            Ia5String::try_from(spiffe_uri.to_string()).unwrap(),
        )];
        p.is_ca = IsCa::NoCa;
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// Build a *malformed* leaf that carries a URI SAN but IS a CA
    /// (basicConstraints.cA = true). Used to exercise the SPIFFE §4
    /// "leaf MUST NOT be a CA" check.
    fn svid_leaf_marked_ca(spiffe_uri: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name
            .push(DnType::CommonName, "svid-leaf-marked-ca");
        p.subject_alt_names = vec![SanType::URI(
            Ia5String::try_from(spiffe_uri.to_string()).unwrap(),
        )];
        p.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// Build a *malformed* leaf that carries a URI SAN, is not a CA,
    /// but includes `keyCertSign` in keyUsage. Exercises the SPIFFE §4
    /// "leaf MUST NOT have keyCertSign" check.
    fn svid_leaf_with_key_cert_sign(spiffe_uri: &str, issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name
            .push(DnType::CommonName, "svid-leaf-kcs");
        p.subject_alt_names = vec![SanType::URI(
            Ia5String::try_from(spiffe_uri.to_string()).unwrap(),
        )];
        p.is_ca = IsCa::NoCa;
        p.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
        ];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    /// Build a *malformed* leaf with no subjectAltName extension at all.
    /// Exercises the SPIFFE §4 "URI SAN is required" check.
    fn leaf_without_san(issuer: &Issued) -> Issued {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.not_before = date_time_ymd(2000, 1, 1);
        p.not_after = date_time_ymd(2100, 1, 1);
        p.distinguished_name.push(DnType::CommonName, "no-san");
        p.is_ca = IsCa::NoCa;
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = p.signed_by(&key, &issuer.cert, &issuer.key).unwrap();
        Issued { cert, key }
    }

    fn bundle(certs: &[&Issued]) -> Vec<u8> {
        let mut out = Vec::new();
        for c in certs {
            out.extend_from_slice(c.cert.der().as_ref());
        }
        out
    }

    fn trust_bundle_for(td: &str, root: &Issued) -> TrustBundle {
        let mut tb = TrustBundle::new();
        tb.add_trust_domain(td, [der_of(&root.cert).as_slice()])
            .expect("register anchor");
        tb
    }

    fn stub_fetcher(
        response: Result<Vec<u8>, SvidFetchError>,
    ) -> SvidFetcher {
        Arc::new(move |_uri: &str| match &response {
            Ok(bytes) => Ok(bytes.clone()),
            Err(SvidFetchError::NotFound(m)) => {
                Err(SvidFetchError::NotFound(m.clone()))
            }
            Err(SvidFetchError::TransportError(m)) => {
                Err(SvidFetchError::TransportError(m.clone()))
            }
            Err(SvidFetchError::Timeout(m)) => {
                Err(SvidFetchError::Timeout(m.clone()))
            }
        })
    }

    // ── Scheme identity ──────────────────────────────────────────────

    #[test]
    fn scheme_is_spiffe() {
        let r = SpiffeResolver::new(
            stub_fetcher(Ok(vec![])),
            SpiffeConfig {
                trust_bundle: TrustBundle::new(),
            },
        );
        assert_eq!(r.scheme(), "spiffe");
        assert_eq!(SVID_SCHEME, "spiffe");
    }

    // ── URI parsing ──────────────────────────────────────────────────

    #[test]
    fn parses_valid_spiffe_uri() {
        let td = parse_spiffe_uri("spiffe://example.org/workload-a").unwrap();
        assert_eq!(td, "example.org");
    }

    #[test]
    fn rejects_wrong_prefix() {
        let err = parse_spiffe_uri("https://example.org/workload-a").unwrap_err();
        assert!(matches!(err, ResolveError::MalformedKey(_)));
    }

    #[test]
    fn rejects_missing_workload_path() {
        // No slash → no workload path.
        let err = parse_spiffe_uri("spiffe://example.org").unwrap_err();
        assert!(matches!(err, ResolveError::MalformedKey(_)));
    }

    #[test]
    fn rejects_empty_workload_path() {
        // Trailing bare slash → workload path is the empty string.
        let err = parse_spiffe_uri("spiffe://example.org/").unwrap_err();
        assert!(matches!(err, ResolveError::MalformedKey(_)));
    }

    #[test]
    fn rejects_empty_trust_domain() {
        let err = parse_spiffe_uri("spiffe:///workload-a").unwrap_err();
        assert!(matches!(err, ResolveError::MalformedKey(_)));
    }

    // ── Happy path: valid SVID resolves round-trip ────────────────────

    #[test]
    fn resolves_valid_svid_signed_directly_by_trust_anchor() {
        let root = ca("Root CA");
        let uri = "spiffe://example.org/workload-a";
        let leaf = svid_leaf(uri, &root);

        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        // `Principal.value` is the URI minus the scheme prefix — i.e.
        // "//example.org/workload-a".
        let resolved = resolver
            .resolve("//example.org/workload-a")
            .expect("SVID must resolve");

        assert_eq!(resolved.principal.scheme, "spiffe");
        assert_eq!(resolved.principal.value, "//example.org/workload-a");
        assert_eq!(resolved.metadata.source_scheme, "spiffe");

        match resolved.key {
            PublicKey::P256(bytes) => {
                assert_eq!(bytes.len(), 65);
                assert_eq!(bytes[0], 0x04);
            }
            other => panic!("expected P256 key, got {other:?}"),
        }
        assert!(resolved.metadata.fingerprint.is_some());
        assert_eq!(resolved.metadata.not_before, Some(946_684_800));
        assert_eq!(resolved.metadata.not_after, Some(4_102_444_800));
    }

    #[test]
    fn resolves_valid_svid_through_intermediate_ca() {
        let root = ca("Root CA");
        let intermediate = intermediate_ca("Intermediate CA", &root);
        let uri = "spiffe://example.org/workload-b";
        let leaf = svid_leaf(uri, &intermediate);

        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf, &intermediate]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let resolved = resolver
            .resolve("//example.org/workload-b")
            .expect("chain via intermediate must resolve");
        assert_eq!(resolved.principal.value, "//example.org/workload-b");
    }

    // ── Trust-bundle mismatch: wrong root, wrong trust domain ────────

    #[test]
    fn rejects_svid_signed_by_untrusted_root() {
        let real_root = ca("Real Root");
        let rogue_root = ca("Rogue Root");
        let uri = "spiffe://example.org/workload-a";
        // Leaf is issued by the rogue root; trust bundle only knows
        // about the real root.
        let leaf = svid_leaf(uri, &rogue_root);

        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &real_root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("wrong trust bundle must fail");
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey (chain won't validate), got {err:?}",
        );
    }

    #[test]
    fn rejects_svid_from_unknown_trust_domain() {
        let root = ca("Root");
        let uri = "spiffe://other.example.com/workload";
        let leaf = svid_leaf(uri, &root);

        // Trust bundle has anchors for `example.org` only — the SVID's
        // trust domain (`other.example.com`) never got registered.
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//other.example.com/workload")
            .expect_err("unknown trust domain must fail");
        assert!(
            matches!(err, ResolveError::NotFound(_)),
            "expected NotFound (trust domain unknown), got {err:?}",
        );
    }

    // ── SPIFFE §4 leaf-shape checks ──────────────────────────────────

    #[test]
    fn rejects_leaf_without_uri_san() {
        let root = ca("Root");
        let leaf = leaf_without_san(&root);
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("missing SAN must fail");
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    #[test]
    fn rejects_leaf_with_mismatched_uri_san() {
        let root = ca("Root");
        // Leaf carries a URI SAN for a DIFFERENT SPIFFE ID.
        let leaf = svid_leaf("spiffe://example.org/other-workload", &root);
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("mismatched SAN must fail");
        match err {
            ResolveError::MalformedKey(msg) => {
                assert!(
                    msg.contains("URI SAN"),
                    "diagnostic should mention URI SAN mismatch; got {msg:?}",
                );
            }
            other => panic!("expected MalformedKey, got {other:?}"),
        }
    }

    #[test]
    fn rejects_leaf_marked_as_ca() {
        let root = ca("Root");
        let uri = "spiffe://example.org/workload-a";
        let leaf = svid_leaf_marked_ca(uri, &root);
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("CA-marked leaf must fail");
        match err {
            ResolveError::MalformedKey(msg) => {
                assert!(
                    msg.contains("cA=true") || msg.contains("basicConstraints"),
                    "diagnostic should mention basicConstraints; got {msg:?}",
                );
            }
            other => panic!("expected MalformedKey, got {other:?}"),
        }
    }

    #[test]
    fn rejects_leaf_with_key_cert_sign() {
        let root = ca("Root");
        let uri = "spiffe://example.org/workload-a";
        let leaf = svid_leaf_with_key_cert_sign(uri, &root);
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(bundle(&[&leaf]))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("keyCertSign leaf must fail");
        match err {
            ResolveError::MalformedKey(msg) => {
                assert!(
                    msg.contains("keyCertSign"),
                    "diagnostic should mention keyCertSign; got {msg:?}",
                );
            }
            other => panic!("expected MalformedKey, got {other:?}"),
        }
    }

    // ── Bundle-shape sanity ──────────────────────────────────────────

    #[test]
    fn rejects_unparseable_der() {
        let root = ca("Root");
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(b"not-a-certificate".to_vec())),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("garbage bytes must fail");
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    #[test]
    fn rejects_empty_bundle() {
        let root = ca("Root");
        let resolver = SpiffeResolver::new(
            stub_fetcher(Ok(Vec::new())),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("empty bundle must fail");
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    // ── Fetcher error surfacing ──────────────────────────────────────

    #[test]
    fn not_found_from_fetcher_maps_to_resolve_not_found() {
        let root = ca("Root");
        let resolver = SpiffeResolver::new(
            stub_fetcher(Err(SvidFetchError::NotFound(
                "no SVID registered for URI".to_string(),
            ))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/missing")
            .expect_err("fetcher NotFound must surface");
        assert!(
            matches!(err, ResolveError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    #[test]
    fn transport_error_from_fetcher_maps_to_network_error() {
        let root = ca("Root");
        let resolver = SpiffeResolver::new(
            stub_fetcher(Err(SvidFetchError::TransportError(
                "workload API socket refused".to_string(),
            ))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("fetcher TransportError must surface");
        assert!(
            matches!(err, ResolveError::NetworkError(_)),
            "expected NetworkError, got {err:?}",
        );
    }

    #[test]
    fn timeout_from_fetcher_maps_to_network_error() {
        let root = ca("Root");
        let resolver = SpiffeResolver::new(
            stub_fetcher(Err(SvidFetchError::Timeout(
                "workload API stream idle for 5s".to_string(),
            ))),
            SpiffeConfig {
                trust_bundle: trust_bundle_for("example.org", &root),
            },
        );
        let err = resolver
            .resolve("//example.org/workload-a")
            .expect_err("fetcher Timeout must surface");
        assert!(
            matches!(err, ResolveError::NetworkError(_)),
            "expected NetworkError, got {err:?}",
        );
    }

    // ── Send + Sync — resolver goes behind Arc<dyn ...> in the registry ─

    #[test]
    fn resolver_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SpiffeResolver>();
        assert_send_sync::<SvidFetcher>();
        assert_send_sync::<TrustBundle>();
    }
}
