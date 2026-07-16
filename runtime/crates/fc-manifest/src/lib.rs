//! FortuneCookie manifest schema (FC-0003).
//!
//! Normative references:
//!
//! * FC-0003 — Manifest Schema (field names, types, cardinalities).
//! * FC-0002 — Artifact Format (canonical CBOR rules; see §Canonical
//!   encoding). Manifests are carried inside the envelope's
//!   `COSE_Sign` payload and must be encoded deterministically so that
//!   the signature and the cookie id are stable.
//!
//! ## Canonical CBOR
//!
//! Manifests are signed, so encoding MUST be deterministic per
//! RFC 8949 §4.2.1. This crate produces:
//!
//! * shortest-form integers,
//! * definite-length arrays / maps / strings,
//! * map keys sorted by the bytewise-lexicographic order of their
//!   canonical CBOR encoding,
//! * no floating-point values.
//!
//! [`ciborium`] provides the shortest-form-integer and definite-length
//! guarantees for owned [`ciborium::Value`]s, but it does **not**
//! reorder map entries. This crate builds every map by pre-sorting the
//! `(key, value)` list, then hands the sorted structure to ciborium.
//!
//! ## Cookie identity
//!
//! The *cookie id* is the SHA-256 digest of the canonical CBOR
//! encoding of the manifest ([`Manifest::cookie_id`]). It is not
//! stored inside the manifest — see FC-0003 §Cookie identity.

#![deny(missing_docs)]

use std::collections::BTreeMap;

use ciborium::value::Integer;
use ciborium::Value as CborValue;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Manifest schema version defined by this crate. Manifests carrying
/// any other version are rejected on parse.
pub const MANIFEST_VERSION: u8 = 1;

/// Length of a component identity (SHA-256 digest), in bytes.
pub const COMPONENT_ID_LEN: usize = 32;

/// Inclusive minimum nonce length per FC-0003 (`bstr .size (8..64)`).
pub const NONCE_MIN_LEN: usize = 8;

/// Inclusive maximum nonce length per FC-0003 (`bstr .size (8..64)`).
pub const NONCE_MAX_LEN: usize = 64;

/// Inclusive minimum component-name length per FC-0003 (`tstr .size (1..64)`).
pub const NAME_MIN_LEN: usize = 1;

/// Inclusive maximum component-name length per FC-0003 (`tstr .size (1..64)`).
pub const NAME_MAX_LEN: usize = 64;

// ─── Types ────────────────────────────────────────────────────────────────

/// A parsed FortuneCookie manifest. The struct's field ordering is a
/// Rust-level convention and has no bearing on the on-wire ordering,
/// which is fixed by canonical CBOR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// Schema version. Version `1` is the only value accepted by this
    /// crate.
    pub version: u8,
    /// Logical issuer identity. Distinct from the COSE signer
    /// identity — see FC-0003 §`issuer`.
    pub issuer: Principal,
    /// Wall-clock issuance time (seconds since the POSIX epoch).
    pub issued: i64,
    /// Optional lower bound on the verification window.
    pub not_before: Option<i64>,
    /// Optional upper bound on the verification window.
    pub expires: Option<i64>,
    /// Optional replay-mitigation nonce (8..=64 bytes when set).
    pub nonce: Option<Vec<u8>>,
    /// Declared components, in the order the issuer wrote them.
    pub components: Vec<ComponentDecl>,
    /// Optional explicit execution graph. When absent, the runtime
    /// falls back to implicit inference from `provides` / `consumes`.
    pub graph: Option<ExecutionGraph>,
    /// Present iff this cookie attenuates a parent (FC-0007).
    pub delegation: Option<DelegationRecord>,
    /// Opaque key-value bag (well-known keys under `fc.*`).
    /// Metadata SHALL NOT influence authorization decisions.
    pub metadata: BTreeMap<String, MetadataValue>,
}

/// Logical issuer identity. See FC-0003 §Principals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    /// `did:web` principal (e.g. `auth.example.com`).
    DidWeb(String),
    /// `did:key` principal.
    DidKey(String),
    /// SPIFFE ID (e.g. `spiffe://example.com/svc`).
    Spiffe(String),
    /// Runtime-specific fallback.
    Opaque(String),
}

/// Which of the five FortuneCookie component roles a `ComponentDecl`
/// exports. See FC-0003 §`components`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentRole {
    /// `fortunecookie:core/verify` — allow / deny / abstain / challenge.
    Verify,
    /// `fortunecookie:core/produce` — attribute emission.
    Produce,
    /// `fortunecookie:authorization/authorizer` — capability grants.
    Authorize,
    /// `fortunecookie:core/explain` — human-readable diagnostics.
    Explain,
    /// `fortunecookie:core/delegate` — emit a delegation descriptor.
    Delegate,
}

/// Where the bytes of a component come from. See FC-0003
/// §component-source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentSource {
    /// Bytes ride in the envelope's component bag (FC-0002).
    Embedded,
    /// OCI registry reference (`oci://…`).
    Oci(String),
    /// HTTPS URL.
    Https(String),
    /// Content-addressable storage identifier resolved by the runtime.
    Cas(String),
}

/// A single component declaration inside a manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentDecl {
    /// SHA-256 digest of the component's binary (FC-0002).
    pub id: [u8; COMPONENT_ID_LEN],
    /// Label for logs and graphs. Must be unique within the manifest;
    /// 1..=64 bytes.
    pub name: String,
    /// The role this component plays in the graph.
    pub role: ComponentRole,
    /// Where the bytes come from.
    pub source: ComponentSource,
    /// Declared capability imports (see FC-0009).
    pub imports: Vec<String>,
    /// Attribute names this component's `produce` yields.
    pub provides: Vec<String>,
    /// Attribute names this component reads.
    pub consumes: Vec<String>,
    /// Per-instantiation configuration (unstructured).
    pub config: BTreeMap<String, ConfigValue>,
}

/// Optional explicit execution graph. See FC-0003 §`graph`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionGraph {
    /// Explicit dependency edges between components.
    pub edges: Vec<GraphEdge>,
    /// Ordered set of verify-component names to poll.
    pub verify: Vec<String>,
    /// Cross-cookie attribute imports (valid iff `delegation` is set).
    pub imports: Vec<AttributeImport>,
}

/// A single dependency edge in the execution graph. Both endpoints are
/// component names that must appear in `components[]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphEdge {
    /// Source component name (producer).
    pub from: String,
    /// Destination component name (consumer).
    pub to: String,
}

/// A cross-cookie attribute import (see FC-0003 §attribute-import and
/// FC-0007 §Cross-cookie attribute imports).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeImport {
    /// Ancestor cookie id (from `delegation.via` or resolvable at runtime).
    pub from: [u8; COMPONENT_ID_LEN],
    /// Attribute name in the ancestor's bag.
    pub key: String,
    /// Optional local rename. Encoded on the wire as the `as` field.
    pub as_local: Option<String>,
}

/// Present when the cookie is a delegate of another cookie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegationRecord {
    /// Cookie id of the immediate parent.
    pub parent: [u8; COMPONENT_ID_LEN],
    /// Ancestry chain, root-first. Empty when the verifier is expected
    /// to reconstruct it by walking parents.
    pub via: Vec<[u8; COMPONENT_ID_LEN]>,
    /// Optional length of the ancestry chain including this cookie.
    pub depth: Option<u64>,
}

