//! FortuneCookie principal resolver — turn an FC-0021 open [`Principal`]
//! into a verified [`PublicKey`] via a registry of per-scheme handlers.
//!
//! Normative references:
//!
//! - FC-0021 § Rust API. Principal is an open `(scheme, value)` tuple
//!   and each scheme has a dedicated resolver. This crate defines the
//!   trait resolvers implement ([`PrincipalResolver`]), the index the
//!   runtime carries at start-up ([`PrincipalResolverRegistry`]), and
//!   the four resolvers FC-0021 v0.2 names concretely
//!   ([`DidWebResolver`], [`DidKeyResolver`], [`SpiffeResolver`],
//!   [`OpaqueResolver`]).
//!
//! # Scope
//!
//! - The registry mirrors [`fc_broker_registry::BrokerRegistry`] shape
//!   for shape: `HashMap<String, Arc<dyn ...>>`, populated once at
//!   start-up, no interior locks on the hot path.
//! - The four default resolvers are the FC-0021 v0.2 baseline; deployers
//!   can register additional resolvers for private schemes.
//! - [`DidWebResolver`] is transport-agnostic — it takes a
//!   [`HttpTransport`] closure at construction time so this crate stays
//!   out of `reqwest`. Real deployments inject a `reqwest`-based
//!   transport; tests inject a canned bytes-returning closure.
//!
//! # Threading
//!
//! [`PrincipalResolverRegistry`] and every [`PrincipalResolver`] are
//! [`Send`] + [`Sync`]. Registrations happen at build; lookups happen
//! on every verification of a signature whose principal is not already
//! pinned via `fc_verify::VerifierBuilder::trusted_signer_key`.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use fc_principal_resolver::{
//!     DidKeyResolver, PrincipalResolver, PrincipalResolverRegistry,
//! };
//!
//! let mut registry = PrincipalResolverRegistry::new();
//! registry
//!     .register(Arc::new(DidKeyResolver::new()))
//!     .expect("first registration");
//!
//! let resolver = registry.get("did:key").expect("registered");
//! assert_eq!(resolver.scheme(), "did:key");
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use fc_manifest::Principal;
use fc_signature::PublicKey;
use sha2::{Digest, Sha256};
use thiserror::Error;

// ---------------------------------------------------------------------------
// PrincipalResolver trait
// ---------------------------------------------------------------------------

/// Turn the `value` half of an FC-0021 [`Principal`] into a
/// [`ResolvedPrincipal`] under the scheme the resolver owns.
///
/// A resolver is scoped to exactly one scheme (`"did:web"`,
/// `"did:key"`, `"spiffe"`, `"opaque"`, or a deployer-registered
/// scheme). The registry uses [`Self::scheme`] as the dispatch key.
pub trait PrincipalResolver: Send + Sync {
    /// The scheme this resolver owns. Used by
    /// [`PrincipalResolverRegistry`] as the dispatch key; MUST be
    /// stable for the lifetime of the resolver instance.
    fn scheme(&self) -> &str;

    /// Resolve `value` (the second half of a `Principal`) to a
    /// [`ResolvedPrincipal`].
    ///
    /// Networking, JSON parsing, key decoding — all live behind this
    /// call. Deterministic resolvers (like [`DidKeyResolver`]) never
    /// touch the network. Resolvers that DO touch the network are
    /// expected to take their transport as a constructor argument, not
    /// as a global — this crate ships no HTTP client of its own.
    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError>;
}

// ---------------------------------------------------------------------------
// ResolvedPrincipal / ResolveMetadata
// ---------------------------------------------------------------------------

/// The successful output of [`PrincipalResolver::resolve`].
///
/// Carries both the reconstructed [`Principal`] (scheme + value the
/// caller passed in) and the [`PublicKey`] the caller now trusts for
/// this verification pass. Metadata surfaces provenance and optional
/// validity bounds the resolver extracted from its source of truth.
#[derive(Debug, Clone)]
pub struct ResolvedPrincipal {
    /// The reconstructed principal — scheme + value — the resolver
    /// bound the key to. Callers can compare this against the
    /// signature entry's principal to guard against a resolver that
    /// switches schemes mid-flight.
    pub principal: Principal,
    /// The public key that verifies signatures for this principal.
    pub key: PublicKey,
    /// Provenance and validity metadata the resolver was able to
    /// extract from its source of truth.
    pub metadata: ResolveMetadata,
}

