//! FortuneCookie `.fcrev` revocation-set envelope parsing and canonical
//! serialisation, plus an in-memory freshness cache.
//!
//! Reference implementation of the FC-0013 / FC-0024 split. This Rust
//! crate is a reference implementation, not itself normative:
//!
//! - **FC-0013 (Revocation Semantics)** — verifier lifecycle,
//!   monotonic-epoch rule, first-run bootstrap, signature-rotation
//!   interaction, freshness modes, `revocation-set` schema.
//! - **FC-0024 (Revocation Transport and Cache)** — 5-byte `.fcrev`
//!   envelope header, `external_aad` literal, `.fcrev` media type,
//!   URL schemes, `fc revocation` CLI, on-disk cache layout under
//!   `<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`,
//!   and the wire-transport security bounds this crate enforces.
//!
//! Concrete Rust identifiers, module layout, and public API shape
//! are reference-impl choices and are not pinned by either RFC.
//!
//! The envelope is a 5-byte header followed by a canonical CBOR sequence
//! of exactly one item: a `COSE_Sign_Tagged` structure (CBOR tag 98)
//! whose payload is the canonical CBOR encoding of the revocation set.
//! Unlike a `.fc` artifact envelope (FC-0002), there is no component bag
//! — revocations do not carry code.
//!
//! This crate deliberately does not decode inside the COSE structure —
//! signature verification lives in `fc-signature`. It exposes the raw
//! COSE bytes so upstream crates can hand them to `coset` or an
//! equivalent library.
//!
//! In addition to envelope framing, this crate provides an in-memory
//! [`RevocationCache`] that implements the monotonic-epoch and
//! freshness rules from FC-0013 §Verifier lifecycle. Persistence,
//! distribution, and signature verification are the responsibility of
//! higher layers.

#![deny(missing_docs)]

use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

mod fs_store;
mod poller;

pub use fs_store::{FsRevocationStore, FsStoreError, StoredEnvelope};
pub use poller::{
    PollError, PollOutcome, PolledEnvelope, RevocationPoller, RevocationPollerBuilder,
    MAX_BODY_BYTES,
};

use sha2::{Digest, Sha256};
use thiserror::Error;

// `fc-artifact` is declared as a path dependency to keep the
// FortuneCookie envelope crates linked in the workspace graph. No
// symbols are used at this layer yet: the two envelope shapes differ
// (`.fc` carries a component bag, `.fcrev` does not), so nothing
// meaningful can be reused today. Rebinding under the anonymous name
// silences the `unused-crate-dependencies` lint if it is enabled
// downstream while making the dependency visible in source.
use fc_artifact as _;

/// The 4-byte revocation magic: `0x00 'r' 'f' 'c'`. Bytes 0..3 of a
/// well-formed `.fcrev` envelope.
pub const MAGIC_REV: [u8; 4] = [0x00, 0x72, 0x66, 0x63];

/// Envelope version defined by FC-0024 § Envelope header
/// ("byte 4 is the envelope version; this document defines
/// version `0x01`").
pub const ENVELOPE_VERSION_1: u8 = 0x01;

/// Fixed length of the envelope header, in bytes. 4-byte magic +
/// 1-byte envelope-version.
pub const HEADER_LEN: usize = 5;

/// Length of a cookie id (SHA-256 digest), in bytes.
pub const COOKIE_ID_LEN: usize = 32;

/// Schema version of the revocation-set payload defined by FC-0013
/// at draft 0.1 — the value of the mandatory `version` field.
pub const REVOCATION_SET_VERSION: u8 = 1;

/// The 4-byte on-disk cache magic: `0x00 'c' 'f' 'c'`. Bytes 0..3 of a
/// [`RevocationCache`] snapshot serialised via
/// [`RevocationCache::write_to_bytes`]. Distinct from [`MAGIC_REV`] so a
/// cache blob cannot be confused with a `.fcrev` envelope.
pub const MAGIC_CACHE: [u8; 4] = [0x00, 0x63, 0x66, 0x63];

/// Cache-file format version. Bumped whenever the on-disk cache CBOR
/// schema changes in a non-forward-compatible way.
pub const CACHE_VERSION_1: u8 = 0x01;

/// Fixed length of the cache-file header, in bytes. 4-byte magic +
/// 1-byte cache-version.
pub const CACHE_HEADER_LEN: usize = 5;

/// The CBOR tag reserved for `COSE_Sign_Tagged` per RFC 9052.
const COSE_SIGN_TAG: u64 = 98;

/// Compute the COSE `external_aad` for a revocation envelope of the
/// given version. Per FC-0024 § External AAD, this is the full 5-byte
/// header (4-byte magic + 1-byte envelope-version), matching the
/// FC-0002/FC-0006 convention. For envelope version `0x01` the AAD
/// is `h'0072666301'`.
///
/// # Examples
///
/// ```
/// use fc_revocation::{external_aad, ENVELOPE_VERSION_1};
/// assert_eq!(
///     external_aad(ENVELOPE_VERSION_1),
///     [0x00, 0x72, 0x66, 0x63, 0x01],
/// );
/// ```
pub fn external_aad(envelope_version: u8) -> [u8; HEADER_LEN] {
    [
        MAGIC_REV[0],
        MAGIC_REV[1],
        MAGIC_REV[2],
        MAGIC_REV[3],
        envelope_version,
    ]
}

// ─── Types ────────────────────────────────────────────────────────────────

/// A principal identity, per FC-0003 §Principals.
///
/// Canonical CBOR encoding: `{"type": <scheme>, "value": <value>}`.
///
/// FC-0021 §Open-scheme vocabulary standardised the field name
/// `scheme` for the type discriminator across the manifest and
/// verifier crates. The CBOR wire key remains `"type"` for on-disk
/// compatibility with FC-0013 draft 0.1 — only the Rust field name
/// aligns to FC-0021.
///
/// The abstract Principal shape is pinned by FC-0013 § Revocation
/// set schema (semantics); the canonical CBOR encoding of that
/// schema is governed by FC-0014 (WIT → Canonical CBOR Mapping).
/// FC-0024's envelope wraps the CBOR-encoded record but does not
/// itself define the record's keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Principal {
    /// Principal scheme discriminator, e.g. `"did:web"`, `"did:key"`,
    /// `"spiffe"`, or `"opaque"`. Serialised as the `"type"` field.
    pub scheme: String,
    /// Type-specific value: a domain for `did:web`, a SPIFFE ID, an
    /// opaque runtime tag, etc.
    pub value: String,
}

/// A COSE signer reference. Canonical CBOR encoding:
/// `{"type": <kind>, "value": <value>}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SignerRef {
    /// Signer type discriminator (mirrors [`Principal::scheme`]).
    /// Serialised as the `"type"` field.
    pub kind: String,
    /// Type-specific value.
    pub value: String,
}

/// A qualified WIT interface identifier.
///
/// Canonical CBOR encoding:
/// `{"package": tstr, "version": tstr, "interface": tstr, "namespace": tstr}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InterfaceId {
    /// Namespace segment (e.g. `"wasi"`).
    pub namespace: String,
    /// Package segment (e.g. `"http"`).
    pub package: String,
    /// Interface segment (e.g. `"outgoing-handler"`).
    pub interface: String,
    /// Semantic version string (e.g. `"0.2.0"`).
    pub version: String,
}

/// Optional narrowing of a revocation set's authority.
///
/// A set with `scope.issuers = [P]` cannot revoke a cookie issued by
/// any principal other than `P`, even if signed by a trusted
/// revocation authority. See FC-0013 §Field semantics for the full
/// scope semantics.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RevocationScope {
    /// If present, the set only applies to cookies issued by one of
    /// these principals.
    pub issuers: Option<Vec<Principal>>,
    /// If present, the set only applies to entries whose signer is
    /// listed here.
    pub signers: Option<Vec<SignerRef>>,
    /// If present, the set only applies to cookies exposing one of
    /// these WIT interfaces.
    pub interfaces: Option<Vec<InterfaceId>>,
}

/// A single revocation entry within a [`RevocationSet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevocationEntry {
    /// Revocation of a specific cookie id (SHA-256 of the manifest).
    Cookie {
        /// Cookie id — the 32-byte SHA-256 digest of the manifest.
        id: [u8; COOKIE_ID_LEN],
        /// Instant from which the revocation takes effect (unix seconds).
        since: Option<i64>,
        /// Short, human-readable justification. Advisory only.
        reason: Option<String>,
    },
    /// Revocation of every key belonging to a signer principal.
    Signer {
        /// The signer principal being retired.
        signer: SignerRef,
        /// Instant from which the revocation takes effect (unix seconds).
        since: Option<i64>,
        /// Short, human-readable justification. Advisory only.
        reason: Option<String>,
    },
    /// Revocation of a specific COSE `kid` for a signer principal.
    SignerKey {
        /// The signer principal owning the retired key.
        signer: SignerRef,
        /// COSE key id of the retired key.
        kid: Vec<u8>,
        /// Instant from which the revocation takes effect (unix seconds).
        since: Option<i64>,
        /// Short, human-readable justification. Advisory only.
        reason: Option<String>,
    },
}