/// A CBOR value permitted inside a manifest's `metadata` (or
/// `component.config`) map.
///
/// FC-0002 prohibits floating-point values in the signed payload, so
/// this enum has no `Float` variant. Any float encountered on parse is
/// a hard rejection.
///
/// Nested maps are constrained to text-string keys — this matches
/// FC-0003's `metadata-key = tstr` at the outer level and treats it as
/// the convention at every level. Non-text keys in a nested map are
/// rejected on parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetadataValue {
    /// CBOR null (major type 7, value 22).
    Null,
    /// CBOR boolean.
    Bool(bool),
    /// CBOR integer (positive or negative). Covers the full CBOR range
    /// `[-2^64, 2^64 - 1]`.
    Int(i128),
    /// CBOR byte string.
    Bytes(Vec<u8>),
    /// CBOR text string (UTF-8).
    Text(String),
    /// CBOR array.
    Array(Vec<MetadataValue>),
    /// CBOR map with text-string keys.
    Map(BTreeMap<String, MetadataValue>),
}

/// Configuration values inside `ComponentDecl::config` share the same
/// shape as metadata values (unstructured, no floats).
pub type ConfigValue = MetadataValue;

// ─── Errors ───────────────────────────────────────────────────────────────

/// Errors surfaced while parsing or encoding a manifest.
#[derive(Debug, Error)]
pub enum ManifestError {
    /// The top-level CBOR item was not a map.
    #[error("manifest top-level CBOR item is not a map")]
    TopLevelNotMap,

    /// A required field was missing from the top-level map (or a
    /// nested structured map).
    #[error("missing required field `{0}`")]
    MissingField(&'static str),

    /// A structured map (top-level manifest, component decl, graph,
    /// etc.) carried a key this crate does not know about. Producers
    /// SHALL emit only fields defined in FC-0003.
    #[error("unknown field `{0}` in `{1}`")]
    UnknownField(String, &'static str),

    /// The manifest declared a schema version other than [`MANIFEST_VERSION`].
    #[error("unsupported manifest version {0}, expected {MANIFEST_VERSION}")]
    UnsupportedManifestVersion(i128),

    /// A field had the wrong CBOR type.
    #[error("field `{field}` has wrong CBOR type ({reason})")]
    BadType {
        /// Field name (dotted path from the manifest root).
        field: &'static str,
        /// Human-readable description of the mismatch.
        reason: &'static str,
    },

    /// A floating-point value appeared somewhere in the manifest.
    /// FC-0002 prohibits floats in the signed payload.
    #[error("float value encountered — FC-0002 prohibits floats in the manifest")]
    FloatEncountered,

    /// A CBOR tagged item appeared where none was expected. The
    /// manifest schema does not use any tags itself.
    #[error("unexpected CBOR tag {0}")]
    UnexpectedTag(u64),

    /// A CBOR `undefined` value (major type 7, value 23) appeared.
    #[error("CBOR undefined encountered — not a valid manifest value")]
    UndefinedEncountered,

    /// A component identity was not exactly [`COMPONENT_ID_LEN`] bytes.
    #[error("component id must be {COMPONENT_ID_LEN} bytes, got {0}")]
    BadComponentIdLen(usize),

    /// The nonce was outside the CDDL-declared size range.
    #[error(
        "nonce length {0} out of range [{NONCE_MIN_LEN}, {NONCE_MAX_LEN}]"
    )]
    NonceOutOfRange(usize),

    /// A component name was empty or exceeded [`NAME_MAX_LEN`] bytes.
    #[error("component name length {0} out of range [{NAME_MIN_LEN}, {NAME_MAX_LEN}]")]
    NameOutOfRange(usize),

    /// Two components shared the same name.
    #[error("duplicate component name `{0}`")]
    DuplicateComponentName(String),

    /// A principal `type` string was not one of the four known values.
    #[error("unknown principal type `{0}`")]
    UnknownPrincipalType(String),

    /// A component `role` string was not one of the five known values.
    #[error("unknown component role `{0}`")]
    UnknownComponentRole(String),

    /// A component `source` scheme was not one of the four known values.
    #[error("unknown component source scheme `{0}`")]
    UnknownComponentSourceScheme(String),

    /// A map key was not a text string where one was required.
    #[error("map key was not a text string in `{0}`")]
    NonTextKey(&'static str),

    /// A field-level integer was outside the type's range.
    #[error("integer for `{field}` is out of range: {value}")]
    IntegerOutOfRange {
        /// Field name.
        field: &'static str,
        /// The offending value as i128.
        value: i128,
    },

    /// A CBOR-level decode error propagated from [`ciborium`].
    #[error("CBOR decode: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),

    /// A CBOR-level encode error propagated from [`ciborium`].
    #[error("CBOR encode: {0}")]
    CborEncode(#[from] ciborium::ser::Error<std::io::Error>),

    /// Trailing bytes past the end of the CBOR manifest item.
    #[error("trailing bytes past manifest ({0} bytes)")]
    TrailingBytes(usize),

    /// The input CBOR encoding was not canonical per FC-0002 §Canonical
    /// encoding. The manifest decoded successfully but its bytes differ
    /// from the canonical re-encoding.
    ///
    /// Emitted only by [`Manifest::parse_canonical`]. The lenient
    /// [`Manifest::parse`] accepts any valid CBOR encoding of the schema.
    #[error("manifest bytes are not canonical CBOR (would re-encode to a different byte string)")]
    NotCanonical,
}

// ─── Public API ───────────────────────────────────────────────────────────

impl Manifest {
    /// Parse a manifest from a CBOR-encoded byte string. **Lenient** —
    /// accepts any valid CBOR encoding of the schema and does *not*
    /// enforce canonical form on the input.
    ///
    /// # Do not use in signed contexts
    ///
    /// FC-0002 signatures cover the exact canonical bytes. A lenient
    /// parser here would let non-canonical bytes decode to the same
    /// logical manifest, whose canonical re-encoding a naïve verifier
    /// might then use as the signed payload — accepting an artifact
    /// whose on-wire bytes were never actually signed.
    ///
    /// For anything downstream of `fc-signature`, or anywhere a
    /// signature is being checked, use [`Manifest::parse_canonical`]
    /// instead. `parse` is intended for diagnostic tools (`fc inspect`,
    /// unit-test fixtures) where the input is trusted to be schema-
    /// valid but may have been re-encoded en route.
    ///
    /// Rejections `parse` still enforces:
    ///
    /// * unknown top-level (and nested structured) fields,
    /// * floating-point values,
    /// * CBOR tags and `undefined`,
    /// * component ids that are not exactly 32 bytes,
    /// * nonce lengths outside `[8, 64]`,
    /// * unknown principal / role / source scheme discriminators,
    /// * trailing bytes past the top-level CBOR item.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
    /// let bytes = Manifest {
    ///     version: MANIFEST_VERSION,
    ///     issuer: Principal::DidWeb("auth.example.com".into()),
    ///     issued: 1_789_430_400,
    ///     not_before: None,
    ///     expires: None,
    ///     nonce: None,
    ///     components: vec![],
    ///     graph: None,
    ///     delegation: None,
    ///     metadata: Default::default(),
    /// }.write().unwrap();
    /// let round = Manifest::parse(&bytes).unwrap();
    /// assert_eq!(round.issued, 1_789_430_400);
    /// ```
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let mut cursor = std::io::Cursor::new(bytes);
        let value: CborValue = ciborium::de::from_reader(&mut cursor)?;
        let consumed = cursor.position() as usize;
        if consumed < bytes.len() {
            return Err(ManifestError::TrailingBytes(bytes.len() - consumed));
        }
        decode_manifest(value)
    }

    /// Strict variant of [`Manifest::parse`] that rejects non-canonical
    /// CBOR encodings.
    ///
    /// Implemented as parse-then-re-encode-then-byte-compare: the
    /// manifest is decoded leniently, the canonical form is produced by
    /// [`Manifest::write`], and its bytes are compared against `bytes`.
    /// Any encoding-level deviation (indefinite lengths, non-shortest
    /// integers, out-of-order map keys, extended-length small values,
    /// tagged wrappers) causes a [`ManifestError::NotCanonical`] return.
    ///
    /// This is the correct parser for anywhere a signature is being
    /// verified: FC-0002 signatures cover the exact bytes on the wire,
    /// and accepting non-canonical inputs would let an attacker present
    /// bytes that were never signed while still passing a naïve
    /// canonical-form signature check.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_manifest::{Manifest, ManifestError, Principal, MANIFEST_VERSION};
    ///
    /// let m = Manifest {
    ///     version: MANIFEST_VERSION,
    ///     issuer: Principal::DidWeb("auth.example.com".into()),
    ///     issued: 1_789_430_400,
    ///     not_before: None,
    ///     expires: None,
    ///     nonce: None,
    ///     components: vec![],
    ///     graph: None,
    ///     delegation: None,
    ///     metadata: Default::default(),
    /// };
    /// let canonical = m.write().unwrap();
    /// assert!(Manifest::parse_canonical(&canonical).is_ok());
    /// ```
    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, ManifestError> {
        let manifest = Self::parse(bytes)?;
        let canonical = manifest.write()?;
        if canonical.as_slice() != bytes {
            return Err(ManifestError::NotCanonical);
        }
        Ok(manifest)
    }

    /// Emit the canonical CBOR encoding of the manifest.
    ///
    /// The output is deterministic: two callers who construct
    /// structurally-equal `Manifest` values produce byte-identical
    /// output, regardless of `BTreeMap` iteration quirks (there are
    /// none, but every intermediate CBOR map is also sorted).
    pub fn write(&self) -> Result<Vec<u8>, ManifestError> {
        let value = self.to_cbor()?;
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf)?;
        Ok(buf)
    }