/// Provenance and validity metadata carried on a [`ResolvedPrincipal`].
///
/// Every field is optional except [`Self::source_scheme`] — a resolver
/// that cannot compute a fingerprint or does not know validity bounds
/// leaves those fields `None`. Callers who need a stable
/// resolver-independent id fall back to the principal's `(scheme,
/// value)` pair.
#[derive(Debug, Clone)]
pub struct ResolveMetadata {
    /// The scheme this resolver ran under — e.g. `"did:web"`,
    /// `"did:key"`. Redundant with the resolver's [`scheme`] method
    /// but retained here so downstream callers can pass a
    /// [`ResolvedPrincipal`] without also carrying the resolver
    /// reference.
    ///
    /// [`scheme`]: PrincipalResolver::scheme
    pub source_scheme: String,
    /// SHA-256 of the raw public-key material, when the resolver had
    /// bytes to fingerprint. Used by audit/log paths that want a
    /// stable, resolver-independent identifier for the key even when
    /// the key material would round-trip differently on the wire.
    pub fingerprint: Option<[u8; 32]>,
    /// Earliest POSIX time at which this key is considered valid, if
    /// the resolver's source of truth publishes the bound. A resolver
    /// that leaves this `None` conveys "no not-before bound known".
    pub not_before: Option<i64>,
    /// Latest POSIX time at which this key is considered valid, if
    /// the resolver's source of truth publishes the bound. A resolver
    /// that leaves this `None` conveys "no not-after bound known".
    pub not_after: Option<i64>,
    /// Chain-of-trust shape summary, populated by resolvers that
    /// validate an X.509 certificate chain during [`PrincipalResolver::resolve`]
    /// (currently the PKCS#11-backed resolver from FC-0022). Non-chain
    /// resolvers ([`DidWebResolver`], [`DidKeyResolver`],
    /// [`SpiffeResolver`], [`OpaqueResolver`]) leave this `None`.
    ///
    /// The shape carries the leaf DN text, the SHA-256 fingerprint of
    /// the root the chain terminated at, and the chain length — enough
    /// for audit/log paths and downstream evidence entries (FC-0006
    /// `cert-chain-*`) without embedding the full DER of every cert on
    /// the [`ResolvedPrincipal`].
    pub chain: Option<ChainMetadata>,
}

/// Chain-of-trust summary carried on [`ResolveMetadata::chain`].
///
/// Populated by chain-validating resolvers (e.g. the PKCS#11-backed
/// resolver from FC-0022) so downstream audit/log paths and FC-0006
/// evidence entries can surface the chain shape without embedding
/// full certificate DER on every resolved principal.
///
/// See also: FC-0006 § Registered evidence labels for the
/// `cert-chain-*` evidence kinds these fields feed into, and FC-0022
/// for the PKCS#11 chain-of-trust RFC.
#[derive(Debug, Clone)]
pub struct ChainMetadata {
    /// `true` iff the resolver walked the chain and every signature
    /// from the leaf up to the root verified against the configured
    /// trust anchors. Informational for consumers: the runtime is
    /// authoritative on whether verification is used to admit the
    /// principal — a chain-validating resolver that surfaces
    /// `verified: true` is stating what its own walk found, not
    /// binding the runtime.
    pub verified: bool,
    /// Leaf certificate Subject DN, rendered as RFC 4514 text
    /// (e.g. `"CN=svc.example.com,O=Example,C=US"`). Callers use this
    /// for audit-log identification of the leaf without having to
    /// parse the DER themselves.
    pub leaf_subject: String,
    /// Leaf certificate Issuer DN, rendered as RFC 4514 text.
    /// Together with [`Self::root_fingerprint`] this pins the leaf's
    /// position in the chain.
    pub leaf_issuer: String,
    /// SHA-256 fingerprint of the root certificate the chain
    /// terminated at (the trust anchor). Chain-validating resolvers
    /// walk the chain to a self-signed root; this is the SHA-256 of
    /// that root's DER encoding. Downstream policy can compare this
    /// against a configured pinned-root set without re-parsing the
    /// chain.
    pub root_fingerprint: [u8; 32],
    /// Total certificates in the validated chain, counting both the
    /// leaf and the root. A direct leaf-signed-by-root chain is
    /// length 2; adding one intermediate makes it 3.
    pub chain_length: u32,
}

// ---------------------------------------------------------------------------
// ResolveError
// ---------------------------------------------------------------------------

