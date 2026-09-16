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
use security_model_core::{ModelId, MODEL_ID_LEN};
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
    /// Per-interface narrowing constraints attached to a delegation
    /// (FC-0009 §Narrowing constraints). A parent uses this map to
    /// bound what a delegate may materialise; the FC-0011 predicates
    /// govern intersection. An empty map is the "no additional
    /// narrowing" case — root cookies always leave this empty.
    ///
    /// Wire encoding is the text-string canonical interface identity
    /// (`namespace:package/interface@version`) mapped to an array of
    /// per-interface [`Constraint`] values (FC-0014). Canonical CBOR
    /// sort applies to the outer map by the encoded interface-id text;
    /// the per-interface constraint array is sorted by the encoded
    /// constraint tuple so structurally-equal manifests round-trip to
    /// byte-identical CBOR.
    pub delegation_constraints: BTreeMap<InterfaceId, Vec<Constraint>>,
    /// Static grant declarations (FC-0025). When `Some`, treated as
    /// the authoritative grant set for this cookie — verifiers that
    /// cannot execute components (e.g. WebAssembly guests such as
    /// fc-admission) read from here directly without invoking any
    /// `authorize` component. When `None`, grants come from executing
    /// `authorize` components at FC-0005 Phase 6.
    ///
    /// The distinction between `None` and `Some(empty)` is
    /// semantically load-bearing per FC-0025 § Verifier semantics:
    /// `None` = "not declared, run authorize"; `Some(empty)` =
    /// "declared as zero grants, no execution needed."
    ///
    /// Wire encoding is the text-string canonical interface identity
    /// (`namespace:package/interface@version`) mapped to a canonical
    /// [`StaticGrant`] record (FC-0014). The outer map is sorted by
    /// encoded interface-id text.
    pub static_grants: Option<BTreeMap<InterfaceId, StaticGrant>>,
    /// FC-0031 §6 — id of the compiled security model whose
    /// capability vocabulary this cookie's operations are grounded
    /// against. When `Some`, a verifier that also has the referenced
    /// compiled model can bind decisions to that specific model
    /// version, guaranteeing the operation semantics haven't
    /// silently drifted since issuance. `None` on cookies issued
    /// before FC-0031 rollout — verifiers that require a model
    /// binding SHALL reject them.
    ///
    /// Wire encoding is a canonical CBOR byte string of exactly
    /// [`security_model_core::MODEL_ID_LEN`] bytes (the raw SHA-256
    /// digest). The field is omitted from the encoded map when
    /// `None`, never emitted as CBOR null.
    pub security_model_id: Option<ModelId>,
}

/// Static grant declaration attached to a [`Manifest`] under
/// [`Manifest::static_grants`] (FC-0025 §Manifest addition).
///
/// Mirrors the shape of what an `authorize` component would produce
/// dynamically, but declared statically at manifest-build time. This
/// lets verifiers that cannot execute wasm components (fc-admission
/// running as a WebAssembly guest is the motivating case) read the
/// authoritative grant set directly.
///
/// When both `static_grants` and `authorize` components are present
/// and the runtime does execute components, FC-0025 §Verifier
/// semantics requires the components' output to equal the static
/// declaration — a mismatch is a `manifest-error`. Verifiers that
/// do not execute components (the guest case) treat the static
/// declaration as the answer without further validation.
///
/// Wire encoding (FC-0014): a canonical CBOR map. `operations` is
/// sorted lexicographically before encoding; `constraints` is sorted
/// by `(kind, key)` matching [`Manifest::delegation_constraints`].
/// Optional fields (`resource`, `expires_at`) are omitted from the
/// map when absent — never encoded as `null`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticGrant {
    /// Operations authorised on this interface. Free-form strings per
    /// the interface's operation vocabulary (FC-0011 for standard
    /// interfaces; service-specific vocabularies for others). Order in
    /// the struct is not significant — the wire encoding sorts
    /// lexicographically for canonical round-trip.
    pub operations: Vec<String>,

    /// Typed narrowing constraints. Same shape and semantics as the
    /// [`Constraint`] variant already used by
    /// [`Manifest::delegation_constraints`]. Empty vector = "no
    /// narrowing beyond what the interface itself imposes." Duplicate
    /// keys (matching a prior entry's `key()`) are rejected on both
    /// encode and decode per FC-0011 §Constraint uniqueness.
    pub constraints: Vec<Constraint>,

    /// Optional resource discriminator — a stable string that
    /// distinguishes multiple grants of the same interface when the
    /// runtime materialises them (e.g. filesystem descriptor id, port
    /// number). `None` = "any / not applicable."
    pub resource: Option<String>,

    /// Optional wall-clock expiry (POSIX seconds). When present, MUST
    /// be less than or equal to [`Manifest::expires`]; a
    /// `static_grant` with `expires_at > Manifest::expires` is a
    /// [`ManifestError::StaticGrantExpiresBeyondManifest`] on encode
    /// (writers) and decode (readers).
    pub expires_at: Option<i64>,
}

/// Canonical WIT interface identity used as the key of
/// [`Manifest::delegation_constraints`] (FC-0009 §Grant description).
/// The four fields together render as
/// `namespace:package/interface@version` — the string form used on
/// the wire and in operator diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InterfaceId {
    /// The WIT namespace segment, e.g. `"wasi"`.
    pub namespace: String,
    /// The WIT package segment, e.g. `"filesystem"`.
    pub package: String,
    /// The WIT interface segment, e.g. `"types"`.
    pub interface: String,
    /// The semver-compatible interface version, e.g. `"0.2.6"`.
    pub version: String,
}

impl InterfaceId {
    /// Construct an [`InterfaceId`] from the four segments.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_manifest::InterfaceId;
    /// let id = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
    /// assert_eq!(id.canonical(), "wasi:filesystem/types@0.2.6");
    /// ```
    pub fn new(
        namespace: impl Into<String>,
        package: impl Into<String>,
        interface: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            package: package.into(),
            interface: interface.into(),
            version: version.into(),
        }
    }

    /// Render the identity as the canonical WIT reference
    /// `namespace:package/interface@version`.
    pub fn canonical(&self) -> String {
        format!(
            "{}:{}/{}@{}",
            self.namespace, self.package, self.interface, self.version
        )
    }

    /// Parse a canonical WIT reference string of the form
    /// `namespace:package/interface@version` back into an
    /// [`InterfaceId`]. Every segment MUST be non-empty; a missing
    /// separator or an empty segment surfaces as
    /// [`ManifestError::InvalidInterfaceId`].
    pub fn parse(s: &str) -> Result<Self, ManifestError> {
        let (namespace, rest) = s
            .split_once(':')
            .ok_or_else(|| ManifestError::InvalidInterfaceId(s.to_string()))?;
        let (package, rest) = rest
            .split_once('/')
            .ok_or_else(|| ManifestError::InvalidInterfaceId(s.to_string()))?;
        let (interface, version) = rest
            .split_once('@')
            .ok_or_else(|| ManifestError::InvalidInterfaceId(s.to_string()))?;
        if namespace.is_empty() || package.is_empty() || interface.is_empty() || version.is_empty()
        {
            return Err(ManifestError::InvalidInterfaceId(s.to_string()));
        }
        Ok(Self::new(namespace, package, interface, version))
    }
}

/// Typed key/value narrowing constraint carried in
/// [`Manifest::delegation_constraints`]. Mirrors the WIT variant
/// `constraint` in `wit/authorization/grants.wit` (FC-0009
/// §Grant description); the same variant shape is exposed by
/// `fc-broker` at the runtime layer.
///
/// Each variant carries `(key, value)` as a tuple: the string is the
/// FC-0011 constraint key (e.g. `"root"`, `"operations"`,
/// `"follow-symlinks"`); the second field is the typed value.
///
/// Wire encoding (FC-0014): a definite-length CBOR three-element
/// array `[<kind>, <key>, <value>]` where `<kind>` is the kebab-case
/// case name (`"string-value"`, `"bytes-value"`, `"integer-value"`,
/// `"boolean-value"`, `"list-string-value"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Constraint {
    /// A `(key, string)` constraint, e.g. `("root", "/allowed")`.
    StringValue(String, String),
    /// A `(key, bytes)` constraint, e.g. an opaque token binding.
    BytesValue(String, Vec<u8>),
    /// A `(key, integer)` constraint, e.g. `("max-open", 4)`.
    IntegerValue(String, i64),
    /// A `(key, boolean)` constraint, e.g. `("follow-symlinks", false)`.
    BooleanValue(String, bool),
    /// A `(key, list<string>)` constraint, e.g. `("operations",
    /// ["read", "stat"])`.
    ListStringValue(String, Vec<String>),
}