    /// Compute the *cookie id* — the SHA-256 digest of the canonical
    /// CBOR encoding of the manifest.
    ///
    /// This is a pure function: the same logical manifest always
    /// yields the same 32-byte identity.
    ///
    /// # Panics
    ///
    /// Panics if the manifest cannot be encoded (invalid version,
    /// out-of-range nonce, etc.). Call [`Manifest::write`] first if
    /// you need to surface those errors.
    pub fn cookie_id(&self) -> [u8; 32] {
        let bytes = self
            .write()
            .expect("well-formed manifest encodes to canonical CBOR");
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        hasher.finalize().into()
    }
}

// ─── Encoding ─────────────────────────────────────────────────────────────

impl Manifest {
    fn to_cbor(&self) -> Result<CborValue, ManifestError> {
        if self.version != MANIFEST_VERSION {
            return Err(ManifestError::UnsupportedManifestVersion(
                self.version as i128,
            ));
        }
        if let Some(nonce) = &self.nonce {
            if !(NONCE_MIN_LEN..=NONCE_MAX_LEN).contains(&nonce.len()) {
                return Err(ManifestError::NonceOutOfRange(nonce.len()));
            }
        }

        let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
        entries.push((text("version"), int(self.version as i128)));
        entries.push((text("issuer"), principal_to_cbor(&self.issuer)));
        entries.push((text("issued"), int(self.issued as i128)));
        if let Some(nb) = self.not_before {
            entries.push((text("not-before"), int(nb as i128)));
        }
        if let Some(exp) = self.expires {
            entries.push((text("expires"), int(exp as i128)));
        }
        if let Some(nonce) = &self.nonce {
            entries.push((text("nonce"), CborValue::Bytes(nonce.clone())));
        }

        let mut seen_names: BTreeMap<&str, ()> = BTreeMap::new();
        let mut component_items: Vec<CborValue> = Vec::with_capacity(self.components.len());
        for comp in &self.components {
            if !(NAME_MIN_LEN..=NAME_MAX_LEN).contains(&comp.name.len()) {
                return Err(ManifestError::NameOutOfRange(comp.name.len()));
            }
            if seen_names.insert(comp.name.as_str(), ()).is_some() {
                return Err(ManifestError::DuplicateComponentName(comp.name.clone()));
            }
            component_items.push(component_to_cbor(comp)?);
        }
        entries.push((text("components"), CborValue::Array(component_items)));

        if let Some(graph) = &self.graph {
            entries.push((text("graph"), graph_to_cbor(graph)?));
        }
        if let Some(deleg) = &self.delegation {
            entries.push((text("delegation"), delegation_to_cbor(deleg)));
        }
        if !self.metadata.is_empty() {
            entries.push((text("metadata"), metadata_map_to_cbor(&self.metadata)?));
        }

        Ok(sort_map(entries))
    }
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.to_string())
}

fn int(n: i128) -> CborValue {
    CborValue::Integer(Integer::try_from(n).expect("i128 within CBOR integer range"))
}

fn bytes(b: &[u8]) -> CborValue {
    CborValue::Bytes(b.to_vec())
}

/// Sort `(key, value)` entries by the bytewise-lexicographic order of
/// each key's canonical CBOR encoding, per FC-0002 §Canonical
/// encoding.
///
/// Ciborium always produces shortest-form / definite-length encodings
/// for `Value`s it owns, so encoding the key twice (once for sorting,
/// once for the actual output) yields the same bytes.
fn sort_map(entries: Vec<(CborValue, CborValue)>) -> CborValue {
    let mut with_bytes: Vec<(Vec<u8>, CborValue, CborValue)> = entries
        .into_iter()
        .map(|(k, v)| {
            let mut buf = Vec::new();
            ciborium::ser::into_writer(&k, &mut buf).expect("encode CBOR key");
            (buf, k, v)
        })
        .collect();
    with_bytes.sort_by(|a, b| a.0.cmp(&b.0));
    CborValue::Map(with_bytes.into_iter().map(|(_, k, v)| (k, v)).collect())
}

fn principal_to_cbor(p: &Principal) -> CborValue {
    let (t, v) = match p {
        Principal::DidWeb(s) => ("did:web", s.as_str()),
        Principal::DidKey(s) => ("did:key", s.as_str()),
        Principal::Spiffe(s) => ("spiffe", s.as_str()),
        Principal::Opaque(s) => ("opaque", s.as_str()),
    };
    sort_map(vec![
        (text("type"), text(t)),
        (text("value"), text(v)),
    ])
}

fn component_role_to_str(r: ComponentRole) -> &'static str {
    match r {
        ComponentRole::Verify => "verify",
        ComponentRole::Produce => "produce",
        ComponentRole::Authorize => "authorize",
        ComponentRole::Explain => "explain",
        ComponentRole::Delegate => "delegate",
    }
}

fn component_source_to_cbor(s: &ComponentSource) -> CborValue {
    match s {
        ComponentSource::Embedded => text("embedded"),
        ComponentSource::Oci(v) => sort_map(vec![
            (text("scheme"), text("oci")),
            (text("value"), text(v)),
        ]),
        ComponentSource::Https(v) => sort_map(vec![
            (text("scheme"), text("https")),
            (text("value"), text(v)),
        ]),
        ComponentSource::Cas(v) => sort_map(vec![
            (text("scheme"), text("cas")),
            (text("value"), text(v)),
        ]),
    }
}