/// Failure modes surfaced by [`PrincipalResolver::resolve`].
///
/// One variant per real failure class — callers can distinguish
/// "principal doesn't exist" (permission decision) from "network is
/// down" (retryable) from "wire bytes were malformed" (permanent).
#[derive(Debug, Error)]
pub enum ResolveError {
    /// The resolver has no record of `value` — the DID document does
    /// not exist, the SPIFFE workload is not enrolled in the trust
    /// bundle, and so on. Permanent for the caller; treat as
    /// "principal is unknown".
    #[error("principal not found: {0}")]
    NotFound(String),
    /// The resolver's transport failed — HTTP error, DNS failure,
    /// connection refused, timeout, or any other retryable network
    /// issue. Distinct from [`Self::NotFound`] so the caller can
    /// distinguish a permanent "no such principal" from a transient
    /// "try again later".
    #[error("network error: {0}")]
    NetworkError(String),
    /// The resolver reached its source of truth but the returned key
    /// material could not be parsed into a [`PublicKey`]. Covers
    /// malformed multibase encoding, malformed multicodec varint,
    /// wrong key length, and JSON documents missing the fields we
    /// expect.
    #[error("malformed key material: {0}")]
    MalformedKey(String),
    /// The resolver was asked for a scheme it doesn't handle — most
    /// commonly [`OpaqueResolver`], which is a deferred-to-embedder
    /// stub, or [`DidKeyResolver`] handed a multicodec other than
    /// Ed25519 (P-256 / P-384 land in a future wave).
    #[error("unsupported scheme: {0}")]
    UnsupportedScheme(String),
}

// ---------------------------------------------------------------------------
// PrincipalResolverRegistry
// ---------------------------------------------------------------------------

/// Errors surfaced by [`PrincipalResolverRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    /// A second resolver was registered under a scheme that was
    /// already claimed. Every scheme has exactly one owner; the
    /// registry refuses the duplicate rather than silently
    /// overwriting the first resolver.
    #[error("duplicate resolver registration for scheme {0:?}")]
    DuplicateScheme(String),

    /// A lookup asked for a scheme no resolver in the registry owns.
    /// The `known` list carries every scheme currently registered,
    /// sorted alphabetically, so the caller can render a "known
    /// schemes" hint.
    #[error(
        "no resolver registered for scheme {requested:?}; known schemes: [{}]",
        known.join(", "),
    )]
    UnknownScheme {
        /// The scheme the caller asked for.
        requested: String,
        /// Every scheme currently registered, sorted alphabetically.
        known: Vec<String>,
    },
}

/// An index from scheme string to [`Arc<dyn PrincipalResolver>`].
///
/// Populated once at start-up and shared, immutably, for the lifetime
/// of the runtime. The internal map is a plain [`HashMap`] — the
/// registry is not mutated after start-up, so no interior locking is
/// required.
///
/// Shape mirrors [`fc_broker_registry::BrokerRegistry`] on purpose:
/// same registration semantics, same error names, same sorted
/// diagnostic hints. Runtime code that already knows how to consume a
/// broker registry ports to this one with a search-and-replace of
/// `InterfaceId` for `String`.
#[derive(Default)]
pub struct PrincipalResolverRegistry {
    // Key: `resolver.scheme().to_string()`. Storing the owned string
    // sidesteps hashing through the `dyn PrincipalResolver` value and
    // makes the sorted `known_schemes()` output cheap to produce.
    resolvers: HashMap<String, Arc<dyn PrincipalResolver>>,
}

impl PrincipalResolverRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            resolvers: HashMap::new(),
        }
    }

    /// Register `resolver` under its declared [`scheme`].
    ///
    /// Returns [`RegistryError::DuplicateScheme`] if a resolver is
    /// already registered under the same scheme. The existing
    /// registration is left in place — the registry never silently
    /// overwrites, so a caller that legitimately wants to replace a
    /// resolver must drop and rebuild the registry.
    ///
    /// [`scheme`]: PrincipalResolver::scheme
    pub fn register(
        &mut self,
        resolver: Arc<dyn PrincipalResolver>,
    ) -> Result<(), RegistryError> {
        let scheme = resolver.scheme().to_string();
        if self.resolvers.contains_key(&scheme) {
            return Err(RegistryError::DuplicateScheme(scheme));
        }
        self.resolvers.insert(scheme, resolver);
        Ok(())
    }

    /// Look up the resolver for `scheme`, if any.
    ///
    /// Returns `None` when no resolver is registered under the
    /// requested scheme. Use [`Self::get_or_error`] when a missing
    /// resolver is itself an error worth reporting.
    pub fn get(&self, scheme: &str) -> Option<Arc<dyn PrincipalResolver>> {
        self.resolvers.get(scheme).cloned()
    }

    /// Look up the resolver for `scheme`, returning a structured error
    /// if it is missing.
    ///
    /// The error's `known` field lists every scheme currently
    /// registered, sorted alphabetically, so diagnostics can render a
    /// useful "known schemes" hint without a second call.
    pub fn get_or_error(
        &self,
        scheme: &str,
    ) -> Result<Arc<dyn PrincipalResolver>, RegistryError> {
        match self.resolvers.get(scheme).cloned() {
            Some(resolver) => Ok(resolver),
            None => Err(RegistryError::UnknownScheme {
                requested: scheme.to_string(),
                known: self.known_schemes(),
            }),
        }
    }

    /// Every scheme currently registered, sorted alphabetically.
    ///
    /// Sorted output means iteration order is deterministic across
    /// runs — a diagnostic printed with this list will not reshuffle
    /// between processes, and tests can compare against a fixed
    /// vector.
    pub fn known_schemes(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.resolvers.keys().cloned().collect();
        keys.sort();
        keys
    }
}