/// A parsed revocation-set payload.
///
/// Payload semantics are defined by FC-0013 §Revocation set schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevocationSet {
    /// Schema version. Must equal [`REVOCATION_SET_VERSION`] for
    /// FC-0013 draft 0.1.
    pub version: u8,
    /// The revocation authority responsible for this set.
    pub issuer: Principal,
    /// Time the set was issued (unix seconds).
    pub issued: i64,
    /// Time the set expires (unix seconds). MANDATORY per FC-0013.
    pub expires: i64,
    /// Monotonically increasing per-issuer epoch. Newer sets have
    /// strictly larger values.
    pub epoch: u64,
    /// Optional narrowing of the set's authority.
    pub scope: Option<RevocationScope>,
    /// Non-empty list of revocation entries.
    pub revocations: Vec<RevocationEntry>,
}

/// A `.fcrev` envelope.
///
/// The envelope wraps a single `COSE_Sign_Tagged` structure preceded
/// by a 5-byte header. Callers hand [`Self::cose_sign_bytes`] to a
/// COSE library for signature verification and, once verified, feed
/// the extracted payload to [`RevocationSet::parse_payload`].
#[derive(Clone, PartialEq, Eq)]
pub struct RevocationEnvelope {
    /// Envelope-version byte (byte 4 of the header on disk).
    pub version: u8,
    /// Raw bytes of the `COSE_Sign_Tagged` CBOR item, including its
    /// outer tag prefix.
    pub cose_sign_bytes: Vec<u8>,
}

impl std::fmt::Debug for RevocationEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationEnvelope")
            .field("version", &self.version)
            .field(
                "cose_sign_bytes",
                &format!("<{} bytes>", self.cose_sign_bytes.len()),
            )
            .finish()
    }
}

// ─── Errors ───────────────────────────────────────────────────────────────

/// Errors surfaced while parsing or serialising a revocation
/// envelope or its payload, or while managing a [`RevocationCache`].
#[derive(Debug, Error)]
pub enum RevocationError {
    /// The envelope header was truncated or absent.
    #[error("envelope header truncated (need {HEADER_LEN} bytes, got {0})")]
    HeaderTruncated(usize),

    /// The magic bytes did not match [`MAGIC_REV`].
    #[error("bad magic: expected {expected:02x?}, got {actual:02x?}")]
    BadMagic {
        /// The magic this crate expects.
        expected: [u8; 4],
        /// The magic actually observed.
        actual: [u8; 4],
    },

    /// The envelope-version byte is unrecognised.
    #[error("unsupported envelope version: 0x{0:02x}")]
    UnsupportedEnvelopeVersion(u8),

    /// The single envelope item was missing its `98` tag prefix.
    #[error("expected COSE_Sign_Tagged (CBOR tag 98) as envelope item")]
    MissingCoseTag,

    /// The single envelope item was not a CBOR-tagged item at all.
    #[error("envelope item was not a CBOR-tagged item")]
    FirstItemNotTagged,

    /// The envelope contained bytes past the single expected item.
    #[error("trailing bytes after envelope item ({0} bytes)")]
    TrailingBytes(usize),

    /// The payload's `version` field is not the supported value.
    #[error("unsupported revocation-set schema version: {0}")]
    UnsupportedSchemaVersion(u64),

    /// The payload was not a CBOR map.
    #[error("revocation-set payload was not a CBOR map")]
    BadPayload,

    /// A mandatory field was absent from the payload.
    #[error("revocation-set missing mandatory field: {0}")]
    MissingField(&'static str),

    /// A field had the wrong CBOR type or shape.
    #[error("revocation-set field {0} has the wrong shape")]
    BadFieldType(&'static str),

    /// A numeric field could not be represented in the target type.
    #[error("revocation-set field {0} is out of range")]
    IntegerOutOfRange(&'static str),

    /// A cookie id was present but not exactly [`COOKIE_ID_LEN`] bytes.
    #[error("cookie id must be {COOKIE_ID_LEN} bytes, got {0}")]
    BadCookieIdLength(usize),

    /// The `revocations` array was empty.
    #[error("revocation-set `revocations` array must be non-empty")]
    EmptyRevocations,

    /// A revocation entry's `type` (variant case name) was not one of
    /// the defined values.
    #[error("unknown revocation-entry kind: {0:?}")]
    UnknownEntryKind(String),

    /// A revocation entry was encoded in the pre-FC-0014 flat shape
    /// (with a top-level `kind` discriminator and payload fields
    /// inlined). FC-0014 §variant requires
    /// `{"type": <case-name>, "value": <payload>}`; receiving the flat
    /// form is a schema-version mismatch that the parser refuses to
    /// silently accept.
    #[error(
        "revocation-entry uses the pre-FC-0014 flat encoding \
         (top-level `kind` field); expected FC-0014 variant shape \
         with `type` and `value` fields"
    )]
    LegacyFlatEntry,

    /// Underlying CBOR decode error.
    #[error("CBOR decode: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),

    /// Underlying CBOR encode error.
    #[error("CBOR encode: {0}")]
    CborEncode(#[from] ciborium::ser::Error<std::io::Error>),

    /// The cache-file header was truncated or absent.
    #[error("cache header truncated (need {CACHE_HEADER_LEN} bytes, got {0})")]
    CacheHeaderTruncated(usize),

    /// The cache-file magic bytes did not match [`MAGIC_CACHE`].
    #[error("bad cache magic: expected {expected:02x?}, got {actual:02x?}")]
    BadCacheMagic {
        /// The magic this crate expects.
        expected: [u8; 4],
        /// The magic actually observed.
        actual: [u8; 4],
    },

    /// The cache-file format-version byte is unrecognised.
    #[error("unsupported cache version: 0x{0:02x}")]
    UnsupportedCacheVersion(u8),

    /// The cache-file body could not be decoded as a canonical CBOR map
    /// matching the cache schema.
    #[error("cache body: {0}")]
    BadCacheBody(&'static str),
}

// ─── Envelope ────────────────────────────────────────────────────────────

impl RevocationEnvelope {
    /// Parse a `.fcrev` envelope from raw bytes.
    ///
    /// This does **not** verify signatures — it only frames the
    /// envelope. Signature verification is FC-0006's job (crate
    /// `fc-signature`).
    pub fn parse(bytes: &[u8]) -> Result<Self, RevocationError> {
        if bytes.len() < HEADER_LEN {
            return Err(RevocationError::HeaderTruncated(bytes.len()));
        }

        let (magic_bytes, rest) = bytes.split_at(4);
        let magic: [u8; 4] = magic_bytes
            .try_into()
            .expect("split_at gave exactly 4 bytes");
        if magic != MAGIC_REV {
            return Err(RevocationError::BadMagic {
                expected: MAGIC_REV,
                actual: magic,
            });
        }

        let version = rest[0];
        if version != ENVELOPE_VERSION_1 {
            return Err(RevocationError::UnsupportedEnvelopeVersion(version));
        }
        let cbor = &rest[1..];

        // Read the single expected CBOR item, tracking its byte span so
        // we can hand the caller the raw representation verbatim.
        let mut cursor = Cursor::new(cbor);
        let first_start = cursor.position() as usize;
        let first_value: ciborium::Value = ciborium::de::from_reader(&mut cursor)?;
        let first_end = cursor.position() as usize;

        match &first_value {
            ciborium::Value::Tag(tag, _) if *tag == COSE_SIGN_TAG => {}
            ciborium::Value::Tag(_, _) => return Err(RevocationError::MissingCoseTag),
            _ => return Err(RevocationError::FirstItemNotTagged),
        }
        let cose_sign_bytes = cbor[first_start..first_end].to_vec();

        if first_end < cbor.len() {
            return Err(RevocationError::TrailingBytes(cbor.len() - first_end));
        }

        Ok(Self {
            version,
            cose_sign_bytes,
        })
    }

    /// Serialise the envelope to canonical bytes.
    ///
    /// The 5-byte header is emitted first, then the COSE_Sign bytes
    /// verbatim. There is no component bag.
    pub fn write(&self) -> Result<Vec<u8>, RevocationError> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.cose_sign_bytes.len());
        out.extend_from_slice(&MAGIC_REV);
        out.push(self.version);
        out.extend_from_slice(&self.cose_sign_bytes);
        Ok(out)
    }

    /// The COSE `external_aad` bytes for this envelope's version.
    pub fn external_aad(&self) -> [u8; HEADER_LEN] {
        external_aad(self.version)
    }
}

// ─── Payload ─────────────────────────────────────────────────────────────

impl RevocationSet {
    /// Parse a revocation-set payload (the canonical CBOR bytes
    /// carried inside the envelope's `COSE_Sign` payload field).
    pub fn parse_payload(payload_bytes: &[u8]) -> Result<Self, RevocationError> {
        let value: ciborium::Value = ciborium::de::from_reader(payload_bytes)?;
        let entries = match value {
            ciborium::Value::Map(entries) => entries,
            _ => return Err(RevocationError::BadPayload),
        };

        let mut fields: BTreeMap<String, ciborium::Value> = BTreeMap::new();
        for (k, v) in entries {
            let key = match k {
                ciborium::Value::Text(s) => s,
                _ => return Err(RevocationError::BadPayload),
            };
            // Later duplicates overwrite earlier ones. Canonical CBOR
            // forbids duplicate keys, but a lenient parser is safer.
            fields.insert(key, v);
        }

        let version_val = fields
            .remove("version")
            .ok_or(RevocationError::MissingField("version"))?;
        let version_u64 = as_u64(&version_val, "version")?;
        if version_u64 != u64::from(REVOCATION_SET_VERSION) {
            return Err(RevocationError::UnsupportedSchemaVersion(version_u64));
        }

        let issuer_val = fields
            .remove("issuer")
            .ok_or(RevocationError::MissingField("issuer"))?;
        let issuer = parse_principal(issuer_val)?;

        let issued_val = fields
            .remove("issued")
            .ok_or(RevocationError::MissingField("issued"))?;
        let issued = as_i64(&issued_val, "issued")?;

        let expires_val = fields
            .remove("expires")
            .ok_or(RevocationError::MissingField("expires"))?;
        let expires = as_i64(&expires_val, "expires")?;

        let epoch_val = fields
            .remove("epoch")
            .ok_or(RevocationError::MissingField("epoch"))?;
        let epoch = as_u64(&epoch_val, "epoch")?;

        let scope = if let Some(v) = fields.remove("scope") {
            Some(parse_scope(v)?)
        } else {
            None
        };

        let revocations_val = fields
            .remove("revocations")
            .ok_or(RevocationError::MissingField("revocations"))?;
        let revocations_array = match revocations_val {
            ciborium::Value::Array(a) => a,
            _ => return Err(RevocationError::BadFieldType("revocations")),
        };
        if revocations_array.is_empty() {
            return Err(RevocationError::EmptyRevocations);
        }
        let mut revocations = Vec::with_capacity(revocations_array.len());
        for entry in revocations_array {
            revocations.push(parse_entry(entry)?);
        }

        // Unknown top-level fields (including `metadata`) are ignored
        // for forward compatibility.

        Ok(Self {
            version: REVOCATION_SET_VERSION,
            issuer,
            issued,
            expires,
            epoch,
            scope,
            revocations,
        })
    }