fn component_to_cbor(c: &ComponentDecl) -> Result<CborValue, ManifestError> {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
    entries.push((text("id"), bytes(&c.id)));
    entries.push((text("name"), text(&c.name)));
    entries.push((text("role"), text(component_role_to_str(c.role))));
    entries.push((text("source"), component_source_to_cbor(&c.source)));
    if !c.imports.is_empty() {
        entries.push((
            text("imports"),
            CborValue::Array(c.imports.iter().map(|s| text(s)).collect()),
        ));
    }
    if !c.provides.is_empty() {
        entries.push((
            text("provides"),
            CborValue::Array(c.provides.iter().map(|s| text(s)).collect()),
        ));
    }
    if !c.consumes.is_empty() {
        entries.push((
            text("consumes"),
            CborValue::Array(c.consumes.iter().map(|s| text(s)).collect()),
        ));
    }
    if !c.config.is_empty() {
        entries.push((text("config"), metadata_map_to_cbor(&c.config)?));
    }
    Ok(sort_map(entries))
}

fn graph_to_cbor(g: &ExecutionGraph) -> Result<CborValue, ManifestError> {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
    if !g.edges.is_empty() {
        entries.push((
            text("edges"),
            CborValue::Array(g.edges.iter().map(graph_edge_to_cbor).collect()),
        ));
    }
    if !g.verify.is_empty() {
        entries.push((
            text("verify"),
            CborValue::Array(g.verify.iter().map(|s| text(s)).collect()),
        ));
    }
    if !g.imports.is_empty() {
        entries.push((
            text("imports"),
            CborValue::Array(g.imports.iter().map(attribute_import_to_cbor).collect()),
        ));
    }
    Ok(sort_map(entries))
}

fn graph_edge_to_cbor(e: &GraphEdge) -> CborValue {
    sort_map(vec![
        (text("from"), text(&e.from)),
        (text("to"), text(&e.to)),
    ])
}

fn attribute_import_to_cbor(a: &AttributeImport) -> CborValue {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
    entries.push((text("from"), bytes(&a.from)));
    entries.push((text("key"), text(&a.key)));
    if let Some(local) = &a.as_local {
        entries.push((text("as"), text(local)));
    }
    sort_map(entries)
}

fn delegation_to_cbor(d: &DelegationRecord) -> CborValue {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
    entries.push((text("parent"), bytes(&d.parent)));
    if !d.via.is_empty() {
        entries.push((
            text("via"),
            CborValue::Array(d.via.iter().map(|id| bytes(id)).collect()),
        ));
    }
    if let Some(depth) = d.depth {
        entries.push((text("depth"), int(depth as i128)));
    }
    sort_map(entries)
}

fn metadata_map_to_cbor(
    m: &BTreeMap<String, MetadataValue>,
) -> Result<CborValue, ManifestError> {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::with_capacity(m.len());
    for (k, v) in m {
        entries.push((text(k), metadata_value_to_cbor(v)?));
    }
    Ok(sort_map(entries))
}

fn metadata_value_to_cbor(v: &MetadataValue) -> Result<CborValue, ManifestError> {
    Ok(match v {
        MetadataValue::Null => CborValue::Null,
        MetadataValue::Bool(b) => CborValue::Bool(*b),
        MetadataValue::Int(n) => int(*n),
        MetadataValue::Bytes(b) => CborValue::Bytes(b.clone()),
        MetadataValue::Text(t) => CborValue::Text(t.clone()),
        MetadataValue::Array(items) => CborValue::Array(
            items
                .iter()
                .map(metadata_value_to_cbor)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        MetadataValue::Map(m) => metadata_map_to_cbor(m)?,
    })
}

// ─── Decoding ─────────────────────────────────────────────────────────────

fn decode_manifest(value: CborValue) -> Result<Manifest, ManifestError> {
    let entries = expect_map(value, "<manifest>")?;

    let mut version: Option<u8> = None;
    let mut issuer: Option<Principal> = None;
    let mut issued: Option<i64> = None;
    let mut not_before: Option<i64> = None;
    let mut expires: Option<i64> = None;
    let mut nonce: Option<Vec<u8>> = None;
    let mut components: Option<Vec<ComponentDecl>> = None;
    let mut graph: Option<ExecutionGraph> = None;
    let mut delegation: Option<DelegationRecord> = None;
    let mut metadata: BTreeMap<String, MetadataValue> = BTreeMap::new();

    for (k, v) in entries {
        let key = expect_text_key(k, "<manifest>")?;
        match key.as_str() {
            "version" => {
                let n = expect_i128(v, "version")?;
                if n != MANIFEST_VERSION as i128 {
                    return Err(ManifestError::UnsupportedManifestVersion(n));
                }
                version = Some(MANIFEST_VERSION);
            }
            "issuer" => issuer = Some(decode_principal(v)?),
            "issued" => issued = Some(expect_i64(v, "issued")?),
            "not-before" => not_before = Some(expect_i64(v, "not-before")?),
            "expires" => expires = Some(expect_i64(v, "expires")?),
            "nonce" => {
                let b = expect_bytes(v, "nonce")?;
                if !(NONCE_MIN_LEN..=NONCE_MAX_LEN).contains(&b.len()) {
                    return Err(ManifestError::NonceOutOfRange(b.len()));
                }
                nonce = Some(b);
            }
            "components" => {
                let arr = expect_array(v, "components")?;
                let mut decoded = Vec::with_capacity(arr.len());
                let mut seen: BTreeMap<String, ()> = BTreeMap::new();
                for c in arr {
                    let comp = decode_component(c)?;
                    if seen.insert(comp.name.clone(), ()).is_some() {
                        return Err(ManifestError::DuplicateComponentName(comp.name));
                    }
                    decoded.push(comp);
                }
                components = Some(decoded);
            }
            "graph" => graph = Some(decode_graph(v)?),
            "delegation" => delegation = Some(decode_delegation(v)?),
            "metadata" => metadata = decode_metadata_map(v)?,
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "<manifest>",
                ))
            }
        }
    }

    Ok(Manifest {
        version: version.ok_or(ManifestError::MissingField("version"))?,
        issuer: issuer.ok_or(ManifestError::MissingField("issuer"))?,
        issued: issued.ok_or(ManifestError::MissingField("issued"))?,
        not_before,
        expires,
        nonce,
        components: components.ok_or(ManifestError::MissingField("components"))?,
        graph,
        delegation,
        metadata,
    })
}

fn decode_principal(v: CborValue) -> Result<Principal, ManifestError> {
    let entries = expect_map(v, "issuer")?;
    let mut ty: Option<String> = None;
    let mut val: Option<String> = None;
    for (k, v) in entries {
        let key = expect_text_key(k, "issuer")?;
        match key.as_str() {
            "type" => ty = Some(expect_text(v, "issuer.type")?),
            "value" => val = Some(expect_text(v, "issuer.value")?),
            other => return Err(ManifestError::UnknownField(other.to_string(), "issuer")),
        }
    }
    let ty = ty.ok_or(ManifestError::MissingField("issuer.type"))?;
    let val = val.ok_or(ManifestError::MissingField("issuer.value"))?;
    Ok(match ty.as_str() {
        "did:web" => Principal::DidWeb(val),
        "did:key" => Principal::DidKey(val),
        "spiffe" => Principal::Spiffe(val),
        "opaque" => Principal::Opaque(val),
        other => return Err(ManifestError::UnknownPrincipalType(other.to_string())),
    })
}