impl std::fmt::Debug for PrincipalResolverRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrincipalResolverRegistry")
            .field("schemes", &self.known_schemes())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// HttpTransport — DidWebResolver's injection point
// ---------------------------------------------------------------------------

/// Injected transport for [`DidWebResolver`].
///
/// Given an absolute URL, return the response body as bytes. Real
/// deployments inject a `reqwest`-based closure; tests inject a canned
/// closure returning a fixed byte string.
///
/// Errors are conveyed as a plain [`String`] — the transport contract
/// is intentionally minimal so this crate never needs to model the
/// full space of HTTP failures. The convention is:
///
/// - A 404-like status returns the literal string `"404"` at the start
///   of the error message; the resolver translates that into
///   [`ResolveError::NotFound`].
/// - Any other transport error is treated as
///   [`ResolveError::NetworkError`].
pub type HttpTransport =
    Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

// ---------------------------------------------------------------------------
// DidWebResolver
// ---------------------------------------------------------------------------

/// Resolve `did:web` principals by fetching the target host's
/// `/.well-known/did.json` document.
///
/// The transport is injected at construction time as an
/// [`HttpTransport`] closure — no `reqwest`/`hyper` dep here. The
/// resolver parses the returned JSON, extracts the first
/// `verificationMethod` entry's `publicKeyMultibase`, decodes it as a
/// `did:key` multibase (base58btc `z` prefix + Ed25519 multicodec
/// varint + 32 raw bytes), and returns the [`PublicKey`].
///
/// For each successful resolution the metadata carries a
/// SHA-256 fingerprint of the raw public-key bytes so audit paths get
/// a stable id independent of DID-document reshuffles.
pub struct DidWebResolver {
    transport: HttpTransport,
}

impl DidWebResolver {
    /// Construct a resolver that fetches DID documents through
    /// `transport`.
    ///
    /// A production deployment injects a `reqwest`-backed closure; a
    /// test injects a canned bytes-returning closure. The transport
    /// contract is documented on [`HttpTransport`].
    pub fn new(transport: HttpTransport) -> Self {
        Self { transport }
    }
}

impl PrincipalResolver for DidWebResolver {
    fn scheme(&self) -> &str {
        "did:web"
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        // FC-0021 v0.2 pins the value as a host (optionally with a
        // path). The document lives at
        // `https://<host>/.well-known/did.json` in the simplest case;
        // this resolver targets exactly that shape.
        let url = format!("https://{}/.well-known/did.json", value);
        let bytes = (self.transport)(&url).map_err(|e| {
            // Convention: transports signal 404-like statuses with a
            // leading "404" so we can translate to NotFound.
            if e.starts_with("404") {
                ResolveError::NotFound(format!("did:web {}: {}", value, e))
            } else {
                ResolveError::NetworkError(format!("did:web {}: {}", value, e))
            }
        })?;

        let doc: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| ResolveError::MalformedKey(format!("did.json: {}", e)))?;

        let vm_array = doc
            .get("verificationMethod")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                ResolveError::MalformedKey(
                    "did.json is missing verificationMethod array".to_string(),
                )
            })?;
        let first = vm_array.first().ok_or_else(|| {
            ResolveError::MalformedKey(
                "did.json verificationMethod array is empty".to_string(),
            )
        })?;
        let multibase = first
            .get("publicKeyMultibase")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ResolveError::MalformedKey(
                    "verificationMethod is missing publicKeyMultibase".to_string(),
                )
            })?;

        // Reuse the did:key decoder — a DID document's
        // publicKeyMultibase carries the same multibase + multicodec
        // encoding a did:key value uses.
        let raw = decode_did_key_multibase(multibase)?;
        let key = PublicKey::Ed25519(raw);
        let fingerprint = Some(sha256(&raw));

        Ok(ResolvedPrincipal {
            principal: Principal::did_web(value),
            key,
            metadata: ResolveMetadata {
                source_scheme: "did:web".to_string(),
                fingerprint,
                not_before: None,
                not_after: None,
                chain: None,
            },
        })
    }
}

// ---------------------------------------------------------------------------
// DidKeyResolver
// ---------------------------------------------------------------------------