impl Constraint {
    /// Return the constraint key, regardless of variant. FC-0011
    /// treats `(kind, key)` as the constraint's identity within an
    /// interface — the same key with a different kind is a schema
    /// violation, and the same key with a wider value is a widening.
    pub fn key(&self) -> &str {
        match self {
            Self::StringValue(k, _)
            | Self::BytesValue(k, _)
            | Self::IntegerValue(k, _)
            | Self::BooleanValue(k, _)
            | Self::ListStringValue(k, _) => k,
        }
    }

    /// The FC-0014 wire tag for this variant. Matches the kebab-case
    /// case name used in `wit/authorization/grants.wit`.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::StringValue(_, _) => "string-value",
            Self::BytesValue(_, _) => "bytes-value",
            Self::IntegerValue(_, _) => "integer-value",
            Self::BooleanValue(_, _) => "boolean-value",
            Self::ListStringValue(_, _) => "list-string-value",
        }
    }
}

/// Logical issuer identity per FC-0003, expressed per FC-0021 as an
/// open `(scheme, value)` tuple.
///
/// The wire form is unchanged from FC-0003: the canonical CBOR
/// encoding remains `{"type": <scheme>, "value": <value>}`. What
/// changed at FC-0021 is the Rust API — the closed enum of four
/// FC-0003 shapes (`did:web`, `did:key`, `spiffe`, `opaque`) has
/// collapsed to an open struct so callers can carry principals whose
/// scheme is registered by wave-22's resolver rather than baked into
/// the manifest crate. The four historically-known schemes have
/// dedicated constructors — [`Principal::did_web`],
/// [`Principal::did_key`], [`Principal::spiffe`],
/// [`Principal::opaque`] — plus matching predicate / accessor pairs so
/// call sites written for the enum port with minimal churn.
///
/// `Debug` and `Display` both render the "colon" form
/// `"<scheme>:<value>"` (e.g. `"did:web:auth.example.com"`).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Principal {
    /// Principal scheme discriminator (e.g. `"did:web"`, `"did:key"`,
    /// `"spiffe"`, `"opaque"`). Serialised as the `"type"` field on
    /// the wire — the on-wire name is retained from FC-0003 for
    /// backwards compatibility.
    pub scheme: String,
    /// Scheme-specific identifier body (a domain for `did:web`, a
    /// multibase-encoded key for `did:key`, a SPIFFE URI, etc.).
    pub value: String,
}

impl Principal {
    /// Construct a `did:web` principal (e.g. `auth.example.com`).
    pub fn did_web(value: impl Into<String>) -> Self {
        Self {
            scheme: "did:web".to_string(),
            value: value.into(),
        }
    }

    /// Construct a `did:key` principal.
    pub fn did_key(value: impl Into<String>) -> Self {
        Self {
            scheme: "did:key".to_string(),
            value: value.into(),
        }
    }

    /// Construct a SPIFFE-workload-identity principal
    /// (e.g. `spiffe://example.com/svc`).
    pub fn spiffe(value: impl Into<String>) -> Self {
        Self {
            scheme: "spiffe".to_string(),
            value: value.into(),
        }
    }

    /// Construct an opaque runtime-specific principal (discouraged by
    /// FC-0003 but retained for legacy identifiers).
    pub fn opaque(value: impl Into<String>) -> Self {
        Self {
            scheme: "opaque".to_string(),
            value: value.into(),
        }
    }

    /// `true` iff [`scheme`](Self::scheme) is exactly `"did:web"`.
    pub fn is_did_web(&self) -> bool {
        self.scheme == "did:web"
    }

    /// `true` iff [`scheme`](Self::scheme) is exactly `"did:key"`.
    pub fn is_did_key(&self) -> bool {
        self.scheme == "did:key"
    }

    /// `true` iff [`scheme`](Self::scheme) is exactly `"spiffe"`.
    pub fn is_spiffe(&self) -> bool {
        self.scheme == "spiffe"
    }

    /// `true` iff [`scheme`](Self::scheme) is exactly `"opaque"`.
    pub fn is_opaque(&self) -> bool {
        self.scheme == "opaque"
    }

    /// Return `Some(&value)` iff [`scheme`](Self::scheme) is
    /// `"did:web"`. Ports `if let Principal::DidWeb(v) = p` sites
    /// mechanically.
    pub fn as_did_web(&self) -> Option<&str> {
        if self.is_did_web() {
            Some(&self.value)
        } else {
            None
        }
    }

    /// Return `Some(&value)` iff [`scheme`](Self::scheme) is
    /// `"did:key"`.
    pub fn as_did_key(&self) -> Option<&str> {
        if self.is_did_key() {
            Some(&self.value)
        } else {
            None
        }
    }

    /// Return `Some(&value)` iff [`scheme`](Self::scheme) is
    /// `"spiffe"`.
    pub fn as_spiffe(&self) -> Option<&str> {
        if self.is_spiffe() {
            Some(&self.value)
        } else {
            None
        }
    }

    /// Return `Some(&value)` iff [`scheme`](Self::scheme) is
    /// `"opaque"`.
    pub fn as_opaque(&self) -> Option<&str> {
        if self.is_opaque() {
            Some(&self.value)
        } else {
            None
        }
    }
}

impl std::fmt::Display for Principal {
    /// Renders the canonical `"<scheme>:<value>"` form
    /// (e.g. `"did:web:auth.example.com"`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.scheme, self.value)
    }
}