fn decode_component(v: CborValue) -> Result<ComponentDecl, ManifestError> {
    let entries = expect_map(v, "components[]")?;
    let mut id: Option<[u8; COMPONENT_ID_LEN]> = None;
    let mut name: Option<String> = None;
    let mut role: Option<ComponentRole> = None;
    let mut source: Option<ComponentSource> = None;
    let mut imports: Vec<String> = Vec::new();
    let mut provides: Vec<String> = Vec::new();
    let mut consumes: Vec<String> = Vec::new();
    let mut config: BTreeMap<String, ConfigValue> = BTreeMap::new();

    for (k, v) in entries {
        let key = expect_text_key(k, "components[]")?;
        match key.as_str() {
            "id" => id = Some(decode_component_id(v, "components[].id")?),
            "name" => {
                let n = expect_text(v, "components[].name")?;
                if !(NAME_MIN_LEN..=NAME_MAX_LEN).contains(&n.len()) {
                    return Err(ManifestError::NameOutOfRange(n.len()));
                }
                name = Some(n);
            }
            "role" => {
                let s = expect_text(v, "components[].role")?;
                role = Some(match s.as_str() {
                    "verify" => ComponentRole::Verify,
                    "produce" => ComponentRole::Produce,
                    "authorize" => ComponentRole::Authorize,
                    "explain" => ComponentRole::Explain,
                    "delegate" => ComponentRole::Delegate,
                    other => {
                        return Err(ManifestError::UnknownComponentRole(other.to_string()))
                    }
                });
            }
            "source" => source = Some(decode_component_source(v)?),
            "imports" => imports = decode_string_array(v, "components[].imports")?,
            "provides" => provides = decode_string_array(v, "components[].provides")?,
            "consumes" => consumes = decode_string_array(v, "components[].consumes")?,
            "config" => config = decode_metadata_map(v)?,
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "components[]",
                ))
            }
        }
    }

    Ok(ComponentDecl {
        id: id.ok_or(ManifestError::MissingField("components[].id"))?,
        name: name.ok_or(ManifestError::MissingField("components[].name"))?,
        role: role.ok_or(ManifestError::MissingField("components[].role"))?,
        source: source.ok_or(ManifestError::MissingField("components[].source"))?,
        imports,
        provides,
        consumes,
        config,
    })
}

fn decode_component_source(v: CborValue) -> Result<ComponentSource, ManifestError> {
    match v {
        CborValue::Text(s) => match s.as_str() {
            "embedded" => Ok(ComponentSource::Embedded),
            other => Err(ManifestError::UnknownComponentSourceScheme(other.to_string())),
        },
        CborValue::Map(entries) => {
            let mut scheme: Option<String> = None;
            let mut value: Option<String> = None;
            for (k, v) in entries {
                let key = expect_text_key(k, "components[].source")?;
                match key.as_str() {
                    "scheme" => {
                        scheme = Some(expect_text(v, "components[].source.scheme")?)
                    }
                    "value" => value = Some(expect_text(v, "components[].source.value")?),
                    other => {
                        return Err(ManifestError::UnknownField(
                            other.to_string(),
                            "components[].source",
                        ))
                    }
                }
            }
            let scheme = scheme
                .ok_or(ManifestError::MissingField("components[].source.scheme"))?;
            let value = value
                .ok_or(ManifestError::MissingField("components[].source.value"))?;
            match scheme.as_str() {
                "oci" => Ok(ComponentSource::Oci(value)),
                "https" => Ok(ComponentSource::Https(value)),
                "cas" => Ok(ComponentSource::Cas(value)),
                other => Err(ManifestError::UnknownComponentSourceScheme(
                    other.to_string(),
                )),
            }
        }
        v => Err(unexpected_type(v, "components[].source", "text or map")),
    }
}

fn decode_graph(v: CborValue) -> Result<ExecutionGraph, ManifestError> {
    let entries = expect_map(v, "graph")?;
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut verify: Vec<String> = Vec::new();
    let mut imports: Vec<AttributeImport> = Vec::new();
    for (k, v) in entries {
        let key = expect_text_key(k, "graph")?;
        match key.as_str() {
            "edges" => {
                let arr = expect_array(v, "graph.edges")?;
                edges = arr
                    .into_iter()
                    .map(decode_graph_edge)
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "verify" => verify = decode_string_array(v, "graph.verify")?,
            "imports" => {
                let arr = expect_array(v, "graph.imports")?;
                imports = arr
                    .into_iter()
                    .map(decode_attribute_import)
                    .collect::<Result<Vec<_>, _>>()?;
            }
            other => return Err(ManifestError::UnknownField(other.to_string(), "graph")),
        }
    }
    Ok(ExecutionGraph {
        edges,
        verify,
        imports,
    })
}

fn decode_graph_edge(v: CborValue) -> Result<GraphEdge, ManifestError> {
    let entries = expect_map(v, "graph.edges[]")?;
    let mut from: Option<String> = None;
    let mut to: Option<String> = None;
    for (k, v) in entries {
        let key = expect_text_key(k, "graph.edges[]")?;
        match key.as_str() {
            "from" => from = Some(expect_text(v, "graph.edges[].from")?),
            "to" => to = Some(expect_text(v, "graph.edges[].to")?),
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "graph.edges[]",
                ))
            }
        }
    }
    Ok(GraphEdge {
        from: from.ok_or(ManifestError::MissingField("graph.edges[].from"))?,
        to: to.ok_or(ManifestError::MissingField("graph.edges[].to"))?,
    })
}

fn decode_attribute_import(v: CborValue) -> Result<AttributeImport, ManifestError> {
    let entries = expect_map(v, "graph.imports[]")?;
    let mut from: Option<[u8; COMPONENT_ID_LEN]> = None;
    let mut key_name: Option<String> = None;
    let mut as_local: Option<String> = None;
    for (k, v) in entries {
        let key = expect_text_key(k, "graph.imports[]")?;
        match key.as_str() {
            "from" => from = Some(decode_component_id(v, "graph.imports[].from")?),
            "key" => key_name = Some(expect_text(v, "graph.imports[].key")?),
            "as" => as_local = Some(expect_text(v, "graph.imports[].as")?),
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "graph.imports[]",
                ))
            }
        }
    }
    Ok(AttributeImport {
        from: from.ok_or(ManifestError::MissingField("graph.imports[].from"))?,
        key: key_name.ok_or(ManifestError::MissingField("graph.imports[].key"))?,
        as_local,
    })
}

fn decode_delegation(v: CborValue) -> Result<DelegationRecord, ManifestError> {
    let entries = expect_map(v, "delegation")?;
    let mut parent: Option<[u8; COMPONENT_ID_LEN]> = None;
    let mut via: Vec<[u8; COMPONENT_ID_LEN]> = Vec::new();
    let mut depth: Option<u64> = None;
    for (k, v) in entries {
        let key = expect_text_key(k, "delegation")?;
        match key.as_str() {
            "parent" => parent = Some(decode_component_id(v, "delegation.parent")?),
            "via" => {
                let arr = expect_array(v, "delegation.via")?;
                via = arr
                    .into_iter()
                    .map(|item| decode_component_id(item, "delegation.via[]"))
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "depth" => {
                let n = expect_i128(v, "delegation.depth")?;
                if !(0..=(u64::MAX as i128)).contains(&n) {
                    return Err(ManifestError::IntegerOutOfRange {
                        field: "delegation.depth",
                        value: n,
                    });
                }
                depth = Some(n as u64);
            }
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "delegation",
                ))
            }
        }
    }
    Ok(DelegationRecord {
        parent: parent.ok_or(ManifestError::MissingField("delegation.parent"))?,
        via,
        depth,
    })
}

fn decode_component_id(v: CborValue, field: &'static str) -> Result<[u8; COMPONENT_ID_LEN], ManifestError> {
    let raw = expect_bytes(v, field)?;
    if raw.len() != COMPONENT_ID_LEN {
        return Err(ManifestError::BadComponentIdLen(raw.len()));
    }
    let mut out = [0u8; COMPONENT_ID_LEN];
    out.copy_from_slice(&raw);
    Ok(out)
}