/// Resolve `did:key` principals by decoding the value's multibase +
/// multicodec envelope.
///
/// Supports Ed25519 (multicodec `0xed`) today. P-256 (`0x1200`) and
/// P-384 (`0x1201`) round-trip compressed SEC1 points that would need
/// the `p256`/`p384` crates for curve decompression; those are
/// deferred to a follow-on wave and return
/// [`ResolveError::UnsupportedScheme`].
///
/// No network I/O — resolution is a pure byte-level transform.
#[derive(Default)]
pub struct DidKeyResolver;

impl DidKeyResolver {
    /// Construct a resolver.
    pub fn new() -> Self {
        Self
    }
}

impl PrincipalResolver for DidKeyResolver {
    fn scheme(&self) -> &str {
        "did:key"
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        let raw = decode_did_key_multibase(value)?;
        let key = PublicKey::Ed25519(raw);
        let fingerprint = Some(sha256(&raw));

        Ok(ResolvedPrincipal {
            principal: Principal::did_key(value),
            key,
            metadata: ResolveMetadata {
                source_scheme: "did:key".to_string(),
                fingerprint,
                not_before: None,
                not_after: None,
                chain: None,
            },
        })
    }
}

// ---------------------------------------------------------------------------
// SpiffeResolver
// ---------------------------------------------------------------------------

/// Resolve `spiffe://` principals against a configured trust bundle.
///
/// The wave-22 baseline is a stub — [`Self::resolve`] always returns
/// [`ResolveError::NotFound`] with a message pointing to the missing
/// trust-bundle configuration. Real SPIFFE integration (mTLS-bundle
/// fetch, JWT-SVID verification) ships in a follow-on wave.
#[derive(Default)]
pub struct SpiffeResolver;

impl SpiffeResolver {
    /// Construct a resolver.
    pub fn new() -> Self {
        Self
    }
}

impl PrincipalResolver for SpiffeResolver {
    fn scheme(&self) -> &str {
        "spiffe"
    }