impl std::fmt::Debug for Principal {
    /// Same rendering as [`Display`] — the "colon" form is what every
    /// operator-facing log expects, and a struct-shaped Debug reveals
    /// no additional information for a two-string struct. See FC-0021
    /// §Rust API.
    ///
    /// [`Display`]: std::fmt::Display
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.scheme, self.value)
    }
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
    #[error("nonce length {0} out of range [{NONCE_MIN_LEN}, {NONCE_MAX_LEN}]")]
    NonceOutOfRange(usize),

    /// A component name was empty or exceeded [`NAME_MAX_LEN`] bytes.
    #[error("component name length {0} out of range [{NAME_MIN_LEN}, {NAME_MAX_LEN}]")]
    NameOutOfRange(usize),

    /// Two components shared the same name.
    #[error("duplicate component name `{0}`")]
    DuplicateComponentName(String),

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

    /// A `delegation-constraints` map key was not a well-formed
    /// canonical WIT reference `namespace:package/interface@version`.
    #[error("malformed interface-id `{0}` in delegation-constraints")]
    InvalidInterfaceId(String),

    /// A `delegation-constraints[iface][]` entry named a constraint
    /// kind (`string-value`, `bytes-value`, ...) that is not part of
    /// FC-0011's constraint vocabulary.
    #[error("unknown constraint kind `{0}` in delegation-constraints")]
    UnknownConstraintKind(String),

    /// A `delegation-constraints[iface]` array carried two constraints
    /// with the same key. FC-0011 treats a (kind, key) pair as unique
    /// within an interface.
    #[error("duplicate constraint key `{0}` for interface `{1}` in delegation-constraints")]
    DuplicateConstraintKey(String, String),

    /// A `static_grants[iface]` array carried two constraints with the
    /// same key. FC-0011 constraint uniqueness applies inside a static
    /// grant the same way it does inside `delegation-constraints`.
    #[error("duplicate constraint key `{0}` for interface `{1}` in static-grants")]
    DuplicateStaticGrantConstraintKey(String, String),

    /// A `static_grants` entry declared `expires_at` that exceeds
    /// `Manifest::expires`. FC-0025 §Manifest addition rejects the
    /// widening — a static grant cannot outlive its enclosing cookie.
    #[error(
        "static-grants[{iface}].expires-at ({grant_expires}) exceeds manifest.expires ({manifest_expires:?})"
    )]
    StaticGrantExpiresBeyondManifest {
        /// The offending interface identity (canonical form).
        iface: String,
        /// The static grant's `expires_at`.
        grant_expires: i64,
        /// The manifest's `expires` (or `None` if the manifest itself
        /// has no expiry — in which case any `expires_at` on a static
        /// grant is still legal, so this variant will not surface).
        manifest_expires: Option<i64>,
    },

    /// A `static_grants[iface]` carried a duplicate operation entry.
    /// Per FC-0025 §Manifest addition, `operations` are sorted and
    /// deduplicated before canonical encoding.
    #[error("duplicate operation `{0}` for interface `{1}` in static-grants")]
    DuplicateStaticGrantOperation(String, String),

    /// A `static_grants` map carried the same interface identity
    /// twice. Only one static declaration per interface is permitted.
    #[error("duplicate interface `{0}` in static-grants map")]
    DuplicateStaticGrantInterface(String),

    /// FC-0025 §Verifier semantics point 3: when both `static_grants`
    /// and authorize components are present, the components' aggregated
    /// grant output MUST equal the static declaration. This variant
    /// surfaces the mismatch a Phase 6 executor found. See
    /// [`Manifest::verify_static_grants_match`] for the check.
    #[error("static-grants mismatch: {0}")]
    StaticGrantsMismatch(String),

    /// The `security-model-id` field was present but not a byte
    /// string of exactly [`MODEL_ID_LEN`] bytes. FC-0031 §6 fixes
    /// the id at the full SHA-256 output width.
    #[error("security-model-id must be {MODEL_ID_LEN} bytes, got {0}")]
    BadSecurityModelIdLen(usize),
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
    ///     issuer: Principal::did_web("auth.example.com"),
    ///     issued: 1_789_430_400,
    ///     not_before: None,
    ///     expires: None,
    ///     nonce: None,
    ///     components: vec![],
    ///     graph: None,
    ///     delegation: None,
    ///     metadata: Default::default(),
    ///     delegation_constraints: Default::default(),
    ///     static_grants: None,
    ///     security_model_id: None,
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
    ///     issuer: Principal::did_web("auth.example.com"),
    ///     issued: 1_789_430_400,
    ///     not_before: None,
    ///     expires: None,
    ///     nonce: None,
    ///     components: vec![],
    ///     graph: None,
    ///     delegation: None,
    ///     metadata: Default::default(),
    ///     delegation_constraints: Default::default(),
    ///     static_grants: None,
    ///     security_model_id: None,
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

    /// FC-0025 §Verifier semantics point 3 — equivalence check
    /// between the manifest's static grant declaration and the
    /// grant set a Phase 6 executor computed by running the
    /// `authorize` components.
    ///
    /// **Runtimes that execute `authorize` components MUST call
    /// this whenever [`Manifest::static_grants`] is `Some`.** A
    /// mismatch is a `manifest-error` and the cookie MUST be
    /// rejected.
    ///
    /// The `computed` argument carries the aggregated authorize
    /// output projected into `(InterfaceId, StaticGrant)` shape —
    /// the caller drops runtime-only fields (e.g. provenance) and
    /// sorts operations + constraints canonically before invoking.
    ///
    /// # Return values
    ///
    /// - `Ok(())` when the manifest has no `static_grants`
    ///   declaration (there is nothing to enforce).
    /// - `Ok(())` when the declaration equals `computed` exactly
    ///   (per-interface: same operations set, same constraints
    ///   set, same `resource`, same `expires_at`).
    /// - `Err(ManifestError::StaticGrantsMismatch(_))` when the
    ///   declaration and `computed` differ. The error string names
    ///   the first divergence found — sufficient for logs and
    ///   operator diagnosis.
    pub fn verify_static_grants_match<I>(&self, computed: I) -> Result<(), ManifestError>
    where
        I: IntoIterator<Item = (InterfaceId, StaticGrant)>,
    {
        let declared = match &self.static_grants {
            Some(m) => m,
            // No declaration -> no check required. The caller keeps
            // whatever it computed.
            None => return Ok(()),
        };

        // Build a BTreeMap of the computed side for symmetric
        // interface-key comparison. Duplicate interfaces from the
        // computed side collapse — the last write wins here,
        // matching how the manifest-side map is single-valued per
        // interface. If the caller cares about duplicate detection
        // it deduplicates before invoking.
        let mut computed_map: BTreeMap<InterfaceId, StaticGrant> = BTreeMap::new();
        for (iface, grant) in computed {
            computed_map.insert(iface, grant);
        }

        // Interface set must match exactly. Report the first
        // divergence — either "declared but not computed" or the
        // reverse.
        for iface in declared.keys() {
            if !computed_map.contains_key(iface) {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` declared in static_grants but not \
                     produced by authorize components",
                    iface.canonical()
                )));
            }
        }
        for iface in computed_map.keys() {
            if !declared.contains_key(iface) {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` produced by authorize components \
                     but not declared in static_grants",
                    iface.canonical()
                )));
            }
        }

        // Per-interface: compare all four fields.
        for (iface, d) in declared {
            // Safe: we just checked containment above.
            let c = &computed_map[iface];

            // operations: compare as sets (both sides are sorted
            // by construction — declared by the encoder, computed
            // by the caller obligation).
            if d.operations != c.operations {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` operations differ: declared={:?} computed={:?}",
                    iface.canonical(),
                    d.operations,
                    c.operations,
                )));
            }
            if d.constraints != c.constraints {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` constraints differ: declared={} computed={} entries",
                    iface.canonical(),
                    d.constraints.len(),
                    c.constraints.len(),
                )));
            }
            if d.resource != c.resource {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` resource differs: declared={:?} computed={:?}",
                    iface.canonical(),
                    d.resource,
                    c.resource,
                )));
            }
            if d.expires_at != c.expires_at {
                return Err(ManifestError::StaticGrantsMismatch(format!(
                    "interface `{}` expires_at differs: declared={:?} computed={:?}",
                    iface.canonical(),
                    d.expires_at,
                    c.expires_at,
                )));
            }
        }

        Ok(())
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
        if !self.delegation_constraints.is_empty() {
            entries.push((
                text("delegation-constraints"),
                delegation_constraints_to_cbor(&self.delegation_constraints)?,
            ));
        }
        if let Some(grants) = &self.static_grants {
            entries.push((
                text("static-grants"),
                static_grants_to_cbor(grants, self.expires)?,
            ));
        }
        if let Some(id) = &self.security_model_id {
            entries.push((text("security-model-id"), CborValue::Bytes(id.0.to_vec())));
        }

        Ok(sort_map(entries))
    }
}

fn static_grants_to_cbor(
    map: &BTreeMap<InterfaceId, StaticGrant>,
    manifest_expires: Option<i64>,
) -> Result<CborValue, ManifestError> {
    // Emit as a CBOR map keyed by the canonical interface-id string.
    // Each value is a canonical StaticGrant map. The outer sort is
    // handled by sort_map on the (canonical-id text) keys; internal
    // sorting of operations + constraints happens in
    // static_grant_to_cbor so structurally-equal grants round-trip
    // byte-identically.
    let mut entries: Vec<(CborValue, CborValue)> = Vec::with_capacity(map.len());
    for (iface, grant) in map {
        entries.push((
            text(&iface.canonical()),
            static_grant_to_cbor(grant, iface, manifest_expires)?,
        ));
    }
    Ok(sort_map(entries))
}

fn static_grant_to_cbor(
    grant: &StaticGrant,
    iface: &InterfaceId,
    manifest_expires: Option<i64>,
) -> Result<CborValue, ManifestError> {
    // Validate expiry against the enclosing manifest.
    if let (Some(g_exp), Some(m_exp)) = (grant.expires_at, manifest_expires) {
        if g_exp > m_exp {
            return Err(ManifestError::StaticGrantExpiresBeyondManifest {
                iface: iface.canonical(),
                grant_expires: g_exp,
                manifest_expires: Some(m_exp),
            });
        }
    }

    // operations: sort + dedup check (duplicates are a schema error,
    // per FC-0025 §Manifest addition — reject rather than silently
    // dedup so a caller's mistake is visible).
    let mut ops_seen: BTreeMap<&str, ()> = BTreeMap::new();
    for op in &grant.operations {
        if ops_seen.insert(op.as_str(), ()).is_some() {
            return Err(ManifestError::DuplicateStaticGrantOperation(
                op.clone(),
                iface.canonical(),
            ));
        }
    }
    let mut sorted_ops: Vec<&String> = grant.operations.iter().collect();
    sorted_ops.sort();

    // constraints: dedup + sort by (kind, key), matching
    // delegation_constraints so callers can reason about the shape
    // uniformly.
    let mut c_seen: BTreeMap<&str, ()> = BTreeMap::new();
    for c in &grant.constraints {
        if c_seen.insert(c.key(), ()).is_some() {
            return Err(ManifestError::DuplicateStaticGrantConstraintKey(
                c.key().to_string(),
                iface.canonical(),
            ));
        }
    }
    let mut sorted_constraints: Vec<&Constraint> = grant.constraints.iter().collect();
    sorted_constraints.sort_by(|a, b| {
        a.kind_str()
            .cmp(b.kind_str())
            .then_with(|| a.key().cmp(b.key()))
    });

    let mut entries: Vec<(CborValue, CborValue)> = Vec::new();
    entries.push((
        text("operations"),
        CborValue::Array(sorted_ops.into_iter().map(|s| text(s)).collect()),
    ));
    entries.push((
        text("constraints"),
        CborValue::Array(
            sorted_constraints
                .iter()
                .map(|c| constraint_to_cbor(c))
                .collect(),
        ),
    ));
    if let Some(resource) = &grant.resource {
        entries.push((text("resource"), text(resource)));
    }
    if let Some(expires_at) = grant.expires_at {
        entries.push((text("expires-at"), int(expires_at as i128)));
    }
    Ok(sort_map(entries))
}

fn delegation_constraints_to_cbor(
    map: &BTreeMap<InterfaceId, Vec<Constraint>>,
) -> Result<CborValue, ManifestError> {
    // Emit as a CBOR map keyed by the canonical interface-id string.
    // Within each per-interface array, sort the constraints by (kind,
    // key) so structurally-equal manifests round-trip byte-identically.
    let mut entries: Vec<(CborValue, CborValue)> = Vec::with_capacity(map.len());
    for (iface, constraints) in map {
        // Reject duplicate keys within an interface — FC-0011 treats
        // the (kind, key) pair as unique per interface.
        let mut seen: BTreeMap<&str, ()> = BTreeMap::new();
        for c in constraints {
            if seen.insert(c.key(), ()).is_some() {
                return Err(ManifestError::DuplicateConstraintKey(
                    c.key().to_string(),
                    iface.canonical(),
                ));
            }
        }
        let mut sorted: Vec<&Constraint> = constraints.iter().collect();
        // Sort by (kind, key) to normalise emission order.
        sorted.sort_by(|a, b| {
            a.kind_str()
                .cmp(b.kind_str())
                .then_with(|| a.key().cmp(b.key()))
        });
        let items: Vec<CborValue> = sorted.iter().map(|c| constraint_to_cbor(c)).collect();
        entries.push((text(&iface.canonical()), CborValue::Array(items)));
    }
    Ok(sort_map(entries))
}

fn constraint_to_cbor(c: &Constraint) -> CborValue {
    // Wire shape (FC-0014 §variant): a 3-element CBOR array
    // `[kind, key, value]`. Keeping the shape a plain array rather
    // than a map skips the canonical-key sort — arrays are ordered by
    // definition — and matches how FC-0014 flattens WIT variants that
    // carry a `tuple<key, value>` payload.
    let (kind, key, value) = match c {
        Constraint::StringValue(k, v) => ("string-value", k, CborValue::Text(v.clone())),
        Constraint::BytesValue(k, v) => ("bytes-value", k, CborValue::Bytes(v.clone())),
        Constraint::IntegerValue(k, v) => ("integer-value", k, int(*v as i128)),
        Constraint::BooleanValue(k, v) => ("boolean-value", k, CborValue::Bool(*v)),
        Constraint::ListStringValue(k, v) => (
            "list-string-value",
            k,
            CborValue::Array(v.iter().map(|s| CborValue::Text(s.clone())).collect()),
        ),
    };
    CborValue::Array(vec![text(kind), text(key), value])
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
    // FC-0021: any scheme string round-trips verbatim as the "type"
    // field. The canonical order is fixed by `sort_map` — "type"
    // sorts before "value" lexicographically once encoded.
    sort_map(vec![
        (text("type"), text(&p.scheme)),
        (text("value"), text(&p.value)),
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

fn metadata_map_to_cbor(m: &BTreeMap<String, MetadataValue>) -> Result<CborValue, ManifestError> {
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
    let mut delegation_constraints: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
    let mut static_grants: Option<BTreeMap<InterfaceId, StaticGrant>> = None;
    let mut security_model_id: Option<ModelId> = None;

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
            "delegation-constraints" => {
                delegation_constraints = decode_delegation_constraints(v)?;
            }
            "static-grants" => {
                static_grants = Some(decode_static_grants(v, expires)?);
            }
            "security-model-id" => {
                let b = expect_bytes(v, "security-model-id")?;
                if b.len() != MODEL_ID_LEN {
                    return Err(ManifestError::BadSecurityModelIdLen(b.len()));
                }
                let mut buf = [0u8; MODEL_ID_LEN];
                buf.copy_from_slice(&b);
                security_model_id = Some(ModelId(buf));
            }
            other => return Err(ManifestError::UnknownField(other.to_string(), "<manifest>")),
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
        delegation_constraints,
        static_grants,
        security_model_id,
    })
}

fn decode_static_grants(
    v: CborValue,
    manifest_expires: Option<i64>,
) -> Result<BTreeMap<InterfaceId, StaticGrant>, ManifestError> {
    let entries = expect_map(v, "static-grants")?;
    let mut out: BTreeMap<InterfaceId, StaticGrant> = BTreeMap::new();
    for (k, v) in entries {
        let iface_text = expect_text_key(k, "static-grants")?;
        let iface = InterfaceId::parse(&iface_text)?;
        let grant = decode_static_grant(v, &iface, manifest_expires)?;
        if out.insert(iface.clone(), grant).is_some() {
            return Err(ManifestError::DuplicateStaticGrantInterface(iface_text));
        }
    }
    Ok(out)
}

fn decode_static_grant(
    v: CborValue,
    iface: &InterfaceId,
    manifest_expires: Option<i64>,
) -> Result<StaticGrant, ManifestError> {
    let entries = expect_map(v, "static-grants[iface]")?;
    let mut operations: Vec<String> = Vec::new();
    let mut constraints: Vec<Constraint> = Vec::new();
    let mut resource: Option<String> = None;
    let mut expires_at: Option<i64> = None;

    for (k, v) in entries {
        let key = expect_text_key(k, "static-grants[iface]")?;
        match key.as_str() {
            "operations" => {
                operations = decode_string_array(v, "static-grants[iface].operations")?;
            }
            "constraints" => {
                let arr = expect_array(v, "static-grants[iface].constraints")?;
                let mut seen_keys: BTreeMap<String, ()> = BTreeMap::new();
                for item in arr {
                    let c = decode_constraint(item)?;
                    if seen_keys.insert(c.key().to_string(), ()).is_some() {
                        return Err(ManifestError::DuplicateStaticGrantConstraintKey(
                            c.key().to_string(),
                            iface.canonical(),
                        ));
                    }
                    constraints.push(c);
                }
            }
            "resource" => resource = Some(expect_text(v, "static-grants[iface].resource")?),
            "expires-at" => expires_at = Some(expect_i64(v, "static-grants[iface].expires-at")?),
            other => {
                return Err(ManifestError::UnknownField(
                    other.to_string(),
                    "static-grants[iface]",
                ))
            }
        }
    }

    // Same duplicate-operation check the encoder enforces — a lenient
    // decode must not accept what a strict encode would reject.
    let mut ops_seen: BTreeMap<&str, ()> = BTreeMap::new();
    for op in &operations {
        if ops_seen.insert(op.as_str(), ()).is_some() {
            return Err(ManifestError::DuplicateStaticGrantOperation(
                op.clone(),
                iface.canonical(),
            ));
        }
    }

    // Expiry check: mirror the encoder rule.
    if let (Some(g_exp), Some(m_exp)) = (expires_at, manifest_expires) {
        if g_exp > m_exp {
            return Err(ManifestError::StaticGrantExpiresBeyondManifest {
                iface: iface.canonical(),
                grant_expires: g_exp,
                manifest_expires: Some(m_exp),
            });
        }
    }

    // Canonical decode: sort operations + constraints in the same
    // order the encoder emits so a lenient decode → strict re-encode
    // round-trip is idempotent regardless of input ordering.
    operations.sort();
    constraints.sort_by(|a, b| {
        a.kind_str()
            .cmp(b.kind_str())
            .then_with(|| a.key().cmp(b.key()))
    });

    Ok(StaticGrant {
        operations,
        constraints,
        resource,
        expires_at,
    })
}

fn decode_delegation_constraints(
    v: CborValue,
) -> Result<BTreeMap<InterfaceId, Vec<Constraint>>, ManifestError> {
    let entries = expect_map(v, "delegation-constraints")?;
    let mut out: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
    for (k, v) in entries {
        let iface_text = expect_text_key(k, "delegation-constraints")?;
        let iface = InterfaceId::parse(&iface_text)?;
        let arr = expect_array(v, "delegation-constraints[iface]")?;
        let mut constraints: Vec<Constraint> = Vec::with_capacity(arr.len());
        let mut seen_keys: BTreeMap<String, ()> = BTreeMap::new();
        for item in arr {
            let c = decode_constraint(item)?;
            if seen_keys.insert(c.key().to_string(), ()).is_some() {
                return Err(ManifestError::DuplicateConstraintKey(
                    c.key().to_string(),
                    iface.canonical(),
                ));
            }
            constraints.push(c);
        }
        // Canonical decode: sort in the same order the encoder emits
        // so a lenient decode → strict re-encode round-trip is
        // idempotent regardless of the input constraint order.
        constraints.sort_by(|a, b| {
            a.kind_str()
                .cmp(b.kind_str())
                .then_with(|| a.key().cmp(b.key()))
        });
        if out.insert(iface.clone(), constraints).is_some() {
            return Err(ManifestError::UnknownField(
                iface_text,
                "delegation-constraints",
            ));
        }
    }
    Ok(out)
}

fn decode_constraint(v: CborValue) -> Result<Constraint, ManifestError> {
    // Wire shape: 3-element array [kind, key, value].
    let items = expect_array(v, "delegation-constraints[iface][]")?;
    if items.len() != 3 {
        return Err(ManifestError::BadType {
            field: "delegation-constraints[iface][]",
            reason: "expected 3-element array [kind, key, value]",
        });
    }
    let mut iter = items.into_iter();
    let kind = expect_text(iter.next().unwrap(), "delegation-constraints[iface][].kind")?;
    let key = expect_text(iter.next().unwrap(), "delegation-constraints[iface][].key")?;
    let value = iter.next().unwrap();
    Ok(match kind.as_str() {
        "string-value" => Constraint::StringValue(
            key,
            expect_text(value, "delegation-constraints[iface][].value")?,
        ),
        "bytes-value" => Constraint::BytesValue(
            key,
            expect_bytes(value, "delegation-constraints[iface][].value")?,
        ),
        "integer-value" => {
            let n = expect_i128(value, "delegation-constraints[iface][].value")?;
            if !(i64::MIN as i128..=i64::MAX as i128).contains(&n) {
                return Err(ManifestError::IntegerOutOfRange {
                    field: "delegation-constraints[iface][].value",
                    value: n,
                });
            }
            Constraint::IntegerValue(key, n as i64)
        }
        "boolean-value" => match value {
            CborValue::Bool(b) => Constraint::BooleanValue(key, b),
            CborValue::Float(_) => return Err(ManifestError::FloatEncountered),
            CborValue::Tag(t, _) => return Err(ManifestError::UnexpectedTag(t)),
            other => {
                return Err(unexpected_type(
                    other,
                    "delegation-constraints[iface][].value",
                    "boolean",
                ))
            }
        },
        "list-string-value" => Constraint::ListStringValue(
            key,
            decode_string_array(value, "delegation-constraints[iface][].value")?,
        ),
        other => return Err(ManifestError::UnknownConstraintKind(other.to_string())),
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
    let scheme = ty.ok_or(ManifestError::MissingField("issuer.type"))?;
    let value = val.ok_or(ManifestError::MissingField("issuer.value"))?;
    // FC-0021: Principal is an open (scheme, value) tuple. Unknown
    // schemes are no longer rejected here — wave 22 lands the
    // resolver registry which turns an unrecognised scheme into a
    // runtime concern (e.g. "no handler configured"), not a
    // parse-time hole. The wire form (`{"type": scheme, "value":
    // value}`) is unchanged.
    Ok(Principal { scheme, value })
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
                    other => return Err(ManifestError::UnknownComponentRole(other.to_string())),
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
            other => Err(ManifestError::UnknownComponentSourceScheme(
                other.to_string(),
            )),
        },
        CborValue::Map(entries) => {
            let mut scheme: Option<String> = None;
            let mut value: Option<String> = None;
            for (k, v) in entries {
                let key = expect_text_key(k, "components[].source")?;
                match key.as_str() {
                    "scheme" => scheme = Some(expect_text(v, "components[].source.scheme")?),
                    "value" => value = Some(expect_text(v, "components[].source.value")?),
                    other => {
                        return Err(ManifestError::UnknownField(
                            other.to_string(),
                            "components[].source",
                        ))
                    }
                }
            }
            let scheme = scheme.ok_or(ManifestError::MissingField("components[].source.scheme"))?;
            let value = value.ok_or(ManifestError::MissingField("components[].source.value"))?;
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
            other => return Err(ManifestError::UnknownField(other.to_string(), "delegation")),
        }
    }
    Ok(DelegationRecord {
        parent: parent.ok_or(ManifestError::MissingField("delegation.parent"))?,
        via,
        depth,
    })
}