    /// Serialise this revocation set to canonical CBOR payload bytes
    /// suitable for use as the payload of a `COSE_Sign` structure.
    ///
    /// Canonical CBOR (RFC 8949 §4.2.1) is enforced by emitting map
    /// keys in bytewise lexicographic order of their encoded forms.
    /// Integer, array, and byte-string encodings follow the same rules
    /// via `ciborium`.
    pub fn write_payload(&self) -> Result<Vec<u8>, RevocationError> {
        if self.revocations.is_empty() {
            return Err(RevocationError::EmptyRevocations);
        }
        let mut pairs: Vec<(&'static str, ciborium::Value)> = Vec::new();
        pairs.push(("version", cbor_uint(u64::from(self.version))));
        pairs.push(("issuer", encode_principal(&self.issuer)));
        pairs.push(("issued", cbor_int(self.issued)));
        pairs.push(("expires", cbor_int(self.expires)));
        pairs.push(("epoch", cbor_uint(self.epoch)));
        if let Some(scope) = &self.scope {
            pairs.push(("scope", encode_scope(scope)));
        }
        let array: Vec<ciborium::Value> = self.revocations.iter().map(encode_entry).collect();
        pairs.push(("revocations", ciborium::Value::Array(array)));

        let map = canonical_map(pairs);
        let mut out = Vec::new();
        ciborium::ser::into_writer(&map, &mut out)?;
        Ok(out)
    }
}

// ─── Issuer-fingerprint helper ───────────────────────────────────────────

/// Compute the SHA-256 fingerprint of the canonical CBOR encoding of
/// a [`Principal`]. This matches the FC-0024 § Cache directory layout
/// convention where `<cache_root>/revocations/<issuer-fingerprint>/
/// current.fcrev` names the authoritative on-disk file for an issuer
/// (FC-0024 also requires the fingerprint to be the SHA-256 of the
/// canonical CBOR encoding of the issuer principal).
///
/// # Examples
///
/// ```
/// use fc_revocation::{issuer_fingerprint, Principal};
/// let p = Principal { scheme: "did:web".into(), value: "auth.example.com".into() };
/// assert_eq!(issuer_fingerprint(&p).len(), 32);
/// ```
pub fn issuer_fingerprint(principal: &Principal) -> [u8; 32] {
    let value = encode_principal(principal);
    let mut buf = Vec::new();
    ciborium::ser::into_writer(&value, &mut buf)
        .expect("encoding a Value into a Vec<u8> cannot fail");
    let mut hasher = Sha256::new();
    hasher.update(&buf);
    hasher.finalize().into()
}

// ─── Cache ───────────────────────────────────────────────────────────────

/// In-memory cache of the newest revocation set seen from each issuer.
///
/// The cache enforces the monotonic-epoch rule from FC-0013: an
/// incoming set is rejected as [`RejectReason::StaleEpoch`] if its
/// epoch is not strictly greater than the currently cached epoch for
/// the same issuer. It also exposes query helpers used by host
/// admission (Stage 1 per FC-0006).
///
/// Persistence, distribution, and signature verification are
/// deliberately out of scope. This struct only carries state that was
/// already trusted by a higher layer.
#[derive(Debug, Default, Clone)]
pub struct RevocationCache {
    /// One entry per trusted revocation authority.
    inner: HashMap<Principal, RevocationSet>,
}

/// Outcome of [`RevocationCache::insert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
    /// No existing set for this issuer; the new set was cached.
    Added,
    /// An existing set was superseded by a newer epoch.
    Replaced {
        /// Epoch of the set that was removed.
        old_epoch: u64,
        /// Epoch of the set that took its place.
        new_epoch: u64,
    },
    /// The insert was refused. See [`RejectReason`].
    Rejected(RejectReason),
}

/// Reason [`RevocationCache::insert`] refused a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectReason {
    /// `set.epoch` was not strictly greater than the cached epoch for
    /// the same issuer. Rollback and replay attempts land here.
    StaleEpoch,
    /// `set.expires` was already in the past when the set arrived.
    Expired,
    /// Reserved: the set's declared scope was incompatible with a
    /// prior configuration constraint. Not raised by this crate's
    /// current implementation, but stable so upstream policy can plug
    /// it in without a breaking change.
    ScopeMismatch,
}

impl RevocationCache {
    /// Construct an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of issuers with cached revocation sets.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Return `true` when no issuers have cached revocation sets.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Fetch the currently-cached set for an issuer, if any.
    pub fn get(&self, issuer: &Principal) -> Option<&RevocationSet> {
        self.inner.get(issuer)
    }

    /// Attempt to install a revocation set into the cache.
    ///
    /// The insertion is refused with [`RejectReason::StaleEpoch`]
    /// when `set.epoch <=` the currently-cached epoch for the same
    /// issuer. Callers that want to accept only strictly newer data
    /// SHOULD treat that outcome as a policy-quiet no-op.
    ///
    /// Returns [`InsertOutcome::Added`] when no prior state existed
    /// and [`InsertOutcome::Replaced`] when a stale set was displaced.
    pub fn insert(&mut self, set: RevocationSet) -> Result<InsertOutcome, RevocationError> {
        if let Some(existing) = self.inner.get(&set.issuer) {
            if set.epoch <= existing.epoch {
                return Ok(InsertOutcome::Rejected(RejectReason::StaleEpoch));
            }
            let old_epoch = existing.epoch;
            let new_epoch = set.epoch;
            self.inner.insert(set.issuer.clone(), set);
            Ok(InsertOutcome::Replaced {
                old_epoch,
                new_epoch,
            })
        } else {
            self.inner.insert(set.issuer.clone(), set);
            Ok(InsertOutcome::Added)
        }
    }