fn decode_metadata_map(
    v: CborValue,
) -> Result<BTreeMap<String, MetadataValue>, ManifestError> {
    let entries = expect_map(v, "metadata")?;
    let mut out = BTreeMap::new();
    for (k, v) in entries {
        let key = expect_text_key(k, "metadata")?;
        if out.insert(key.clone(), decode_metadata_value(v)?).is_some() {
            // A canonical map has unique keys; if the input violates
            // that, treat it as a schema violation.
            return Err(ManifestError::UnknownField(key, "metadata"));
        }
    }
    Ok(out)
}

fn decode_metadata_value(v: CborValue) -> Result<MetadataValue, ManifestError> {
    Ok(match v {
        CborValue::Null => MetadataValue::Null,
        CborValue::Bool(b) => MetadataValue::Bool(b),
        CborValue::Integer(n) => MetadataValue::Int(n.into()),
        CborValue::Bytes(b) => MetadataValue::Bytes(b),
        CborValue::Text(t) => MetadataValue::Text(t),
        CborValue::Array(items) => MetadataValue::Array(
            items
                .into_iter()
                .map(decode_metadata_value)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        CborValue::Map(entries) => {
            let mut inner = BTreeMap::new();
            for (k, v) in entries {
                let key = expect_text_key(k, "metadata[..]")?;
                if inner.insert(key.clone(), decode_metadata_value(v)?).is_some() {
                    return Err(ManifestError::UnknownField(key, "metadata[..]"));
                }
            }
            MetadataValue::Map(inner)
        }
        CborValue::Float(_) => return Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => return Err(ManifestError::UnexpectedTag(t)),
        // ciborium's Value enum is non-exhaustive; fall through to a
        // conservative rejection for any variant we don't recognise
        // (e.g. a future `Undefined`).
        other => {
            return Err(unexpected_type(other, "metadata", "manifest-permitted value"))
        }
    })
}

fn decode_string_array(v: CborValue, field: &'static str) -> Result<Vec<String>, ManifestError> {
    let arr = expect_array(v, field)?;
    arr.into_iter().map(|v| expect_text(v, field)).collect()
}

// ─── Value extraction helpers ─────────────────────────────────────────────

fn expect_map(
    v: CborValue,
    field: &'static str,
) -> Result<Vec<(CborValue, CborValue)>, ManifestError> {
    match v {
        CborValue::Map(entries) => Ok(entries),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        other => {
            if field == "<manifest>" {
                Err(ManifestError::TopLevelNotMap)
            } else {
                Err(unexpected_type(other, field, "map"))
            }
        }
    }
}

fn expect_array(v: CborValue, field: &'static str) -> Result<Vec<CborValue>, ManifestError> {
    match v {
        CborValue::Array(items) => Ok(items),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        other => Err(unexpected_type(other, field, "array")),
    }
}

fn expect_text(v: CborValue, field: &'static str) -> Result<String, ManifestError> {
    match v {
        CborValue::Text(s) => Ok(s),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        other => Err(unexpected_type(other, field, "text string")),
    }
}

fn expect_bytes(v: CborValue, field: &'static str) -> Result<Vec<u8>, ManifestError> {
    match v {
        CborValue::Bytes(b) => Ok(b),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        other => Err(unexpected_type(other, field, "byte string")),
    }
}

fn expect_i128(v: CborValue, field: &'static str) -> Result<i128, ManifestError> {
    match v {
        CborValue::Integer(n) => Ok(n.into()),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        other => Err(unexpected_type(other, field, "integer")),
    }
}

fn expect_i64(v: CborValue, field: &'static str) -> Result<i64, ManifestError> {
    let n = expect_i128(v, field)?;
    if !(i64::MIN as i128..=i64::MAX as i128).contains(&n) {
        return Err(ManifestError::IntegerOutOfRange { field, value: n });
    }
    Ok(n as i64)
}

fn expect_text_key(v: CborValue, field: &'static str) -> Result<String, ManifestError> {
    match v {
        CborValue::Text(s) => Ok(s),
        CborValue::Float(_) => Err(ManifestError::FloatEncountered),
        CborValue::Tag(t, _) => Err(ManifestError::UnexpectedTag(t)),
        _ => Err(ManifestError::NonTextKey(field)),
    }
}

fn unexpected_type(v: CborValue, field: &'static str, expected: &'static str) -> ManifestError {
    // Categorise the mismatch. `reason` is `&'static str` in the
    // error, so map broadly rather than embedding the offending
    // value.
    let _ = v;
    ManifestError::BadType {
        field,
        reason: expected,
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_id(seed: u8) -> [u8; 32] {
        let mut out = [seed; 32];
        // salt some variability so different seeds have visibly
        // different hex representations.
        for (i, b) in out.iter_mut().enumerate() {
            *b = b.wrapping_add(i as u8);
        }
        out
    }

    fn minimal_manifest() -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::DidWeb("auth.example.com".into()),
            issued: 1_789_430_400,
            not_before: None,
            expires: Some(1_789_516_800),
            nonce: None,
            components: vec![ComponentDecl {
                id: dummy_id(1),
                name: "business-hours".into(),
                role: ComponentRole::Verify,
                source: ComponentSource::Embedded,
                imports: vec!["clock".into()],
                provides: vec![],
                consumes: vec![],
                config: BTreeMap::new(),
            }],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
        }
    }

    #[test]
    fn constants_pin_normative_values() {
        assert_eq!(MANIFEST_VERSION, 1);
        assert_eq!(COMPONENT_ID_LEN, 32);
        assert_eq!(NONCE_MIN_LEN, 8);
        assert_eq!(NONCE_MAX_LEN, 64);
        assert_eq!(NAME_MIN_LEN, 1);
        assert_eq!(NAME_MAX_LEN, 64);
    }

    #[test]
    fn minimal_roundtrip() {
        let m = minimal_manifest();
        let bytes = m.write().expect("encode");
        let round = Manifest::parse(&bytes).expect("decode");
        assert_eq!(m, round);
        // cookie_id is stable across two independent encodings.
        assert_eq!(m.cookie_id(), round.cookie_id());
    }

    #[test]
    fn cookie_id_is_a_pure_function() {
        let m1 = minimal_manifest();
        let m2 = minimal_manifest();
        let id1 = m1.cookie_id();
        let id2 = m2.cookie_id();
        assert_eq!(id1, id2, "same logical manifest -> same id");
        // Sanity: the id is not all zeros.
        assert_ne!(id1, [0u8; 32]);
        // Re-encoding is byte-identical.
        assert_eq!(m1.write().unwrap(), m2.write().unwrap());
    }

    #[test]
    fn parse_canonical_accepts_canonical_bytes() {
        let m = minimal_manifest();
        let bytes = m.write().expect("encode");
        let round = Manifest::parse_canonical(&bytes).expect("strict decode");
        assert_eq!(m, round);
    }

    #[test]
    fn parse_canonical_rejects_reordered_top_level_map() {
        // Encode canonically, decode to a raw ciborium::Value, reverse
        // the top-level map order, and re-encode. This produces bytes
        // that (a) decode to the same logical manifest under lenient
        // rules but (b) differ from the canonical form because the
        // top-level map keys are no longer in canonical-sort order.
        let canonical = minimal_manifest().write().unwrap();
        let mut cursor = std::io::Cursor::new(&canonical[..]);
        let value: ciborium::Value = ciborium::de::from_reader(&mut cursor).unwrap();

        let reordered = match value {
            ciborium::Value::Map(mut entries) => {
                entries.reverse();
                ciborium::Value::Map(entries)
            }
            other => panic!("expected top-level map, got {other:?}"),
        };
        let mut noncanonical = Vec::new();
        ciborium::ser::into_writer(&reordered, &mut noncanonical).unwrap();

        // Sanity: it really is different bytes.
        assert_ne!(canonical, noncanonical);

        // Lenient parse still accepts.
        assert!(Manifest::parse(&noncanonical).is_ok());

        // Strict parse rejects with NotCanonical.
        assert!(matches!(
            Manifest::parse_canonical(&noncanonical),
            Err(ManifestError::NotCanonical)
        ));
    }

    #[test]
    fn parse_canonical_surfaces_schema_errors_before_canonical_check() {
        // A byte string that isn't valid CBOR at all should surface as
        // a CborDecode / schema error, not NotCanonical. This confirms
        // parse_canonical is a strict extension of parse, not a
        // replacement.
        let garbage = b"\xff\xff\xff"; // reserved / illegal CBOR
        match Manifest::parse_canonical(garbage) {
            Err(ManifestError::NotCanonical) => panic!("should not reach the canonical check"),
            Err(_) => {} // any other error is fine
            Ok(_) => panic!("garbage should not parse"),
        }
    }

    #[test]
    fn cookie_id_changes_when_content_changes() {
        let mut a = minimal_manifest();
        let mut b = minimal_manifest();
        b.issued = a.issued + 1;
        assert_ne!(a.cookie_id(), b.cookie_id());

        a.metadata.insert(
            "fc.audience".into(),
            MetadataValue::Text("internal-docs".into()),
        );
        let with_metadata = a.cookie_id();
        a.metadata.clear();
        let without_metadata = a.cookie_id();
        assert_ne!(with_metadata, without_metadata);
    }

    #[test]
    fn complex_roundtrip_with_delegation_and_graph() {
        let mut config = BTreeMap::new();
        config.insert(
            "tz".into(),
            MetadataValue::Text("America/Los_Angeles".into()),
        );
        config.insert("open".into(), MetadataValue::Text("09:00".into()));
        config.insert("close".into(), MetadataValue::Text("17:00".into()));

        let mut nested = BTreeMap::new();
        nested.insert("count".into(), MetadataValue::Int(-3));
        nested.insert(
            "flags".into(),
            MetadataValue::Array(vec![
                MetadataValue::Bool(true),
                MetadataValue::Bool(false),
                MetadataValue::Null,
            ]),
        );

        let mut metadata = BTreeMap::new();
        metadata.insert(
            "fc.audience".into(),
            MetadataValue::Text("internal-docs".into()),
        );
        metadata.insert("fc.purpose".into(), MetadataValue::Text("test".into()));
        metadata.insert("nested".into(), MetadataValue::Map(nested));
        metadata.insert(
            "raw".into(),
            MetadataValue::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        );

        let m = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::Spiffe("spiffe://example.com/svc".into()),
            issued: 1_789_430_400,
            not_before: Some(1_789_430_400),
            expires: Some(1_789_516_800),
            nonce: Some(vec![0u8; 16]),
            components: vec![
                ComponentDecl {
                    id: dummy_id(1),
                    name: "business-hours".into(),
                    role: ComponentRole::Verify,
                    source: ComponentSource::Embedded,
                    imports: vec!["clock".into()],
                    provides: vec!["window.open".into()],
                    consumes: vec![],
                    config,
                },
                ComponentDecl {
                    id: dummy_id(2),
                    name: "gh-eng-team".into(),
                    role: ComponentRole::Verify,
                    source: ComponentSource::Oci(
                        "oci://registry.example.com/fc/github-team:2.3.1".into(),
                    ),
                    imports: vec!["http".into(), "identity".into()],
                    provides: vec![],
                    consumes: vec!["window.open".into()],
                    config: BTreeMap::new(),
                },
                ComponentDecl {
                    id: dummy_id(3),
                    name: "explainer".into(),
                    role: ComponentRole::Explain,
                    source: ComponentSource::Https(
                        "https://example.com/components/explainer.wasm".into(),
                    ),
                    imports: vec![],
                    provides: vec![],
                    consumes: vec![],
                    config: BTreeMap::new(),
                },
                ComponentDecl {
                    id: dummy_id(4),
                    name: "cas-fetch".into(),
                    role: ComponentRole::Produce,
                    source: ComponentSource::Cas("abcdef1234".into()),
                    imports: vec![],
                    provides: vec![],
                    consumes: vec![],
                    config: BTreeMap::new(),
                },
            ],
            graph: Some(ExecutionGraph {
                edges: vec![
                    GraphEdge {
                        from: "business-hours".into(),
                        to: "gh-eng-team".into(),
                    },
                    GraphEdge {
                        from: "gh-eng-team".into(),
                        to: "explainer".into(),
                    },
                ],
                verify: vec!["business-hours".into(), "gh-eng-team".into()],
                imports: vec![AttributeImport {
                    from: dummy_id(9),
                    key: "org.role".into(),
                    as_local: Some("parent.role".into()),
                }],
            }),
            delegation: Some(DelegationRecord {
                parent: dummy_id(9),
                via: vec![dummy_id(9), dummy_id(10)],
                depth: Some(3),
            }),
            metadata,
        };

        let bytes = m.write().expect("encode");
        let round = Manifest::parse(&bytes).expect("decode");
        assert_eq!(m, round);

        // A second encode is bit-identical.
        let bytes2 = round.write().expect("re-encode");
        assert_eq!(bytes, bytes2);

        // cookie_id is stable across the roundtrip.
        assert_eq!(m.cookie_id(), round.cookie_id());
    }

    #[test]
    fn reject_unknown_top_level_field() {
        // Build a valid manifest CBOR-value, add an extra key, encode,
        // and parse. The extra key must be rejected.
        let m = minimal_manifest();
        let value = m.to_cbor().unwrap();
        let mut entries = match value {
            CborValue::Map(e) => e,
            _ => panic!("manifest encoded to non-map"),
        };
        entries.push((
            CborValue::Text("bogus".into()),
            CborValue::Integer(42.into()),
        ));
        let extended = sort_map(entries);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&extended, &mut buf).unwrap();

        match Manifest::parse(&buf) {
            Err(ManifestError::UnknownField(name, ctx)) => {
                assert_eq!(name, "bogus");
                assert_eq!(ctx, "<manifest>");
            }
            other => panic!("expected UnknownField, got {other:?}"),
        }
    }

    #[test]
    fn reject_unknown_component_field() {
        let m = minimal_manifest();
        let value = m.to_cbor().unwrap();
        let mut entries = match value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        // Locate the components array and mutate its first entry.
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "components") {
                if let CborValue::Array(items) = v {
                    if let CborValue::Map(component_entries) = &mut items[0] {
                        component_entries.push((
                            CborValue::Text("mystery".into()),
                            CborValue::Integer(1.into()),
                        ));
                    }
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&CborValue::Map(entries), &mut buf).unwrap();
        match Manifest::parse(&buf) {
            Err(ManifestError::UnknownField(name, ctx)) => {
                assert_eq!(name, "mystery");
                assert_eq!(ctx, "components[]");
            }
            other => panic!("expected UnknownField, got {other:?}"),
        }
    }

    #[test]
    fn reject_float_in_metadata() {
        let m = minimal_manifest();
        let value = m.to_cbor().unwrap();
        let mut entries = match value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        entries.push((
            CborValue::Text("metadata".into()),
            CborValue::Map(vec![(
                CborValue::Text("fc.temp".into()),
                CborValue::Float(3.14),
            )]),
        ));
        let extended = sort_map(entries);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&extended, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::FloatEncountered)
        ));
    }

    #[test]
    fn reject_float_at_top_level_field() {
        // A float in place of `issued` is also rejected.
        let value = CborValue::Map(vec![
            (
                CborValue::Text("version".into()),
                CborValue::Integer(1.into()),
            ),
            (
                CborValue::Text("issuer".into()),
                CborValue::Map(vec![
                    (
                        CborValue::Text("type".into()),
                        CborValue::Text("did:web".into()),
                    ),
                    (
                        CborValue::Text("value".into()),
                        CborValue::Text("x".into()),
                    ),
                ]),
            ),
            (CborValue::Text("issued".into()), CborValue::Float(1.0)),
            (CborValue::Text("components".into()), CborValue::Array(vec![])),
        ]);
        let sorted = sort_map(match value {
            CborValue::Map(e) => e,
            _ => unreachable!(),
        });
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&sorted, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::FloatEncountered)
        ));
    }

    #[test]
    fn reject_wrong_version() {
        let mut m = minimal_manifest();
        m.version = 2;
        assert!(matches!(
            m.write(),
            Err(ManifestError::UnsupportedManifestVersion(2))
        ));
    }

    #[test]
    fn reject_short_nonce() {
        let mut m = minimal_manifest();
        m.nonce = Some(vec![0u8; 4]);
        assert!(matches!(m.write(), Err(ManifestError::NonceOutOfRange(4))));
    }

    #[test]
    fn reject_long_nonce() {
        let mut m = minimal_manifest();
        m.nonce = Some(vec![0u8; 128]);
        assert!(matches!(m.write(), Err(ManifestError::NonceOutOfRange(128))));
    }

    #[test]
    fn reject_short_nonce_on_parse() {
        // Bypass the encoder's nonce check by constructing CBOR directly.
        let m = minimal_manifest();
        let mut entries = match m.to_cbor().unwrap() {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        entries.push((
            CborValue::Text("nonce".into()),
            CborValue::Bytes(vec![0u8; 4]),
        ));
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&sort_map(entries), &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::NonceOutOfRange(4))
        ));
    }

    #[test]
    fn reject_bad_component_id_len() {
        let m = minimal_manifest();
        // Encode by hand with a 16-byte id.
        let mut buf_value = m.to_cbor().unwrap();
        let entries = match &mut buf_value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "components") {
                if let CborValue::Array(items) = v {
                    if let CborValue::Map(component_entries) = &mut items[0] {
                        for (ck, cv) in component_entries.iter_mut() {
                            if matches!(ck, CborValue::Text(t) if t == "id") {
                                *cv = CborValue::Bytes(vec![0u8; 16]);
                            }
                        }
                    }
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&buf_value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::BadComponentIdLen(16))
        ));

        // Also make sure the write-side unused `m` remains valid.
        let _ = m.write().unwrap();
    }

    #[test]
    fn reject_unknown_principal_type() {
        let value = CborValue::Map(vec![
            (
                CborValue::Text("type".into()),
                CborValue::Text("ldap".into()),
            ),
            (
                CborValue::Text("value".into()),
                CborValue::Text("cn=foo".into()),
            ),
        ]);
        assert!(matches!(
            decode_principal(value),
            Err(ManifestError::UnknownPrincipalType(_))
        ));
    }

    #[test]
    fn reject_duplicate_component_names() {
        let mut m = minimal_manifest();
        // Add a second component with the same name.
        let clone = m.components[0].clone();
        m.components.push(clone);
        assert!(matches!(
            m.write(),
            Err(ManifestError::DuplicateComponentName(_))
        ));
    }

    #[test]
    fn map_keys_are_canonically_ordered() {
        // Manual construction: emit the manifest, then re-parse the
        // top-level CBOR value and check that its keys are already in
        // canonical order.
        let m = minimal_manifest();
        let bytes = m.write().unwrap();
        let value: CborValue = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let entries = match value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        let mut prev: Option<Vec<u8>> = None;
        for (k, _) in entries {
            let mut kbytes = Vec::new();
            ciborium::ser::into_writer(&k, &mut kbytes).unwrap();
            if let Some(prev) = prev {
                assert!(prev < kbytes, "keys must be strictly increasing");
            }
            prev = Some(kbytes);
        }
    }

    #[test]
    fn trailing_bytes_rejected() {
        let m = minimal_manifest();
        let mut bytes = m.write().unwrap();
        bytes.push(0xff);
        assert!(matches!(
            Manifest::parse(&bytes),
            Err(ManifestError::TrailingBytes(1))
        ));
    }

    #[test]
    fn missing_required_field_rejected() {
        let value = CborValue::Map(vec![
            (
                CborValue::Text("version".into()),
                CborValue::Integer(1.into()),
            ),
            (
                CborValue::Text("issuer".into()),
                CborValue::Map(vec![
                    (
                        CborValue::Text("type".into()),
                        CborValue::Text("did:web".into()),
                    ),
                    (
                        CborValue::Text("value".into()),
                        CborValue::Text("x".into()),
                    ),
                ]),
            ),
            // missing `issued`
            (CborValue::Text("components".into()), CborValue::Array(vec![])),
        ]);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::MissingField("issued"))
        ));
    }

    #[test]
    fn tag_in_manifest_rejected() {
        // A tagged item where a plain value is expected.
        let value = CborValue::Map(vec![
            (
                CborValue::Text("version".into()),
                CborValue::Tag(999, Box::new(CborValue::Integer(1.into()))),
            ),
            (
                CborValue::Text("issuer".into()),
                CborValue::Map(vec![
                    (
                        CborValue::Text("type".into()),
                        CborValue::Text("did:web".into()),
                    ),
                    (
                        CborValue::Text("value".into()),
                        CborValue::Text("x".into()),
                    ),
                ]),
            ),
            (
                CborValue::Text("issued".into()),
                CborValue::Integer(1.into()),
            ),
            (CborValue::Text("components".into()), CborValue::Array(vec![])),
        ]);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::UnexpectedTag(999))
        ));
    }

    #[test]
    fn empty_execution_graph_preserved() {
        let mut m = minimal_manifest();
        m.graph = Some(ExecutionGraph {
            edges: vec![],
            verify: vec![],
            imports: vec![],
        });
        let bytes = m.write().unwrap();
        let round = Manifest::parse(&bytes).unwrap();
        assert_eq!(m, round);
    }

    #[test]
    fn top_level_not_map_rejected() {
        let value = CborValue::Array(vec![CborValue::Integer(1.into())]);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::TopLevelNotMap)
        ));
    }

    #[test]
    fn all_principals_roundtrip() {
        let cases = [
            Principal::DidWeb("host.example.com".into()),
            Principal::DidKey("z6Mk…".into()),
            Principal::Spiffe("spiffe://x/y".into()),
            Principal::Opaque("legacy".into()),
        ];
        for p in cases {
            let mut m = minimal_manifest();
            m.issuer = p.clone();
            let bytes = m.write().unwrap();
            let round = Manifest::parse(&bytes).unwrap();
            assert_eq!(round.issuer, p);
        }
    }

    #[test]
    fn all_component_sources_roundtrip() {
        let cases = [
            ComponentSource::Embedded,
            ComponentSource::Oci("oci://x/y:1".into()),
            ComponentSource::Https("https://x/y.wasm".into()),
            ComponentSource::Cas("cafebabe".into()),
        ];
        for src in cases {
            let mut m = minimal_manifest();
            m.components[0].source = src.clone();
            let bytes = m.write().unwrap();
            let round = Manifest::parse(&bytes).unwrap();
            assert_eq!(round.components[0].source, src);
        }
    }
}