    fn resolve(&self, _value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        Err(ResolveError::NotFound(
            "SPIFFE trust bundle not configured".to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// OpaqueResolver
// ---------------------------------------------------------------------------

/// Reject every `opaque` principal.
///
/// FC-0021 v0.2 defines the `opaque` scheme as a deferred-to-embedder
/// escape hatch: the runtime has no way to interpret an opaque
/// identifier, so a caller who uses one MUST provide a bespoke
/// resolver that knows the deployment's identifier semantics. This
/// resolver exists purely to make the registration table complete —
/// [`Self::resolve`] always returns
/// [`ResolveError::UnsupportedScheme`].
#[derive(Default)]
pub struct OpaqueResolver;

impl OpaqueResolver {
    /// Construct a resolver.
    pub fn new() -> Self {
        Self
    }
}

impl PrincipalResolver for OpaqueResolver {
    fn scheme(&self) -> &str {
        "opaque"
    }

    fn resolve(&self, _value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        Err(ResolveError::UnsupportedScheme(
            "opaque scheme requires embedder-provided resolver".to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Multibase / multicodec helpers (inlined so we don't add a base58 dep)
// ---------------------------------------------------------------------------

/// Bitcoin base58 alphabet (multibase `z` prefix, base58btc).
const BASE58_ALPHABET: &[u8; 58] =
    b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Decode `input`, a `did:key` value or DID-document
/// `publicKeyMultibase` string, into the raw 32-byte Ed25519 public
/// key. Rejects any other multicodec with
/// [`ResolveError::UnsupportedScheme`] (for the P-256 / P-384 codes
/// this crate knows about) or [`ResolveError::MalformedKey`] (for
/// unknown codes and byte-level parse failures).
fn decode_did_key_multibase(input: &str) -> Result<[u8; 32], ResolveError> {
    let mut chars = input.chars();
    let first = chars.next().ok_or_else(|| {
        ResolveError::MalformedKey("empty multibase string".to_string())
    })?;
    if first != 'z' {
        return Err(ResolveError::MalformedKey(format!(
            "unsupported multibase prefix {first:?}; only 'z' (base58btc) is supported",
        )));
    }
    let body: String = chars.collect();
    let decoded = base58btc_decode(&body)
        .map_err(|e| ResolveError::MalformedKey(format!("base58 decode: {e}")))?;

    // Multicodec varint. Ed25519 is 0xED which fits in a two-byte
    // LEB128 varint (0xED 0x01). P-256 / P-384 are two-byte
    // varints too (0x80 0x24 and 0x81 0x24 respectively) — we peek
    // at both bytes and dispatch.
    if decoded.len() < 2 {
        return Err(ResolveError::MalformedKey(
            "multicodec-prefixed key too short".to_string(),
        ));
    }
    match (decoded[0], decoded[1]) {
        (0xed, 0x01) => {
            // Ed25519 public key: 32 raw bytes after the two-byte
            // varint.
            let raw = &decoded[2..];
            if raw.len() != 32 {
                return Err(ResolveError::MalformedKey(format!(
                    "Ed25519 key must be 32 bytes; got {}",
                    raw.len(),
                )));
            }
            let mut out = [0u8; 32];
            out.copy_from_slice(raw);
            Ok(out)
        }
        (0x80, 0x24) => Err(ResolveError::UnsupportedScheme(
            "P-256 (multicodec 0x1200) requires curve decompression; deferred"
                .to_string(),
        )),
        (0x81, 0x24) => Err(ResolveError::UnsupportedScheme(
            "P-384 (multicodec 0x1201) requires curve decompression; deferred"
                .to_string(),
        )),
        (b0, b1) => Err(ResolveError::MalformedKey(format!(
            "unrecognised multicodec varint {b0:#04x} {b1:#04x}",
        ))),
    }
}

/// Decode a base58btc string using the Bitcoin alphabet. Reject any
/// character outside the alphabet.
///
/// Inlined so this crate stays out of the `bs58` / `base58` dep graph
/// — the algorithm is a handful of lines and the Bitcoin alphabet is a
/// fixed 58-byte lookup table.
fn base58btc_decode(input: &str) -> Result<Vec<u8>, String> {
    // Count leading '1's — they map 1:1 to leading zero bytes.
    let mut leading_zeros = 0usize;
    for c in input.chars() {
        if c == '1' {
            leading_zeros += 1;
        } else {
            break;
        }
    }

    // Big-endian accumulator over base-256 digits.
    let mut acc: Vec<u8> = Vec::with_capacity(input.len());
    for c in input.chars() {
        let digit = match BASE58_ALPHABET.iter().position(|&b| b == c as u8) {
            Some(i) => i as u32,
            None => {
                return Err(format!("invalid base58 character {c:?}"));
            }
        };
        // acc := acc * 58 + digit.
        let mut carry = digit;
        for byte in acc.iter_mut().rev() {
            let v = (*byte as u32) * 58 + carry;
            *byte = (v & 0xff) as u8;
            carry = v >> 8;
        }
        while carry > 0 {
            acc.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }

    // Restore the leading zero bytes.
    let mut out = vec![0u8; leading_zeros];
    out.extend_from_slice(&acc);
    Ok(out)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // Ed25519 public key fixture: an all-zeros 32-byte key.
    // Multicodec varint 0xed 0x01, then 32 zero bytes -> 34-byte
    // multicodec payload. Prefixed with 'z' and base58btc-encoded.
    // Precomputed with the base58btc encoder using the Bitcoin
    // alphabet — matches the value the round-trip test below produces
    // when re-encoding the same 34-byte payload.
    const DID_KEY_ED25519_ALL_ZEROS: &str =
        "z6MkeTG3bFFSLYVU7VqhgZxqr6YzpaGrQtFMh1uvqGy1vDnP";

    fn ed25519_pubkey(key: PublicKey) -> [u8; 32] {
        match key {
            PublicKey::Ed25519(bytes) => bytes,
            other => panic!("expected Ed25519 key, got {:?}", other),
        }
    }

    #[test]
    fn did_key_resolver_scheme_is_did_key() {
        let r = DidKeyResolver::new();
        assert_eq!(r.scheme(), "did:key");
    }

    #[test]
    fn did_key_resolver_decodes_ed25519_all_zeros() {
        let resolver = DidKeyResolver::new();
        let resolved = resolver
            .resolve(DID_KEY_ED25519_ALL_ZEROS)
            .expect("all-zeros Ed25519 fixture is decodable");
        let raw = ed25519_pubkey(resolved.key);
        assert_eq!(raw, [0u8; 32]);
        assert_eq!(resolved.principal.scheme, "did:key");
        assert_eq!(resolved.principal.value, DID_KEY_ED25519_ALL_ZEROS);
        assert_eq!(resolved.metadata.source_scheme, "did:key");
        // fingerprint = SHA-256(32 zero bytes) — pin the well-known value.
        let fp = resolved.metadata.fingerprint.expect("fingerprint set");
        assert_eq!(
            hex_of(&fp),
            "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925",
        );
    }

    #[test]
    fn did_key_resolver_rejects_non_z_prefix() {
        let resolver = DidKeyResolver::new();
        let err = resolver.resolve("f6Mktest").unwrap_err();
        matches!(err, ResolveError::MalformedKey(_));
    }

    #[test]
    fn did_key_resolver_rejects_p256() {
        let resolver = DidKeyResolver::new();
        // Multicodec varint 0x80 0x24 → P-256. Build a synthetic
        // "z" + base58btc(0x80 0x24 || 33 zero bytes).
        let mut payload = vec![0x80u8, 0x24];
        payload.extend_from_slice(&[0u8; 33]);
        let encoded = format!("z{}", base58btc_encode_for_tests(&payload));
        let err = resolver.resolve(&encoded).unwrap_err();
        assert!(
            matches!(err, ResolveError::UnsupportedScheme(_)),
            "expected UnsupportedScheme, got {err:?}",
        );
    }

    #[test]
    fn did_key_resolver_rejects_empty() {
        let resolver = DidKeyResolver::new();
        let err = resolver.resolve("").unwrap_err();
        assert!(matches!(err, ResolveError::MalformedKey(_)));
    }

    // ── DidWebResolver ───────────────────────────────────────────

    fn stub_transport(
        response: Result<Vec<u8>, String>,
    ) -> HttpTransport {
        Arc::new(move |_url: &str| response.clone())
    }

    fn did_json_for_all_zeros() -> Vec<u8> {
        // Minimal DID document with the all-zeros Ed25519 fixture.
        format!(
            r#"{{
                "verificationMethod": [
                    {{ "publicKeyMultibase": "{DID_KEY_ED25519_ALL_ZEROS}" }}
                ]
            }}"#,
        )
        .into_bytes()
    }

    #[test]
    fn did_web_resolver_scheme_is_did_web() {
        let r = DidWebResolver::new(stub_transport(Ok(vec![])));
        assert_eq!(r.scheme(), "did:web");
    }

    #[test]
    fn did_web_resolver_success() {
        let resolver = DidWebResolver::new(stub_transport(Ok(did_json_for_all_zeros())));
        let resolved = resolver.resolve("auth.example.com").expect("resolve");
        let raw = ed25519_pubkey(resolved.key);
        assert_eq!(raw, [0u8; 32]);
        assert_eq!(resolved.principal.scheme, "did:web");
        assert_eq!(resolved.principal.value, "auth.example.com");
        assert_eq!(resolved.metadata.source_scheme, "did:web");
        assert!(resolved.metadata.fingerprint.is_some());
    }

    #[test]
    fn did_web_resolver_maps_404_to_not_found() {
        let resolver = DidWebResolver::new(stub_transport(Err("404 Not Found".into())));
        let err = resolver.resolve("missing.example.com").unwrap_err();
        assert!(
            matches!(err, ResolveError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    #[test]
    fn did_web_resolver_maps_transport_error_to_network_error() {
        let resolver =
            DidWebResolver::new(stub_transport(Err("connection refused".into())));
        let err = resolver.resolve("auth.example.com").unwrap_err();
        assert!(
            matches!(err, ResolveError::NetworkError(_)),
            "expected NetworkError, got {err:?}",
        );
    }

    #[test]
    fn did_web_resolver_rejects_json_without_verification_method() {
        let resolver =
            DidWebResolver::new(stub_transport(Ok(br#"{"foo": "bar"}"#.to_vec())));
        let err = resolver.resolve("auth.example.com").unwrap_err();
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    #[test]
    fn did_web_resolver_rejects_non_json() {
        let resolver =
            DidWebResolver::new(stub_transport(Ok(b"not-json".to_vec())));
        let err = resolver.resolve("auth.example.com").unwrap_err();
        assert!(
            matches!(err, ResolveError::MalformedKey(_)),
            "expected MalformedKey, got {err:?}",
        );
    }

    // ── SpiffeResolver ───────────────────────────────────────────

    #[test]
    fn spiffe_resolver_scheme_is_spiffe() {
        let r = SpiffeResolver::new();
        assert_eq!(r.scheme(), "spiffe");
    }

    #[test]
    fn spiffe_resolver_returns_not_found() {
        let r = SpiffeResolver::new();
        let err = r.resolve("spiffe://acme.corp/svc/auth").unwrap_err();
        assert!(
            matches!(err, ResolveError::NotFound(_)),
            "expected NotFound stub, got {err:?}",
        );
    }

    // ── OpaqueResolver ───────────────────────────────────────────

    #[test]
    fn opaque_resolver_scheme_is_opaque() {
        let r = OpaqueResolver::new();
        assert_eq!(r.scheme(), "opaque");
    }

    #[test]
    fn opaque_resolver_returns_unsupported_scheme() {
        let r = OpaqueResolver::new();
        let err = r.resolve("legacy-id-123").unwrap_err();
        assert!(
            matches!(err, ResolveError::UnsupportedScheme(_)),
            "expected UnsupportedScheme, got {err:?}",
        );
    }

    // ── PrincipalResolverRegistry ────────────────────────────────

    #[test]
    fn registry_empty_by_default() {
        let r = PrincipalResolverRegistry::new();
        assert!(r.known_schemes().is_empty());
        assert!(r.get("did:key").is_none());
    }

    #[test]
    fn registry_register_and_get() {
        let mut r = PrincipalResolverRegistry::new();
        r.register(Arc::new(DidKeyResolver::new()))
            .expect("first registration");
        let got = r.get("did:key").expect("registered");
        assert_eq!(got.scheme(), "did:key");
    }

    #[test]
    fn registry_duplicate_scheme_rejected() {
        let mut r = PrincipalResolverRegistry::new();
        r.register(Arc::new(DidKeyResolver::new()))
            .expect("first registration");
        let err = r
            .register(Arc::new(DidKeyResolver::new()))
            .expect_err("second must fail");
        assert_eq!(err, RegistryError::DuplicateScheme("did:key".to_string()));
    }

    #[test]
    fn registry_unknown_scheme_error_lists_known() {
        let mut r = PrincipalResolverRegistry::new();
        r.register(Arc::new(DidKeyResolver::new())).unwrap();
        r.register(Arc::new(SpiffeResolver::new())).unwrap();
        // `Arc<dyn PrincipalResolver>` does not implement `Debug`, so
        // `.unwrap_err()` would need to format the `Ok` variant. Match
        // the `Result` directly instead.
        match r.get_or_error("did:web") {
            Ok(_) => panic!("did:web was never registered but get_or_error succeeded"),
            Err(RegistryError::UnknownScheme { requested, known }) => {
                assert_eq!(requested, "did:web");
                // known is sorted alphabetically.
                assert_eq!(known, vec!["did:key".to_string(), "spiffe".to_string()]);
            }
            Err(other) => panic!("expected UnknownScheme, got {other:?}"),
        }
    }

    #[test]
    fn registry_known_schemes_is_sorted() {
        let mut r = PrincipalResolverRegistry::new();
        // Insert out of alphabetical order.
        r.register(Arc::new(SpiffeResolver::new())).unwrap();
        r.register(Arc::new(OpaqueResolver::new())).unwrap();
        r.register(Arc::new(DidKeyResolver::new())).unwrap();
        assert_eq!(
            r.known_schemes(),
            vec![
                "did:key".to_string(),
                "opaque".to_string(),
                "spiffe".to_string(),
            ],
        );
    }

    #[test]
    fn registry_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PrincipalResolverRegistry>();
        assert_send_sync::<Arc<dyn PrincipalResolver>>();
    }

    // ── base58 round-trip helper (test-only) ─────────────────────

    fn hex_of(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push_str(&format!("{:02x}", b));
        }
        s
    }

    /// Encode `input` with base58btc using the Bitcoin alphabet.
    /// Test-only companion to [`base58btc_decode`]; the crate proper
    /// only needs the decoder (envelopes come in encoded, keys go
    /// out raw), but a small encoder makes it easy to build fixture
    /// values in tests without pulling in `bs58`.
    fn base58btc_encode_for_tests(input: &[u8]) -> String {
        // Count leading zero bytes.
        let leading_zeros = input.iter().take_while(|&&b| b == 0).count();

        // Big-endian accumulator over base-58 digits.
        let mut digits: Vec<u8> = Vec::new();
        for &byte in input {
            let mut carry = byte as u32;
            for d in digits.iter_mut() {
                let v = (*d as u32) * 256 + carry;
                *d = (v % 58) as u8;
                carry = v / 58;
            }
            while carry > 0 {
                digits.push((carry % 58) as u8);
                carry /= 58;
            }
        }

        // Emit '1' for each leading zero, then the base58 digits in
        // most-significant-first order.
        let mut out = String::with_capacity(leading_zeros + digits.len());
        for _ in 0..leading_zeros {
            out.push('1');
        }
        for d in digits.iter().rev() {
            out.push(BASE58_ALPHABET[*d as usize] as char);
        }
        out
    }

    #[test]
    fn base58_round_trip_smoke() {
        // Make sure our test-only encoder and the shipped decoder
        // agree on the all-zeros Ed25519 fixture.
        let mut payload = vec![0xed, 0x01];
        payload.extend_from_slice(&[0u8; 32]);
        let encoded = format!("z{}", base58btc_encode_for_tests(&payload));
        assert_eq!(encoded, DID_KEY_ED25519_ALL_ZEROS);

        let decoded = decode_did_key_multibase(&encoded).unwrap();
        assert_eq!(decoded, [0u8; 32]);
    }
}