    /// `true` if the given cookie id is revoked according to any
    /// currently-valid cached revocation set (i.e. `now <= expires`
    /// and, if present, `since <= now`).
    ///
    /// Expired sets are ignored — treat those with
    /// [`Self::is_stale`] at the issuer level to decide policy.
    pub fn is_cookie_revoked(&self, cookie_id: &[u8; COOKIE_ID_LEN], now: i64) -> bool {
        for set in self.inner.values() {
            if !is_currently_valid(set, now) {
                continue;
            }
            for entry in &set.revocations {
                if let RevocationEntry::Cookie { id, since, .. } = entry {
                    if id == cookie_id && since_is_current(*since, now) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `true` if the signer is revoked according to any currently-
    /// valid cached revocation set. Honours `scope.signers` when
    /// present: a set that scopes to specific signers can only revoke
    /// those signers.
    pub fn is_signer_revoked(&self, signer: &SignerRef, now: i64) -> bool {
        for set in self.inner.values() {
            if !is_currently_valid(set, now) {
                continue;
            }
            if !scope_admits_signer(set.scope.as_ref(), signer) {
                continue;
            }
            for entry in &set.revocations {
                if let RevocationEntry::Signer {
                    signer: s, since, ..
                } = entry
                {
                    if s == signer && since_is_current(*since, now) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `true` if a specific COSE `kid` for the given signer is
    /// revoked. A blanket signer revocation (returned by
    /// [`Self::is_signer_revoked`]) also revokes every key under that
    /// signer, per FC-0013 §Interaction with signature rotation.
    pub fn is_key_revoked(&self, signer: &SignerRef, kid: &[u8], now: i64) -> bool {
        if self.is_signer_revoked(signer, now) {
            return true;
        }
        for set in self.inner.values() {
            if !is_currently_valid(set, now) {
                continue;
            }
            if !scope_admits_signer(set.scope.as_ref(), signer) {
                continue;
            }
            for entry in &set.revocations {
                if let RevocationEntry::SignerKey {
                    signer: s,
                    kid: k,
                    since,
                    ..
                } = entry
                {
                    if s == signer && k.as_slice() == kid && since_is_current(*since, now) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `true` when the newest known revocation set from `issuer` has
    /// `expires < now`. Returns `false` when nothing is cached for
    /// that issuer — the "no data" case is distinct from the "stale
    /// data" case and handled by first-run bootstrap policy per
    /// FC-0013 §First-run bootstrap.
    pub fn is_stale(&self, issuer: &Principal, now: i64) -> bool {
        self.inner
            .get(issuer)
            .map(|set| set.expires < now)
            .unwrap_or(false)
    }

    /// Iterate over the cached revocation sets in a canonical order —
    /// sorted by issuer fingerprint. The order is stable across
    /// serialise/parse round-trips, matching the on-disk encoding
    /// emitted by [`Self::write_to_bytes`].
    pub fn iter_sets_canonical(&self) -> Vec<&RevocationSet> {
        let mut sets: Vec<&RevocationSet> = self.inner.values().collect();
        sets.sort_by(|a, b| issuer_fingerprint(&a.issuer).cmp(&issuer_fingerprint(&b.issuer)));
        sets
    }

    /// Serialise the cache to a self-describing byte blob suitable for
    /// on-disk storage.
    ///
    /// The layout is a 5-byte header ([`MAGIC_CACHE`] + cache format
    /// version byte) followed by canonical CBOR of a two-entry map:
    ///
    /// ```text
    /// {
    ///   "version": <u64>,             # cache schema version
    ///   "sets":    [ <RevocationSet payload CBOR>, ... ],
    /// }
    /// ```
    ///
    /// Sets are emitted in bytewise-sorted order of their issuer
    /// fingerprints so byte-identical caches serialise to byte-identical
    /// blobs. Each set is encoded as a `bstr` wrapping the exact bytes
    /// produced by [`RevocationSet::write_payload`] — this keeps the
    /// serialisation format decoupled from any future schema evolution
    /// of the revocation-set payload itself.
    pub fn write_to_bytes(&self) -> Result<Vec<u8>, RevocationError> {
        let mut set_bytes: Vec<Vec<u8>> = Vec::with_capacity(self.inner.len());
        for set in self.iter_sets_canonical() {
            set_bytes.push(set.write_payload()?);
        }
        let map = canonical_map(vec![
            ("version", cbor_uint(u64::from(CACHE_VERSION_1))),
            (
                "sets",
                ciborium::Value::Array(set_bytes.into_iter().map(ciborium::Value::Bytes).collect()),
            ),
        ]);
        let mut body = Vec::new();
        ciborium::ser::into_writer(&map, &mut body)?;

        let mut out = Vec::with_capacity(CACHE_HEADER_LEN + body.len());
        out.extend_from_slice(&MAGIC_CACHE);
        out.push(CACHE_VERSION_1);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Parse a cache blob produced by [`Self::write_to_bytes`].
    ///
    /// Every `RevocationSet` in the blob is fed back through
    /// [`RevocationCache::insert`], so the resulting cache honours the
    /// monotonic-epoch guard exactly as if the sets had been merged one
    /// at a time. A blob with two sets for the same issuer where the
    /// second has a not-strictly-greater epoch is silently deduplicated;
    /// the canonical writer never emits that shape.
    pub fn parse_from_bytes(bytes: &[u8]) -> Result<Self, RevocationError> {
        if bytes.len() < CACHE_HEADER_LEN {
            return Err(RevocationError::CacheHeaderTruncated(bytes.len()));
        }
        let (magic_bytes, rest) = bytes.split_at(4);
        let magic: [u8; 4] = magic_bytes
            .try_into()
            .expect("split_at gave exactly 4 bytes");
        if magic != MAGIC_CACHE {
            return Err(RevocationError::BadCacheMagic {
                expected: MAGIC_CACHE,
                actual: magic,
            });
        }
        let version = rest[0];
        if version != CACHE_VERSION_1 {
            return Err(RevocationError::UnsupportedCacheVersion(version));
        }
        let body = &rest[1..];

        let value: ciborium::Value = ciborium::de::from_reader(body)?;
        let entries = match value {
            ciborium::Value::Map(entries) => entries,
            _ => return Err(RevocationError::BadCacheBody("body is not a map")),
        };
        let mut fields: BTreeMap<String, ciborium::Value> = BTreeMap::new();
        for (k, v) in entries {
            let key = match k {
                ciborium::Value::Text(s) => s,
                _ => return Err(RevocationError::BadCacheBody("map key is not text")),
            };
            fields.insert(key, v);
        }
        let version_val = fields
            .remove("version")
            .ok_or(RevocationError::BadCacheBody("missing \"version\""))?;
        let version_u64 = as_u64(&version_val, "version")?;
        if version_u64 != u64::from(CACHE_VERSION_1) {
            return Err(RevocationError::UnsupportedCacheVersion(version_u64 as u8));
        }
        let sets_val = fields
            .remove("sets")
            .ok_or(RevocationError::BadCacheBody("missing \"sets\""))?;
        let sets_array = match sets_val {
            ciborium::Value::Array(a) => a,
            _ => return Err(RevocationError::BadCacheBody("\"sets\" is not an array")),
        };

        let mut cache = Self::new();
        for item in sets_array {
            let bytes = match item {
                ciborium::Value::Bytes(b) => b,
                _ => {
                    return Err(RevocationError::BadCacheBody(
                        "\"sets\" entry is not a byte string",
                    ))
                }
            };
            let set = RevocationSet::parse_payload(&bytes)?;
            let _ = cache.insert(set)?;
        }
        Ok(cache)
    }
}

// ─── Internal helpers ────────────────────────────────────────────────────

fn is_currently_valid(set: &RevocationSet, now: i64) -> bool {
    // Expiry is inclusive: a set expires strictly in the past
    // (`expires < now`), so `now <= expires` is still authoritative.
    now <= set.expires
}

fn since_is_current(since: Option<i64>, now: i64) -> bool {
    since.map_or(true, |s| s <= now)
}

fn scope_admits_signer(scope: Option<&RevocationScope>, signer: &SignerRef) -> bool {
    match scope {
        Some(s) => match &s.signers {
            Some(list) => list.iter().any(|x| x == signer),
            None => true,
        },
        None => true,
    }
}

fn as_u64(v: &ciborium::Value, field: &'static str) -> Result<u64, RevocationError> {
    let integer = v.as_integer().ok_or(RevocationError::BadFieldType(field))?;
    let as_i128: i128 = integer.into();
    u64::try_from(as_i128).map_err(|_| RevocationError::IntegerOutOfRange(field))
}

fn as_i64(v: &ciborium::Value, field: &'static str) -> Result<i64, RevocationError> {
    let integer = v.as_integer().ok_or(RevocationError::BadFieldType(field))?;
    let as_i128: i128 = integer.into();
    i64::try_from(as_i128).map_err(|_| RevocationError::IntegerOutOfRange(field))
}

fn cbor_uint(n: u64) -> ciborium::Value {
    ciborium::Value::Integer(
        i128::from(n)
            .try_into()
            .expect("u64 always fits in a CBOR integer"),
    )
}

fn cbor_int(n: i64) -> ciborium::Value {
    ciborium::Value::Integer(
        i128::from(n)
            .try_into()
            .expect("i64 always fits in a CBOR integer"),
    )
}

fn cbor_text(s: &str) -> ciborium::Value {
    ciborium::Value::Text(s.to_owned())
}

fn cbor_bytes(b: &[u8]) -> ciborium::Value {
    ciborium::Value::Bytes(b.to_vec())
}

/// Build a canonical-CBOR map from `(key, value)` pairs. Keys are
/// sorted in the bytewise lexicographic order of their encoded CBOR
/// representations, per RFC 8949 §4.2.1.
fn canonical_map(entries: Vec<(&'static str, ciborium::Value)>) -> ciborium::Value {
    let mut with_bytes: Vec<(Vec<u8>, ciborium::Value, ciborium::Value)> = entries
        .into_iter()
        .map(|(k, v)| {
            let mut buf = Vec::new();
            ciborium::ser::into_writer(&cbor_text(k), &mut buf)
                .expect("encoding a text string into a Vec<u8> cannot fail");
            (buf, cbor_text(k), v)
        })
        .collect();
    with_bytes.sort_by(|a, b| a.0.cmp(&b.0));
    ciborium::Value::Map(with_bytes.into_iter().map(|(_, k, v)| (k, v)).collect())
}

fn encode_principal(p: &Principal) -> ciborium::Value {
    canonical_map(vec![
        ("type", cbor_text(&p.scheme)),
        ("value", cbor_text(&p.value)),
    ])
}

fn encode_signer_ref(s: &SignerRef) -> ciborium::Value {
    canonical_map(vec![
        ("type", cbor_text(&s.kind)),
        ("value", cbor_text(&s.value)),
    ])
}

fn encode_interface_id(i: &InterfaceId) -> ciborium::Value {
    canonical_map(vec![
        ("package", cbor_text(&i.package)),
        ("version", cbor_text(&i.version)),
        ("interface", cbor_text(&i.interface)),
        ("namespace", cbor_text(&i.namespace)),
    ])
}

fn encode_scope(scope: &RevocationScope) -> ciborium::Value {
    let mut pairs: Vec<(&'static str, ciborium::Value)> = Vec::new();
    if let Some(list) = &scope.issuers {
        pairs.push((
            "issuers",
            ciborium::Value::Array(list.iter().map(encode_principal).collect()),
        ));
    }
    if let Some(list) = &scope.signers {
        pairs.push((
            "signers",
            ciborium::Value::Array(list.iter().map(encode_signer_ref).collect()),
        ));
    }
    if let Some(list) = &scope.interfaces {
        pairs.push((
            "interfaces",
            ciborium::Value::Array(list.iter().map(encode_interface_id).collect()),
        ));
    }
    canonical_map(pairs)
}

fn encode_entry(entry: &RevocationEntry) -> ciborium::Value {
    // FC-0014 §variant: a non-unit variant case encodes as
    //   {"type": <case-name>, "value": <payload>}
    // where <payload> is the record of the case's fields encoded per
    // FC-0014 §record. Optional fields (`option<T>`) in the payload
    // record are omitted when None.
    let (case_name, payload) = match entry {
        RevocationEntry::Cookie { id, since, reason } => {
            let mut pairs: Vec<(&'static str, ciborium::Value)> = Vec::new();
            pairs.push(("id", cbor_bytes(id)));
            if let Some(t) = since {
                pairs.push(("since", cbor_int(*t)));
            }
            if let Some(r) = reason {
                pairs.push(("reason", cbor_text(r)));
            }
            ("cookie", canonical_map(pairs))
        }
        RevocationEntry::Signer {
            signer,
            since,
            reason,
        } => {
            let mut pairs: Vec<(&'static str, ciborium::Value)> = Vec::new();
            pairs.push(("signer", encode_signer_ref(signer)));
            if let Some(t) = since {
                pairs.push(("since", cbor_int(*t)));
            }
            if let Some(r) = reason {
                pairs.push(("reason", cbor_text(r)));
            }
            ("signer", canonical_map(pairs))
        }
        RevocationEntry::SignerKey {
            signer,
            kid,
            since,
            reason,
        } => {
            let mut pairs: Vec<(&'static str, ciborium::Value)> = Vec::new();
            pairs.push(("signer", encode_signer_ref(signer)));
            pairs.push(("kid", cbor_bytes(kid)));
            if let Some(t) = since {
                pairs.push(("since", cbor_int(*t)));
            }
            if let Some(r) = reason {
                pairs.push(("reason", cbor_text(r)));
            }
            ("signer-key", canonical_map(pairs))
        }
    };
    canonical_map(vec![("type", cbor_text(case_name)), ("value", payload)])
}

fn parse_principal(v: ciborium::Value) -> Result<Principal, RevocationError> {
    let (scheme, value) = parse_type_value_map(v, "principal")?;
    Ok(Principal { scheme, value })
}

fn parse_signer_ref(v: ciborium::Value) -> Result<SignerRef, RevocationError> {
    let (kind, value) = parse_type_value_map(v, "signer")?;
    Ok(SignerRef { kind, value })
}

fn parse_type_value_map(
    v: ciborium::Value,
    field: &'static str,
) -> Result<(String, String), RevocationError> {
    let entries = match v {
        ciborium::Value::Map(entries) => entries,
        _ => return Err(RevocationError::BadFieldType(field)),
    };
    let mut ty: Option<String> = None;
    let mut val: Option<String> = None;
    for (k, vv) in entries {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType(field)),
        };
        let text = match vv {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType(field)),
        };
        match key.as_str() {
            "type" => ty = Some(text),
            "value" => val = Some(text),
            _ => { /* ignore for forward compatibility */ }
        }
    }
    let ty = ty.ok_or(RevocationError::MissingField("type"))?;
    let val = val.ok_or(RevocationError::MissingField("value"))?;
    Ok((ty, val))
}

fn parse_interface_id(v: ciborium::Value) -> Result<InterfaceId, RevocationError> {
    let entries = match v {
        ciborium::Value::Map(entries) => entries,
        _ => return Err(RevocationError::BadFieldType("interface")),
    };
    let mut namespace: Option<String> = None;
    let mut package: Option<String> = None;
    let mut interface: Option<String> = None;
    let mut version: Option<String> = None;
    for (k, vv) in entries {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType("interface")),
        };
        let text = match vv {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType("interface")),
        };
        match key.as_str() {
            "namespace" => namespace = Some(text),
            "package" => package = Some(text),
            "interface" => interface = Some(text),
            "version" => version = Some(text),
            _ => {}
        }
    }
    Ok(InterfaceId {
        namespace: namespace.ok_or(RevocationError::MissingField("namespace"))?,
        package: package.ok_or(RevocationError::MissingField("package"))?,
        interface: interface.ok_or(RevocationError::MissingField("interface"))?,
        version: version.ok_or(RevocationError::MissingField("version"))?,
    })
}

fn parse_scope(v: ciborium::Value) -> Result<RevocationScope, RevocationError> {
    let entries = match v {
        ciborium::Value::Map(entries) => entries,
        _ => return Err(RevocationError::BadFieldType("scope")),
    };
    let mut scope = RevocationScope::default();
    for (k, vv) in entries {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType("scope")),
        };
        match key.as_str() {
            "issuers" => {
                let arr = match vv {
                    ciborium::Value::Array(a) => a,
                    _ => return Err(RevocationError::BadFieldType("scope.issuers")),
                };
                let mut list = Vec::with_capacity(arr.len());
                for item in arr {
                    list.push(parse_principal(item)?);
                }
                scope.issuers = Some(list);
            }
            "signers" => {
                let arr = match vv {
                    ciborium::Value::Array(a) => a,
                    _ => return Err(RevocationError::BadFieldType("scope.signers")),
                };
                let mut list = Vec::with_capacity(arr.len());
                for item in arr {
                    list.push(parse_signer_ref(item)?);
                }
                scope.signers = Some(list);
            }
            "interfaces" => {
                let arr = match vv {
                    ciborium::Value::Array(a) => a,
                    _ => return Err(RevocationError::BadFieldType("scope.interfaces")),
                };
                let mut list = Vec::with_capacity(arr.len());
                for item in arr {
                    list.push(parse_interface_id(item)?);
                }
                scope.interfaces = Some(list);
            }
            _ => {}
        }
    }
    Ok(scope)
}

fn parse_entry(v: ciborium::Value) -> Result<RevocationEntry, RevocationError> {
    // FC-0014 §variant: a revocation entry is a two-entry map with
    // fields `"type"` (case name, tstr) and `"value"` (payload record).
    // The pre-FC-0014 flat encoding — a top-level `kind` field with the
    // payload fields inlined — is a schema-version mismatch and is
    // rejected explicitly rather than silently reinterpreted.
    let entries = match v {
        ciborium::Value::Map(entries) => entries,
        _ => return Err(RevocationError::BadFieldType("revocation-entry")),
    };
    // Collect into a name -> value map for lookup. Duplicate keys are
    // last-writer-wins, matching lenient parsing elsewhere.
    let mut fields: BTreeMap<String, ciborium::Value> = BTreeMap::new();
    for (k, vv) in entries {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType("revocation-entry")),
        };
        fields.insert(key, vv);
    }

    // Detect the pre-FC-0014 flat shape and refuse it explicitly. Any
    // top-level `kind` field signals the old encoding, regardless of
    // whether the payload happens to also carry FC-0014-shaped fields.
    if fields.contains_key("kind") {
        return Err(RevocationError::LegacyFlatEntry);
    }

    let type_val = fields
        .remove("type")
        .ok_or(RevocationError::MissingField("type"))?;
    let case_name = match type_val {
        ciborium::Value::Text(s) => s,
        _ => return Err(RevocationError::BadFieldType("type")),
    };

    let value_val = fields
        .remove("value")
        .ok_or(RevocationError::MissingField("value"))?;
    let payload_entries = match value_val {
        ciborium::Value::Map(entries) => entries,
        _ => return Err(RevocationError::BadFieldType("value")),
    };

    // Collect the payload record's fields the same way as the outer
    // envelope: text-string keys, last-writer-wins on duplicates.
    let mut payload: BTreeMap<String, ciborium::Value> = BTreeMap::new();
    for (k, vv) in payload_entries {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => return Err(RevocationError::BadFieldType("value")),
        };
        payload.insert(key, vv);
    }

    let since = match payload.remove("since") {
        Some(v) => Some(as_i64(&v, "since")?),
        None => None,
    };
    let reason = match payload.remove("reason") {
        Some(ciborium::Value::Text(s)) => Some(s),
        Some(_) => return Err(RevocationError::BadFieldType("reason")),
        None => None,
    };

    match case_name.as_str() {
        "cookie" => {
            let id_val = payload
                .remove("id")
                .ok_or(RevocationError::MissingField("id"))?;
            let id_bytes = match id_val {
                ciborium::Value::Bytes(b) => b,
                _ => return Err(RevocationError::BadFieldType("id")),
            };
            if id_bytes.len() != COOKIE_ID_LEN {
                return Err(RevocationError::BadCookieIdLength(id_bytes.len()));
            }
            let mut id = [0u8; COOKIE_ID_LEN];
            id.copy_from_slice(&id_bytes);
            Ok(RevocationEntry::Cookie { id, since, reason })
        }
        "signer" => {
            let signer_val = payload
                .remove("signer")
                .ok_or(RevocationError::MissingField("signer"))?;
            let signer = parse_signer_ref(signer_val)?;
            Ok(RevocationEntry::Signer {
                signer,
                since,
                reason,
            })
        }
        "signer-key" => {
            let signer_val = payload
                .remove("signer")
                .ok_or(RevocationError::MissingField("signer"))?;
            let signer = parse_signer_ref(signer_val)?;
            let kid_val = payload
                .remove("kid")
                .ok_or(RevocationError::MissingField("kid"))?;
            let kid = match kid_val {
                ciborium::Value::Bytes(b) => b,
                _ => return Err(RevocationError::BadFieldType("kid")),
            };
            Ok(RevocationEntry::SignerKey {
                signer,
                kid,
                since,
                reason,
            })
        }
        other => Err(RevocationError::UnknownEntryKind(other.to_string())),
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_issuer() -> Principal {
        Principal {
            scheme: "did:web".into(),
            value: "auth.example.com".into(),
        }
    }

    fn sample_signer() -> SignerRef {
        SignerRef {
            kind: "did:key".into(),
            value: "z6Mk...abc".into(),
        }
    }

    fn sample_cookie_id(seed: u8) -> [u8; COOKIE_ID_LEN] {
        let mut out = [0u8; COOKIE_ID_LEN];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = seed.wrapping_add(i as u8);
        }
        out
    }

    fn synthetic_cose_bytes() -> Vec<u8> {
        // Not a real COSE_Sign — just a CBOR-tagged item (tag 98)
        // wrapping an empty array. Enough to satisfy envelope framing.
        // Bytes: 0xd8 0x62 (tag 98) 0x80 (empty array)
        vec![0xd8, 0x62, 0x80]
    }

    // ─── Envelope tests ─────────────────────────────────────────────

    #[test]
    fn magic_and_lengths_are_normative() {
        assert_eq!(MAGIC_REV, [0x00, 0x72, 0x66, 0x63]);
        assert_eq!(HEADER_LEN, 5);
        assert_eq!(COOKIE_ID_LEN, 32);
        assert_eq!(REVOCATION_SET_VERSION, 1);
    }

    #[test]
    fn external_aad_pins_five_bytes_for_v1() {
        // FC-0024 § External AAD: h'0072666301' for envelope v1.
        assert_eq!(
            external_aad(ENVELOPE_VERSION_1),
            [0x00, 0x72, 0x66, 0x63, 0x01]
        );
    }

    #[test]
    fn envelope_roundtrip_empty_cose() {
        let env = RevocationEnvelope {
            version: ENVELOPE_VERSION_1,
            cose_sign_bytes: synthetic_cose_bytes(),
        };
        let bytes = env.write().expect("write");
        assert_eq!(bytes[..HEADER_LEN], external_aad(ENVELOPE_VERSION_1));
        let parsed = RevocationEnvelope::parse(&bytes).expect("parse");
        assert_eq!(parsed.version, ENVELOPE_VERSION_1);
        assert_eq!(parsed.cose_sign_bytes, synthetic_cose_bytes());
        assert_eq!(parsed.external_aad(), external_aad(ENVELOPE_VERSION_1));
        // Byte-for-byte determinism.
        let bytes_again = parsed.write().expect("write again");
        assert_eq!(bytes_again, bytes);
    }

    #[test]
    fn envelope_header_truncated() {
        assert!(matches!(
            RevocationEnvelope::parse(b""),
            Err(RevocationError::HeaderTruncated(0))
        ));
        assert!(matches!(
            RevocationEnvelope::parse(&[0x00, 0x72, 0x66, 0x63]),
            Err(RevocationError::HeaderTruncated(4))
        ));
    }

    #[test]
    fn envelope_rejects_entirely_wrong_magic() {
        let mut bytes = vec![0xff, 0xff, 0xff, 0xff, 0x01];
        bytes.extend_from_slice(&synthetic_cose_bytes());
        match RevocationEnvelope::parse(&bytes) {
            Err(RevocationError::BadMagic { expected, actual }) => {
                assert_eq!(expected, MAGIC_REV);
                assert_eq!(actual, [0xff, 0xff, 0xff, 0xff]);
            }
            other => panic!("expected BadMagic, got {other:?}"),
        }
    }

    #[test]
    fn envelope_rejects_fc_magic_on_rev_file() {
        // fc-artifact's magic is 0x00 'f' 'c' 0x01 — a fully-valid .fc
        // header must not decode as a revocation envelope.
        let mut bytes = vec![0x00, 0x66, 0x63, 0x01, 0x01];
        bytes.extend_from_slice(&synthetic_cose_bytes());
        match RevocationEnvelope::parse(&bytes) {
            Err(RevocationError::BadMagic { actual, .. }) => {
                assert_eq!(actual, [0x00, 0x66, 0x63, 0x01]);
            }
            other => panic!("expected BadMagic, got {other:?}"),
        }
    }

    #[test]
    fn envelope_rejects_unsupported_version() {
        let mut bytes = vec![0x00, 0x72, 0x66, 0x63, 0x02];
        bytes.extend_from_slice(&synthetic_cose_bytes());
        assert!(matches!(
            RevocationEnvelope::parse(&bytes),
            Err(RevocationError::UnsupportedEnvelopeVersion(0x02))
        ));
    }

    #[test]
    fn envelope_rejects_missing_cose_tag() {
        // Tag 42 instead of 98.
        let mut bytes = vec![0x00, 0x72, 0x66, 0x63, 0x01];
        bytes.extend_from_slice(&[0xd8, 0x2a, 0x80]);
        assert!(matches!(
            RevocationEnvelope::parse(&bytes),
            Err(RevocationError::MissingCoseTag)
        ));
    }

    #[test]
    fn envelope_rejects_untagged_first_item() {
        // Untagged empty array as the sole envelope item.
        let mut bytes = vec![0x00, 0x72, 0x66, 0x63, 0x01];
        bytes.extend_from_slice(&[0x80]);
        assert!(matches!(
            RevocationEnvelope::parse(&bytes),
            Err(RevocationError::FirstItemNotTagged)
        ));
    }

    #[test]
    fn envelope_rejects_trailing_bytes() {
        let env = RevocationEnvelope {
            version: ENVELOPE_VERSION_1,
            cose_sign_bytes: synthetic_cose_bytes(),
        };
        let mut bytes = env.write().unwrap();
        bytes.push(0xff);
        assert!(matches!(
            RevocationEnvelope::parse(&bytes),
            Err(RevocationError::TrailingBytes(1))
        ));
    }

    // ─── Payload tests ──────────────────────────────────────────────

    fn sample_set_with_mixed_entries(now: i64) -> RevocationSet {
        RevocationSet {
            version: REVOCATION_SET_VERSION,
            issuer: sample_issuer(),
            issued: now - 60,
            expires: now + 3_600,
            epoch: 7,
            scope: Some(RevocationScope {
                issuers: Some(vec![sample_issuer()]),
                signers: Some(vec![sample_signer()]),
                interfaces: Some(vec![InterfaceId {
                    namespace: "wasi".into(),
                    package: "http".into(),
                    interface: "outgoing-handler".into(),
                    version: "0.2.0".into(),
                }]),
            }),
            revocations: vec![
                RevocationEntry::Cookie {
                    id: sample_cookie_id(0x10),
                    since: Some(now - 30),
                    reason: Some("issued in error".into()),
                },
                RevocationEntry::Signer {
                    signer: sample_signer(),
                    since: None,
                    reason: Some("employee departure".into()),
                },
                RevocationEntry::SignerKey {
                    signer: sample_signer(),
                    kid: vec![0xde, 0xad, 0xbe, 0xef],
                    since: Some(now - 10),
                    reason: None,
                },
            ],
        }
    }

    #[test]
    fn payload_mixed_entries_roundtrip() {
        let now = 1_700_000_000;
        let set = sample_set_with_mixed_entries(now);
        let bytes = set.write_payload().expect("write");
        let parsed = RevocationSet::parse_payload(&bytes).expect("parse");
        assert_eq!(parsed, set);
        // Determinism: encoding twice yields identical bytes.
        let bytes_again = parsed.write_payload().expect("write again");
        assert_eq!(bytes_again, bytes);
    }

    /// Build an FC-0014 `{"type", "value"}` revocation-entry map for a
    /// cookie revocation, suitable for hand-constructed payloads.
    fn cookie_entry_value(id: &[u8]) -> ciborium::Value {
        canonical_map(vec![
            ("type", cbor_text("cookie")),
            ("value", canonical_map(vec![("id", cbor_bytes(id))])),
        ])
    }

    #[test]
    fn payload_rejects_unknown_entry_kind() {
        // Manually construct a payload whose sole entry has an
        // unrecognised variant case name.
        let payload = canonical_map(vec![
            ("version", cbor_uint(1)),
            ("issuer", encode_principal(&sample_issuer())),
            ("issued", cbor_int(1_000_000)),
            ("expires", cbor_int(2_000_000)),
            ("epoch", cbor_uint(1)),
            (
                "revocations",
                ciborium::Value::Array(vec![canonical_map(vec![
                    ("type", cbor_text("not-a-real-kind")),
                    ("value", canonical_map(vec![])),
                ])]),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&payload, &mut bytes).unwrap();

        match RevocationSet::parse_payload(&bytes) {
            Err(RevocationError::UnknownEntryKind(k)) => {
                assert_eq!(k, "not-a-real-kind");
            }
            other => panic!("expected UnknownEntryKind, got {other:?}"),
        }
    }

    #[test]
    fn payload_rejects_missing_expires() {
        // Mandatory `expires` is missing — everything else is well-formed.
        let payload = canonical_map(vec![
            ("version", cbor_uint(1)),
            ("issuer", encode_principal(&sample_issuer())),
            ("issued", cbor_int(1_000_000)),
            ("epoch", cbor_uint(1)),
            (
                "revocations",
                ciborium::Value::Array(vec![cookie_entry_value(&sample_cookie_id(0x22))]),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&payload, &mut bytes).unwrap();

        match RevocationSet::parse_payload(&bytes) {
            Err(RevocationError::MissingField(name)) => assert_eq!(name, "expires"),
            other => panic!("expected MissingField(\"expires\"), got {other:?}"),
        }
    }

    #[test]
    fn payload_rejects_empty_revocations() {
        let payload = canonical_map(vec![
            ("version", cbor_uint(1)),
            ("issuer", encode_principal(&sample_issuer())),
            ("issued", cbor_int(1_000_000)),
            ("expires", cbor_int(2_000_000)),
            ("epoch", cbor_uint(1)),
            ("revocations", ciborium::Value::Array(vec![])),
        ]);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&payload, &mut bytes).unwrap();
        assert!(matches!(
            RevocationSet::parse_payload(&bytes),
            Err(RevocationError::EmptyRevocations)
        ));
    }

    #[test]
    fn payload_rejects_wrong_schema_version() {
        let payload = canonical_map(vec![
            ("version", cbor_uint(2)),
            ("issuer", encode_principal(&sample_issuer())),
            ("issued", cbor_int(1_000_000)),
            ("expires", cbor_int(2_000_000)),
            ("epoch", cbor_uint(1)),
            (
                "revocations",
                ciborium::Value::Array(vec![cookie_entry_value(&sample_cookie_id(0x00))]),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&payload, &mut bytes).unwrap();
        assert!(matches!(
            RevocationSet::parse_payload(&bytes),
            Err(RevocationError::UnsupportedSchemaVersion(2))
        ));
    }

    #[test]
    fn cookie_entry_wire_shape_is_fc0014_variant() {
        // FC-0014 §variant: a `cookie` revocation-entry must serialise
        // to a two-entry map with keys "type" and "value". Decode the
        // written entry with a raw ciborium pass and verify the on-wire
        // structure directly — not just that our own round-trip works.
        let id = sample_cookie_id(0x33);
        let entry = RevocationEntry::Cookie {
            id,
            since: Some(1_700_000_000),
            reason: Some("issued in error".into()),
        };
        let value = encode_entry(&entry);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&value, &mut bytes).unwrap();

        let decoded: ciborium::Value = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let entries = match decoded {
            ciborium::Value::Map(entries) => entries,
            other => panic!("expected top-level Map, got {other:?}"),
        };
        assert_eq!(
            entries.len(),
            2,
            "FC-0014 variant is exactly two keys: \"type\" and \"value\""
        );

        // Canonical CBOR key ordering: shorter-encoded key first, so
        // "type" (4 chars) precedes "value" (5 chars).
        let (k0, v0) = &entries[0];
        let (k1, v1) = &entries[1];
        assert_eq!(k0, &cbor_text("type"));
        assert_eq!(v0, &cbor_text("cookie"));
        assert_eq!(k1, &cbor_text("value"));

        // The `value` is the payload record with FC-0014-canonically
        // ordered keys: "id" (2), "since" (5), "reason" (6). Bytewise
        // lex on encoded text-string keys places them in that order.
        let payload_entries = match v1 {
            ciborium::Value::Map(entries) => entries,
            other => panic!("expected payload Map, got {other:?}"),
        };
        assert_eq!(payload_entries.len(), 3, "id + since + reason");
        assert_eq!(payload_entries[0].0, cbor_text("id"));
        assert_eq!(payload_entries[0].1, cbor_bytes(&id));
        assert_eq!(payload_entries[1].0, cbor_text("since"));
        assert_eq!(payload_entries[2].0, cbor_text("reason"));
    }

    #[test]
    fn cookie_entry_omits_optional_fields_when_none() {
        // Optional payload fields (`since`, `reason`) that are None must
        // be omitted from the `value` map per FC-0014 §record.
        let id = sample_cookie_id(0x55);
        let entry = RevocationEntry::Cookie {
            id,
            since: None,
            reason: None,
        };
        let value = encode_entry(&entry);
        match &value {
            ciborium::Value::Map(entries) => {
                assert_eq!(entries.len(), 2);
                let payload = match &entries[1].1 {
                    ciborium::Value::Map(p) => p,
                    other => panic!("expected payload Map, got {other:?}"),
                };
                assert_eq!(payload.len(), 1, "only `id` when since/reason are None");
                assert_eq!(payload[0].0, cbor_text("id"));
            }
            other => panic!("expected Map, got {other:?}"),
        }
    }

    #[test]
    fn payload_rejects_pre_fc0014_flat_entry_shape() {
        // The old on-wire shape for a `cookie` revocation-entry was a
        // flat map with a top-level `kind` discriminator and the
        // payload fields inlined:
        //   {"kind": "cookie", "id": h'...', "since": ..., "reason": ...}
        // FC-0014 replaces this with {"type", "value"}. Receiving the
        // legacy shape is a schema-version mismatch and must be
        // rejected — never silently reinterpreted.
        let legacy_entry = canonical_map(vec![
            ("kind", cbor_text("cookie")),
            ("id", cbor_bytes(&sample_cookie_id(0x77))),
            ("since", cbor_int(1_700_000_000)),
            ("reason", cbor_text("issued in error")),
        ]);
        let payload = canonical_map(vec![
            ("version", cbor_uint(1)),
            ("issuer", encode_principal(&sample_issuer())),
            ("issued", cbor_int(1_000_000)),
            ("expires", cbor_int(2_000_000)),
            ("epoch", cbor_uint(1)),
            ("revocations", ciborium::Value::Array(vec![legacy_entry])),
        ]);
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(&payload, &mut bytes).unwrap();
        assert!(matches!(
            RevocationSet::parse_payload(&bytes),
            Err(RevocationError::LegacyFlatEntry)
        ));
    }

    // ─── Fingerprint ────────────────────────────────────────────────

    #[test]
    fn issuer_fingerprint_is_stable_and_distinct() {
        let a = Principal {
            scheme: "did:web".into(),
            value: "a.example.com".into(),
        };
        let b = Principal {
            scheme: "did:web".into(),
            value: "b.example.com".into(),
        };
        let fp_a = issuer_fingerprint(&a);
        let fp_b = issuer_fingerprint(&b);
        assert_eq!(fp_a, issuer_fingerprint(&a));
        assert_ne!(fp_a, fp_b);
    }

    // ─── Cache tests ────────────────────────────────────────────────

    fn set_at(
        issuer: Principal,
        epoch: u64,
        issued: i64,
        expires: i64,
        entries: Vec<RevocationEntry>,
    ) -> RevocationSet {
        RevocationSet {
            version: REVOCATION_SET_VERSION,
            issuer,
            issued,
            expires,
            epoch,
            scope: None,
            revocations: entries,
        }
    }

    #[test]
    fn cache_monotonic_epoch_wins() {
        let mut cache = RevocationCache::new();
        let issuer = sample_issuer();
        let cookie_a = sample_cookie_id(0xa0);
        let cookie_b = sample_cookie_id(0xb0);

        let now = 1_700_000_000;

        let first = set_at(
            issuer.clone(),
            5,
            now - 100,
            now + 3_600,
            vec![RevocationEntry::Cookie {
                id: cookie_a,
                since: None,
                reason: None,
            }],
        );
        assert_eq!(cache.insert(first).unwrap(), InsertOutcome::Added);

        let stale = set_at(
            issuer.clone(),
            4,
            now - 200,
            now + 3_600,
            vec![RevocationEntry::Cookie {
                id: cookie_b,
                since: None,
                reason: None,
            }],
        );
        assert_eq!(
            cache.insert(stale).unwrap(),
            InsertOutcome::Rejected(RejectReason::StaleEpoch)
        );

        // Same epoch is also stale.
        let equal = set_at(
            issuer.clone(),
            5,
            now - 50,
            now + 7_200,
            vec![RevocationEntry::Cookie {
                id: cookie_b,
                since: None,
                reason: None,
            }],
        );
        assert_eq!(
            cache.insert(equal).unwrap(),
            InsertOutcome::Rejected(RejectReason::StaleEpoch)
        );

        // A strictly-newer epoch replaces the entry and its cookies.
        let fresh = set_at(
            issuer.clone(),
            6,
            now - 10,
            now + 7_200,
            vec![RevocationEntry::Cookie {
                id: cookie_b,
                since: None,
                reason: None,
            }],
        );
        assert_eq!(
            cache.insert(fresh).unwrap(),
            InsertOutcome::Replaced {
                old_epoch: 5,
                new_epoch: 6,
            }
        );

        // cookie_a was only in the epoch-5 set and is no longer revoked.
        assert!(!cache.is_cookie_revoked(&cookie_a, now));
        assert!(cache.is_cookie_revoked(&cookie_b, now));
    }

    #[test]
    fn cache_cookie_scope_and_currency() {
        let mut cache = RevocationCache::new();
        let now = 1_700_000_000;
        let target = sample_cookie_id(0xc0);
        let other = sample_cookie_id(0xdd);

        // A currently-valid set revoking `target`.
        cache
            .insert(set_at(
                sample_issuer(),
                1,
                now - 100,
                now + 3_600,
                vec![RevocationEntry::Cookie {
                    id: target,
                    since: Some(now - 30),
                    reason: None,
                }],
            ))
            .unwrap();

        // Cookies not listed are not revoked.
        assert!(!cache.is_cookie_revoked(&other, now));
        // Cookies listed and current in time are revoked.
        assert!(cache.is_cookie_revoked(&target, now));
        // Future `since` means the revocation is not yet effective.
        assert!(!cache.is_cookie_revoked(&target, now - 60));

        // A separate issuer whose set has already expired must not
        // report a cookie as revoked, even if it lists it.
        let expired_issuer = Principal {
            scheme: "did:web".into(),
            value: "expired.example.com".into(),
        };
        let expired_target = sample_cookie_id(0xee);
        cache
            .insert(set_at(
                expired_issuer,
                1,
                now - 7_200,
                now - 3_600, // already expired
                vec![RevocationEntry::Cookie {
                    id: expired_target,
                    since: None,
                    reason: None,
                }],
            ))
            .unwrap();
        assert!(!cache.is_cookie_revoked(&expired_target, now));
    }

    #[test]
    fn cache_signer_and_key_revocation() {
        let mut cache = RevocationCache::new();
        let now = 1_700_000_000;
        let signer = sample_signer();
        let unrelated_signer = SignerRef {
            kind: "did:key".into(),
            value: "z6Mk...zzz".into(),
        };

        cache
            .insert(RevocationSet {
                version: REVOCATION_SET_VERSION,
                issuer: sample_issuer(),
                issued: now - 60,
                expires: now + 3_600,
                epoch: 1,
                scope: Some(RevocationScope {
                    signers: Some(vec![signer.clone()]),
                    ..RevocationScope::default()
                }),
                revocations: vec![RevocationEntry::SignerKey {
                    signer: signer.clone(),
                    kid: vec![0x01, 0x02, 0x03],
                    since: None,
                    reason: None,
                }],
            })
            .unwrap();

        // Correct signer + kid: revoked.
        assert!(cache.is_key_revoked(&signer, &[0x01, 0x02, 0x03], now));
        // Different kid under the same signer: not revoked.
        assert!(!cache.is_key_revoked(&signer, &[0x04, 0x05], now));
        // Signer scope excludes unrelated signers even by direct match.
        assert!(!cache.is_key_revoked(&unrelated_signer, &[0x01, 0x02, 0x03], now));
        // The signer itself is not blanket-revoked yet.
        assert!(!cache.is_signer_revoked(&signer, now));

        // A blanket signer revocation retires every kid under the
        // signer. Use a fresh issuer to avoid the monotonic-epoch
        // guard rejecting the update on the same issuer.
        let blanket_issuer = Principal {
            scheme: "did:web".into(),
            value: "blanket.example.com".into(),
        };
        cache
            .insert(RevocationSet {
                version: REVOCATION_SET_VERSION,
                issuer: blanket_issuer,
                issued: now - 30,
                expires: now + 3_600,
                epoch: 1,
                scope: None,
                revocations: vec![RevocationEntry::Signer {
                    signer: signer.clone(),
                    since: None,
                    reason: Some("compromise".into()),
                }],
            })
            .unwrap();
        assert!(cache.is_signer_revoked(&signer, now));
        assert!(cache.is_key_revoked(&signer, &[0xff, 0xff], now));
    }

    #[test]
    fn cache_is_stale_reports_expired_data() {
        let mut cache = RevocationCache::new();
        let now = 1_700_000_000;
        let issuer = sample_issuer();

        // No cached data for the issuer yet: "stale" is false — the
        // bootstrap case is handled separately.
        assert!(!cache.is_stale(&issuer, now));

        // Fresh data: not stale.
        cache
            .insert(set_at(
                issuer.clone(),
                1,
                now - 60,
                now + 3_600,
                vec![RevocationEntry::Cookie {
                    id: sample_cookie_id(1),
                    since: None,
                    reason: None,
                }],
            ))
            .unwrap();
        assert!(!cache.is_stale(&issuer, now));
        assert!(!cache.is_stale(&issuer, now + 3_600)); // boundary — not < now

        // Once `now` moves past `expires`, the newest known set is
        // stale.
        assert!(cache.is_stale(&issuer, now + 3_601));
    }

    #[test]
    fn cache_len_and_get() {
        let mut cache = RevocationCache::new();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
        let issuer = sample_issuer();
        assert!(cache.get(&issuer).is_none());

        cache
            .insert(set_at(
                issuer.clone(),
                1,
                0,
                1_000,
                vec![RevocationEntry::Cookie {
                    id: sample_cookie_id(0),
                    since: None,
                    reason: None,
                }],
            ))
            .unwrap();
        assert_eq!(cache.len(), 1);
        assert!(!cache.is_empty());
        let got = cache.get(&issuer).expect("cached");
        assert_eq!(got.epoch, 1);
    }

    // ─── On-disk cache format ───────────────────────────────────────

    #[test]
    fn cache_ondisk_magic_and_length_pinned() {
        assert_eq!(MAGIC_CACHE, [0x00, 0x63, 0x66, 0x63]);
        assert_eq!(CACHE_HEADER_LEN, 5);
        assert_eq!(CACHE_VERSION_1, 1);
    }

    #[test]
    fn cache_ondisk_empty_roundtrip() {
        let cache = RevocationCache::new();
        let bytes = cache.write_to_bytes().expect("write");
        assert_eq!(&bytes[..4], &MAGIC_CACHE);
        assert_eq!(bytes[4], CACHE_VERSION_1);
        let parsed = RevocationCache::parse_from_bytes(&bytes).expect("parse");
        assert!(parsed.is_empty());
    }

    #[test]
    fn cache_ondisk_roundtrip_two_issuers() {
        let now = 1_700_000_000;
        let issuer_a = Principal {
            scheme: "did:web".into(),
            value: "a.example.com".into(),
        };
        let issuer_b = Principal {
            scheme: "did:web".into(),
            value: "b.example.com".into(),
        };

        let mut cache = RevocationCache::new();
        cache
            .insert(set_at(
                issuer_a.clone(),
                5,
                now - 60,
                now + 3_600,
                vec![RevocationEntry::Cookie {
                    id: sample_cookie_id(0x11),
                    since: Some(now - 10),
                    reason: Some("issued in error".into()),
                }],
            ))
            .unwrap();
        cache
            .insert(set_at(
                issuer_b.clone(),
                9,
                now - 30,
                now + 7_200,
                vec![
                    RevocationEntry::Signer {
                        signer: SignerRef {
                            kind: "did:key".into(),
                            value: "z6Mk...def".into(),
                        },
                        since: None,
                        reason: Some("compromise".into()),
                    },
                    RevocationEntry::Cookie {
                        id: sample_cookie_id(0x22),
                        since: None,
                        reason: None,
                    },
                ],
            ))
            .unwrap();

        let bytes = cache.write_to_bytes().expect("write");
        // Determinism — two calls to write_to_bytes yield identical output.
        let bytes_again = cache.write_to_bytes().expect("write again");
        assert_eq!(bytes, bytes_again);

        let parsed = RevocationCache::parse_from_bytes(&bytes).expect("parse");
        assert_eq!(parsed.len(), 2);
        let a = parsed.get(&issuer_a).expect("issuer_a present");
        assert_eq!(a.epoch, 5);
        assert_eq!(a.revocations.len(), 1);
        let b = parsed.get(&issuer_b).expect("issuer_b present");
        assert_eq!(b.epoch, 9);
        assert_eq!(b.revocations.len(), 2);

        // Re-writing the parsed cache yields byte-identical output, so
        // encoding is stable under a round-trip.
        assert_eq!(parsed.write_to_bytes().expect("write"), bytes);
    }

    #[test]
    fn cache_ondisk_rejects_bad_magic() {
        let mut bytes = vec![0xff, 0xff, 0xff, 0xff, CACHE_VERSION_1];
        // Append an empty CBOR map so the body is at least parseable.
        ciborium::ser::into_writer(&canonical_map(vec![]), &mut bytes).unwrap();
        match RevocationCache::parse_from_bytes(&bytes) {
            Err(RevocationError::BadCacheMagic { expected, actual }) => {
                assert_eq!(expected, MAGIC_CACHE);
                assert_eq!(actual, [0xff, 0xff, 0xff, 0xff]);
            }
            other => panic!("expected BadCacheMagic, got {other:?}"),
        }
    }

    #[test]
    fn cache_ondisk_rejects_bad_version() {
        let mut bytes = vec![
            MAGIC_CACHE[0],
            MAGIC_CACHE[1],
            MAGIC_CACHE[2],
            MAGIC_CACHE[3],
            0x02,
        ];
        ciborium::ser::into_writer(&canonical_map(vec![]), &mut bytes).unwrap();
        assert!(matches!(
            RevocationCache::parse_from_bytes(&bytes),
            Err(RevocationError::UnsupportedCacheVersion(0x02))
        ));
    }

    #[test]
    fn cache_ondisk_rejects_truncated_header() {
        assert!(matches!(
            RevocationCache::parse_from_bytes(b""),
            Err(RevocationError::CacheHeaderTruncated(0))
        ));
        assert!(matches!(
            RevocationCache::parse_from_bytes(&[0x00, 0x63, 0x66, 0x63]),
            Err(RevocationError::CacheHeaderTruncated(4))
        ));
    }

    #[test]
    fn cache_ondisk_rejects_wrong_fc_rev_magic() {
        // A `.fcrev` header must not decode as a cache blob.
        let mut bytes = vec![0x00, 0x72, 0x66, 0x63, CACHE_VERSION_1];
        ciborium::ser::into_writer(&canonical_map(vec![]), &mut bytes).unwrap();
        match RevocationCache::parse_from_bytes(&bytes) {
            Err(RevocationError::BadCacheMagic { actual, .. }) => {
                assert_eq!(actual, MAGIC_REV);
            }
            other => panic!("expected BadCacheMagic, got {other:?}"),
        }
    }
}