fn decode_component_id(
    v: CborValue,
    field: &'static str,
) -> Result<[u8; COMPONENT_ID_LEN], ManifestError> {
    let raw = expect_bytes(v, field)?;
    if raw.len() != COMPONENT_ID_LEN {
        return Err(ManifestError::BadComponentIdLen(raw.len()));
    }
    let mut out = [0u8; COMPONENT_ID_LEN];
    out.copy_from_slice(&raw);
    Ok(out)
}

fn decode_metadata_map(v: CborValue) -> Result<BTreeMap<String, MetadataValue>, ManifestError> {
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
                if inner
                    .insert(key.clone(), decode_metadata_value(v)?)
                    .is_some()
                {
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
            return Err(unexpected_type(
                other,
                "metadata",
                "manifest-permitted value",
            ))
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
            issuer: Principal::did_web("auth.example.com"),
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
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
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
    fn security_model_id_roundtrips_and_influences_cookie_id() {
        // FC-0031 §6: the model id is signed payload — a manifest
        // whose security-model-id changes MUST have a different
        // cookie_id. Verifies both round-trip and identity binding.
        let without = minimal_manifest();
        let mut with = minimal_manifest();
        with.security_model_id = Some(ModelId([0x42; MODEL_ID_LEN]));

        assert_ne!(
            without.cookie_id(),
            with.cookie_id(),
            "security-model-id must influence cookie_id"
        );

        let bytes = with.write().expect("encode");
        let round = Manifest::parse(&bytes).expect("decode");
        assert_eq!(with, round);
        assert_eq!(with.security_model_id, round.security_model_id);
        // Second encode is byte-identical.
        assert_eq!(bytes, round.write().unwrap());
    }

    #[test]
    fn security_model_id_wrong_length_is_rejected() {
        // Inject a security-model-id of the wrong length and confirm
        // it decodes to BadSecurityModelIdLen. Guards against a
        // malformed producer slipping through as unknown-field or
        // a silent truncation.
        let m = minimal_manifest();
        let value = m.to_cbor().unwrap();
        let mut entries = match value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        entries.push((
            CborValue::Text("security-model-id".into()),
            CborValue::Bytes(vec![0u8; 16]), // too short — must be 32
        ));
        let extended = sort_map(entries);
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&extended, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::BadSecurityModelIdLen(16))
        ));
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
            issuer: Principal::spiffe("spiffe://example.com/svc"),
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
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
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
                    (CborValue::Text("value".into()), CborValue::Text("x".into())),
                ]),
            ),
            (CborValue::Text("issued".into()), CborValue::Float(1.0)),
            (
                CborValue::Text("components".into()),
                CborValue::Array(vec![]),
            ),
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
        assert!(matches!(
            m.write(),
            Err(ManifestError::NonceOutOfRange(128))
        ));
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
    fn arbitrary_principal_scheme_round_trips() {
        // Per FC-0021 the Principal type is an open (scheme, value)
        // tuple. Schemes outside the four historical FC-0003 shapes
        // MUST decode successfully — wave 22's resolver decides
        // whether a given scheme is meaningful at runtime, so the
        // manifest parser no longer rejects them here.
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
        let decoded = decode_principal(value).expect("open Principal accepts any scheme");
        assert_eq!(decoded.scheme, "ldap");
        assert_eq!(decoded.value, "cn=foo");
    }

    #[test]
    fn principal_constructors_populate_expected_fields() {
        // Every constructor emits the exact scheme string the historical
        // enum variant used to encode.
        assert_eq!(Principal::did_web("a").scheme, "did:web");
        assert_eq!(Principal::did_web("a").value, "a");
        assert_eq!(Principal::did_key("z").scheme, "did:key");
        assert_eq!(Principal::did_key("z").value, "z");
        assert_eq!(Principal::spiffe("spiffe://x/y").scheme, "spiffe");
        assert_eq!(Principal::spiffe("spiffe://x/y").value, "spiffe://x/y");
        assert_eq!(Principal::opaque("legacy").scheme, "opaque");
        assert_eq!(Principal::opaque("legacy").value, "legacy");
    }

    #[test]
    fn principal_accessors_match_scheme_shape() {
        let web = Principal::did_web("auth.example.com");
        assert!(web.is_did_web());
        assert!(!web.is_did_key());
        assert!(!web.is_spiffe());
        assert!(!web.is_opaque());
        assert_eq!(web.as_did_web(), Some("auth.example.com"));
        assert_eq!(web.as_did_key(), None);
        assert_eq!(web.as_spiffe(), None);
        assert_eq!(web.as_opaque(), None);

        let key = Principal::did_key("z6Mk1");
        assert!(key.is_did_key());
        assert_eq!(key.as_did_key(), Some("z6Mk1"));
        assert_eq!(key.as_did_web(), None);

        let spf = Principal::spiffe("spiffe://x/y");
        assert!(spf.is_spiffe());
        assert_eq!(spf.as_spiffe(), Some("spiffe://x/y"));

        let opq = Principal::opaque("legacy");
        assert!(opq.is_opaque());
        assert_eq!(opq.as_opaque(), Some("legacy"));

        // Open scheme: none of the predicates match, but the fields
        // survive verbatim.
        let ldap = Principal {
            scheme: "ldap".into(),
            value: "cn=foo".into(),
        };
        assert!(!ldap.is_did_web() && !ldap.is_did_key());
        assert!(!ldap.is_spiffe() && !ldap.is_opaque());
        assert_eq!(ldap.as_did_web(), None);
    }

    #[test]
    fn principal_display_and_debug_render_colon_form() {
        let p = Principal::did_web("auth.example.com");
        assert_eq!(format!("{p}"), "did:web:auth.example.com");
        assert_eq!(format!("{p:?}"), "did:web:auth.example.com");

        let opq = Principal::opaque("legacy");
        assert_eq!(format!("{opq}"), "opaque:legacy");
        assert_eq!(format!("{opq:?}"), "opaque:legacy");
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
                    (CborValue::Text("value".into()), CborValue::Text("x".into())),
                ]),
            ),
            // missing `issued`
            (
                CborValue::Text("components".into()),
                CborValue::Array(vec![]),
            ),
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
                    (CborValue::Text("value".into()), CborValue::Text("x".into())),
                ]),
            ),
            (
                CborValue::Text("issued".into()),
                CborValue::Integer(1.into()),
            ),
            (
                CborValue::Text("components".into()),
                CborValue::Array(vec![]),
            ),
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
        // The four FC-0003 default schemes plus an open scheme from
        // FC-0021 — all of them must round-trip through canonical CBOR
        // unchanged (wire form is `{"type": scheme, "value": value}`).
        let cases = [
            Principal::did_web("host.example.com"),
            Principal::did_key("z6Mk…"),
            Principal::spiffe("spiffe://x/y"),
            Principal::opaque("legacy"),
            Principal {
                scheme: "ldap".into(),
                value: "cn=foo,dc=example,dc=com".into(),
            },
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

    // ── delegation-constraints round-trip ──────────────────────────────

    fn wasi_fs_iface() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
    }

    fn wasi_http_iface() -> InterfaceId {
        InterfaceId::new("wasi", "http", "outgoing-handler", "0.2.6")
    }

    #[test]
    fn interface_id_canonical_round_trip() {
        let id = wasi_fs_iface();
        assert_eq!(id.canonical(), "wasi:filesystem/types@0.2.6");
        let back = InterfaceId::parse(&id.canonical()).unwrap();
        assert_eq!(back, id);
    }

    #[test]
    fn interface_id_parse_rejects_malformed() {
        for bad in [
            "no-colons",
            "ns:pkg-no-slash@1",
            "ns:pkg/iface-no-at",
            ":pkg/iface@1",
            "ns:/iface@1",
            "ns:pkg/@1",
            "ns:pkg/iface@",
        ] {
            assert!(
                matches!(
                    InterfaceId::parse(bad),
                    Err(ManifestError::InvalidInterfaceId(_))
                ),
                "expected InvalidInterfaceId for {bad}",
            );
        }
    }

    /// The wire-format round-trip test the wave-12 task calls out
    /// explicitly: a Manifest carrying a non-empty
    /// `delegation_constraints` map round-trips through canonical CBOR
    /// unchanged, and the cookie id is stable across the round-trip.
    #[test]
    fn canonical_roundtrip_carries_non_empty_delegation_constraints() {
        let mut m = minimal_manifest();
        m.delegation = Some(DelegationRecord {
            parent: dummy_id(9),
            via: vec![],
            depth: Some(1),
        });
        m.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![
                Constraint::StringValue("root".into(), "/allowed".into()),
                Constraint::ListStringValue(
                    "operations".into(),
                    vec!["read".into(), "stat".into()],
                ),
                Constraint::BooleanValue("follow-symlinks".into(), false),
            ],
        );
        m.delegation_constraints.insert(
            wasi_http_iface(),
            vec![
                Constraint::ListStringValue("authority".into(), vec!["a.example.com".into()]),
                Constraint::IntegerValue("max-request-body-bytes".into(), 65_536),
                Constraint::BytesValue("token".into(), vec![0xde, 0xad, 0xbe, 0xef]),
            ],
        );

        let bytes = m.write().expect("encode");
        let round = Manifest::parse_canonical(&bytes).expect("canonical decode");
        // Encode sorts constraints by (kind, key). Decode preserves the
        // wire order — so `round`'s constraint arrays come back sorted
        // even if `m`'s input arrays were not, and struct-equality on
        // the constraint Vec would spuriously fail. Compare the *set*
        // of constraints per interface instead, plus the canonical byte
        // and cookie-id invariants.
        assert_eq!(
            m.delegation_constraints.len(),
            round.delegation_constraints.len()
        );
        for (iface, expected) in &m.delegation_constraints {
            let actual = round
                .delegation_constraints
                .get(iface)
                .expect("interface preserved");
            let mut e_sorted: Vec<&Constraint> = expected.iter().collect();
            e_sorted.sort_by(|a, b| {
                a.kind_str()
                    .cmp(b.kind_str())
                    .then_with(|| a.key().cmp(b.key()))
            });
            let a_refs: Vec<&Constraint> = actual.iter().collect();
            assert_eq!(a_refs, e_sorted);
        }
        // Second encode is byte-identical — sort at encode time is
        // deterministic regardless of input Vec order.
        let bytes2 = round.write().expect("re-encode");
        assert_eq!(bytes, bytes2);
        assert_eq!(m.cookie_id(), round.cookie_id());
    }

    #[test]
    fn delegation_constraints_input_order_does_not_affect_canonical_bytes() {
        let mut a = minimal_manifest();
        a.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![
                Constraint::StringValue("root".into(), "/allowed".into()),
                Constraint::ListStringValue("operations".into(), vec!["read".into()]),
            ],
        );
        let mut b = minimal_manifest();
        // Reverse the constraint order for the same interface.
        b.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![
                Constraint::ListStringValue("operations".into(), vec!["read".into()]),
                Constraint::StringValue("root".into(), "/allowed".into()),
            ],
        );
        assert_eq!(a.write().unwrap(), b.write().unwrap());
        assert_eq!(a.cookie_id(), b.cookie_id());
    }

    #[test]
    fn delegation_constraints_empty_is_omitted_from_wire() {
        // The minimal manifest doesn't have delegation_constraints; the
        // encoded CBOR should not contain the "delegation-constraints"
        // key at all — matching the omit-empty convention every other
        // optional map on `Manifest` follows.
        let bytes = minimal_manifest().write().unwrap();
        let value: CborValue = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let entries = match value {
            CborValue::Map(e) => e,
            _ => panic!("manifest not a map"),
        };
        for (k, _) in entries {
            match k {
                CborValue::Text(t) => assert_ne!(t, "delegation-constraints"),
                _ => panic!("non-text top-level key"),
            }
        }
    }

    #[test]
    fn reject_unknown_constraint_kind_on_decode() {
        // Build a valid manifest, splice a bogus kind into the
        // delegation-constraints array, and confirm parse rejects it
        // with UnknownConstraintKind.
        let mut m = minimal_manifest();
        m.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![Constraint::StringValue("root".into(), "/allowed".into())],
        );
        // Re-emit and then rewrite the constraint kind text.
        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "delegation-constraints") {
                if let CborValue::Map(iface_entries) = v {
                    for (_, arr) in iface_entries.iter_mut() {
                        if let CborValue::Array(items) = arr {
                            if let CborValue::Array(inner) = &mut items[0] {
                                inner[0] = CborValue::Text("mystery-kind".into());
                            }
                        }
                    }
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::UnknownConstraintKind(_))
        ));
    }

    #[test]
    fn reject_malformed_interface_id_on_decode() {
        // Splice a non-canonical interface-id key into the constraint
        // map — parse must reject with InvalidInterfaceId.
        let mut m = minimal_manifest();
        m.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![Constraint::StringValue("root".into(), "/x".into())],
        );
        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "delegation-constraints") {
                if let CborValue::Map(iface_entries) = v {
                    // Replace the interface-id key with a malformed value.
                    let (_, val) = iface_entries.remove(0);
                    iface_entries.push((CborValue::Text("not-a-canonical-id".into()), val));
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::InvalidInterfaceId(_))
        ));
    }

    #[test]
    fn duplicate_constraint_key_on_encode_rejected() {
        // Two constraints with the same key on the same interface —
        // encode must reject.
        let mut m = minimal_manifest();
        m.delegation_constraints.insert(
            wasi_fs_iface(),
            vec![
                Constraint::StringValue("root".into(), "/allowed".into()),
                Constraint::ListStringValue("root".into(), vec!["/oops".into()]),
            ],
        );
        assert!(matches!(
            m.write(),
            Err(ManifestError::DuplicateConstraintKey(_, _))
        ));
    }

    // ─── FC-0025 static_grants ────────────────────────────────────────────

    fn static_grant_full() -> StaticGrant {
        StaticGrant {
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![
                Constraint::StringValue("root".into(), "/allowed".into()),
                Constraint::BooleanValue("follow-symlinks".into(), false),
            ],
            resource: Some("descriptor-0".into()),
            expires_at: Some(2_000_000_000),
        }
    }

    #[test]
    fn static_grants_none_is_omitted_from_wire() {
        // Default minimal manifest has `static_grants = None`; the
        // encoded CBOR must not carry a "static-grants" key. Mirrors
        // the omit-empty convention every other optional map on
        // Manifest follows.
        let bytes = minimal_manifest().write().unwrap();
        let value: CborValue = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let entries = match value {
            CborValue::Map(e) => e,
            _ => panic!("manifest not a map"),
        };
        for (k, _) in entries {
            match k {
                CborValue::Text(t) => assert_ne!(t, "static-grants"),
                _ => panic!("non-text top-level key"),
            }
        }
    }

    #[test]
    fn static_grants_some_empty_is_emitted_and_preserved() {
        // Some(empty) is semantically distinct from None per
        // FC-0025 § Verifier semantics — encoded as an empty map,
        // decoded back to Some(empty).
        let mut m = minimal_manifest();
        m.static_grants = Some(BTreeMap::new());
        let bytes = m.write().unwrap();
        let round = Manifest::parse_canonical(&bytes).unwrap();
        assert!(round.static_grants.is_some());
        assert!(round.static_grants.as_ref().unwrap().is_empty());

        // Verify the wire form actually contains "static-grants".
        let value: CborValue = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let entries = match value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        assert!(entries.iter().any(|(k, _)| matches!(
            k, CborValue::Text(t) if t == "static-grants"
        )));
    }

    #[test]
    fn static_grants_canonical_roundtrip_carries_full_shape() {
        let mut m = minimal_manifest();
        // Manifest.expires must be >= any grant.expires_at, so bump it.
        m.expires = Some(2_100_000_000);
        let mut grants = BTreeMap::new();
        grants.insert(wasi_fs_iface(), static_grant_full());
        grants.insert(
            wasi_http_iface(),
            StaticGrant {
                operations: vec!["send".into()],
                constraints: vec![Constraint::ListStringValue(
                    "authority".into(),
                    vec!["api.example.com".into()],
                )],
                resource: None,
                expires_at: None,
            },
        );
        m.static_grants = Some(grants);

        let bytes = m.write().expect("encode");
        let round = Manifest::parse_canonical(&bytes).expect("canonical decode");
        // Cookie ids stable across the roundtrip.
        assert_eq!(m.cookie_id(), round.cookie_id());
        // Second encode is byte-identical — canonical sort is
        // deterministic regardless of input order.
        let bytes2 = round.write().unwrap();
        assert_eq!(bytes, bytes2);
        // Interface set preserved.
        let orig = m.static_grants.as_ref().unwrap();
        let back = round.static_grants.as_ref().unwrap();
        assert_eq!(orig.len(), back.len());
        for iface in orig.keys() {
            assert!(
                back.contains_key(iface),
                "interface preserved: {}",
                iface.canonical()
            );
        }
    }

    #[test]
    fn static_grants_operation_order_does_not_affect_canonical_bytes() {
        let mut a = minimal_manifest();
        let mut ga = BTreeMap::new();
        ga.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec!["read".into(), "stat".into(), "list".into()],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
        );
        a.static_grants = Some(ga);

        let mut b = minimal_manifest();
        let mut gb = BTreeMap::new();
        gb.insert(
            wasi_fs_iface(),
            StaticGrant {
                // Reversed input order — canonical sort should
                // normalise both to the same bytes.
                operations: vec!["stat".into(), "list".into(), "read".into()],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
        );
        b.static_grants = Some(gb);

        assert_eq!(a.write().unwrap(), b.write().unwrap());
        assert_eq!(a.cookie_id(), b.cookie_id());
    }

    #[test]
    fn static_grants_constraint_order_does_not_affect_canonical_bytes() {
        let build = |constraints: Vec<Constraint>| {
            let mut m = minimal_manifest();
            let mut g = BTreeMap::new();
            g.insert(
                wasi_fs_iface(),
                StaticGrant {
                    operations: vec![],
                    constraints,
                    resource: None,
                    expires_at: None,
                },
            );
            m.static_grants = Some(g);
            m
        };
        let a = build(vec![
            Constraint::StringValue("root".into(), "/x".into()),
            Constraint::BooleanValue("follow-symlinks".into(), true),
            Constraint::IntegerValue("max-open".into(), 4),
        ]);
        let b = build(vec![
            Constraint::IntegerValue("max-open".into(), 4),
            Constraint::StringValue("root".into(), "/x".into()),
            Constraint::BooleanValue("follow-symlinks".into(), true),
        ]);
        assert_eq!(a.write().unwrap(), b.write().unwrap());
    }

    #[test]
    fn duplicate_static_grant_operation_rejected_on_encode() {
        let mut m = minimal_manifest();
        let mut g = BTreeMap::new();
        g.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec!["read".into(), "read".into()],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
        );
        m.static_grants = Some(g);
        assert!(matches!(
            m.write(),
            Err(ManifestError::DuplicateStaticGrantOperation(_, _))
        ));
    }

    #[test]
    fn duplicate_static_grant_constraint_key_rejected_on_encode() {
        let mut m = minimal_manifest();
        let mut g = BTreeMap::new();
        g.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec![],
                constraints: vec![
                    Constraint::StringValue("root".into(), "/a".into()),
                    // Same key `"root"` — encode must reject even though
                    // the value kind differs, matching the FC-0011
                    // (kind, key) uniqueness rule.
                    Constraint::ListStringValue("root".into(), vec!["/b".into()]),
                ],
                resource: None,
                expires_at: None,
            },
        );
        m.static_grants = Some(g);
        assert!(matches!(
            m.write(),
            Err(ManifestError::DuplicateStaticGrantConstraintKey(_, _))
        ));
    }

    #[test]
    fn static_grant_expires_beyond_manifest_rejected_on_encode() {
        let mut m = minimal_manifest();
        m.expires = Some(1_000);
        let mut g = BTreeMap::new();
        g.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec![],
                constraints: vec![],
                resource: None,
                expires_at: Some(9_999),
            },
        );
        m.static_grants = Some(g);
        assert!(matches!(
            m.write(),
            Err(ManifestError::StaticGrantExpiresBeyondManifest { .. })
        ));
    }

    #[test]
    fn static_grant_expires_beyond_manifest_rejected_on_decode() {
        // Encode with a permissive expiry, then splice the manifest's
        // expires down below the grant's expires_at — decode must
        // catch the widening even though the encoder let it through
        // when the grant fit at write time.
        let mut m = minimal_manifest();
        m.expires = Some(9_000);
        let mut g = BTreeMap::new();
        g.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec![],
                constraints: vec![],
                resource: None,
                expires_at: Some(5_000),
            },
        );
        m.static_grants = Some(g);
        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "expires") {
                *v = int(1_000);
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::StaticGrantExpiresBeyondManifest { .. })
        ));
    }

    #[test]
    fn unknown_field_in_static_grant_rejected_on_decode() {
        let mut m = minimal_manifest();
        let mut g = BTreeMap::new();
        g.insert(wasi_fs_iface(), static_grant_full());
        m.expires = Some(2_100_000_000);
        m.static_grants = Some(g);

        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "static-grants") {
                if let CborValue::Map(iface_entries) = v {
                    for (_, grant_val) in iface_entries.iter_mut() {
                        if let CborValue::Map(field_entries) = grant_val {
                            // Splice an unknown key.
                            field_entries.push((text("mystery-field"), CborValue::Bool(true)));
                        }
                    }
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::UnknownField(_, "static-grants[iface]"))
        ));
    }

    #[test]
    fn malformed_interface_id_in_static_grants_rejected_on_decode() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut g = BTreeMap::new();
        g.insert(wasi_fs_iface(), static_grant_full());
        m.static_grants = Some(g);

        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "static-grants") {
                if let CborValue::Map(iface_entries) = v {
                    let (_, val) = iface_entries.remove(0);
                    iface_entries.push((CborValue::Text("no-colons".into()), val));
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        assert!(matches!(
            Manifest::parse(&buf),
            Err(ManifestError::InvalidInterfaceId(_))
        ));
    }

    // ─── FC-0025 verify_static_grants_match ──────────────────────────────

    #[test]
    fn verify_static_grants_match_none_declared_is_ok() {
        // No static_grants declaration -> nothing to enforce; the
        // check returns Ok regardless of what computed says.
        let m = minimal_manifest();
        assert!(m.static_grants.is_none());
        let computed = vec![(wasi_fs_iface(), static_grant_full())];
        assert!(m.verify_static_grants_match(computed).is_ok());
    }

    #[test]
    fn verify_static_grants_match_equal_declaration_ok() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut declared = BTreeMap::new();
        declared.insert(wasi_fs_iface(), static_grant_full());
        m.static_grants = Some(declared.clone());
        // Roundtrip through canonical form so the declared side is
        // in the same shape a decoded manifest would carry (sorted).
        let bytes = m.write().unwrap();
        let m2 = Manifest::parse_canonical(&bytes).unwrap();
        // Feed the same shape as computed.
        let computed: Vec<(InterfaceId, StaticGrant)> = m2
            .static_grants
            .as_ref()
            .unwrap()
            .clone()
            .into_iter()
            .collect();
        assert!(m2.verify_static_grants_match(computed).is_ok());
    }

    #[test]
    fn verify_static_grants_match_missing_computed_interface() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut declared = BTreeMap::new();
        declared.insert(wasi_fs_iface(), static_grant_full());
        m.static_grants = Some(declared);
        // Empty computed -> the fs interface declared but not
        // produced.
        let err = m
            .verify_static_grants_match(std::iter::empty())
            .unwrap_err();
        assert!(matches!(err, ManifestError::StaticGrantsMismatch(_)));
        assert!(format!("{err}").contains("wasi:filesystem/types"));
        assert!(format!("{err}").contains("declared"));
    }

    #[test]
    fn verify_static_grants_match_extra_computed_interface() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut declared = BTreeMap::new();
        declared.insert(wasi_fs_iface(), static_grant_full());
        m.static_grants = Some(declared);
        let mut computed_grant = static_grant_full();
        computed_grant.operations = vec!["read".into(), "stat".into()];
        computed_grant.constraints.sort_by(|a, b| {
            a.kind_str()
                .cmp(b.kind_str())
                .then_with(|| a.key().cmp(b.key()))
        });
        let computed = vec![
            (wasi_fs_iface(), computed_grant),
            // Extra interface not declared.
            (
                wasi_http_iface(),
                StaticGrant {
                    operations: vec!["send".into()],
                    constraints: vec![],
                    resource: None,
                    expires_at: None,
                },
            ),
        ];
        let err = m.verify_static_grants_match(computed).unwrap_err();
        assert!(format!("{err}").contains("wasi:http/outgoing-handler"));
        assert!(format!("{err}").contains("not declared"));
    }

    #[test]
    fn verify_static_grants_match_operations_differ() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut declared = BTreeMap::new();
        declared.insert(wasi_fs_iface(), static_grant_full()); // {read, stat}
        m.static_grants = Some(declared);
        let computed = vec![(
            wasi_fs_iface(),
            StaticGrant {
                // Different operations set.
                operations: vec!["read".into(), "write".into()],
                constraints: static_grant_full().constraints,
                resource: static_grant_full().resource,
                expires_at: static_grant_full().expires_at,
            },
        )];
        let err = m.verify_static_grants_match(computed).unwrap_err();
        assert!(format!("{err}").contains("operations differ"));
    }

    #[test]
    fn verify_static_grants_match_expires_at_differs() {
        let mut m = minimal_manifest();
        m.expires = Some(2_100_000_000);
        let mut declared = BTreeMap::new();
        let mut g = static_grant_full();
        // Ensure declared side is fully canonical (as if roundtripped).
        g.operations.sort();
        g.constraints.sort_by(|a, b| {
            a.kind_str()
                .cmp(b.kind_str())
                .then_with(|| a.key().cmp(b.key()))
        });
        declared.insert(wasi_fs_iface(), g.clone());
        m.static_grants = Some(declared);
        let mut computed_g = g.clone();
        computed_g.expires_at = Some(g.expires_at.unwrap() - 1);
        let err = m
            .verify_static_grants_match(vec![(wasi_fs_iface(), computed_g)])
            .unwrap_err();
        assert!(format!("{err}").contains("expires_at differs"));
    }

    #[test]
    fn parse_canonical_rejects_non_canonical_static_grant_operation_order() {
        // Build a manifest with operations already sorted, encode
        // canonically, then splice the operations array to a
        // non-canonical order — parse_canonical must reject.
        let mut m = minimal_manifest();
        let mut g = BTreeMap::new();
        g.insert(
            wasi_fs_iface(),
            StaticGrant {
                operations: vec!["list".into(), "read".into(), "stat".into()],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
        );
        m.static_grants = Some(g);
        let mut value = m.to_cbor().unwrap();
        let entries = match &mut value {
            CborValue::Map(e) => e,
            _ => panic!(),
        };
        for (k, v) in entries.iter_mut() {
            if matches!(k, CborValue::Text(t) if t == "static-grants") {
                if let CborValue::Map(iface_entries) = v {
                    for (_, grant_val) in iface_entries.iter_mut() {
                        if let CborValue::Map(field_entries) = grant_val {
                            for (kk, vv) in field_entries.iter_mut() {
                                if matches!(kk, CborValue::Text(t) if t == "operations") {
                                    if let CborValue::Array(ops) = vv {
                                        // Reverse — no longer canonical.
                                        ops.reverse();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&value, &mut buf).unwrap();
        // Lenient parse accepts.
        assert!(Manifest::parse(&buf).is_ok());
        // Strict parse rejects — the canonical re-encode has a
        // different byte pattern than the input.
        assert!(matches!(
            Manifest::parse_canonical(&buf),
            Err(ManifestError::NotCanonical)
        ));
    }
}
