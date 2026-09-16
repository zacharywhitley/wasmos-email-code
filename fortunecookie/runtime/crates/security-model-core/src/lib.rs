//! FC-0031 §43.1 — `security-model-core`.
//!
//! Canonical intermediate representation, deterministic identifiers,
//! canonical CBOR serialisation, and SHA-256 model hashing for the
//! application security-model layer defined in FC-0031.
//!
//! This crate is deliberately narrow. Per §43.1 and §44 it MUST NOT
//! depend on TegmentumIAM, FortuneCookie, WasmOS, or a WebAssembly
//! runtime; it captures the compiled model shape and its stable
//! identity, and nothing more. Later phases add WIT extraction
//! (`security-model-wit`), source loading and predicate validation
//! (`security-model-compiler`), and the runtime integrations
//! (`-iam`, `-fc`, `-interposer`).
//!
//! # Phase 1 scope
//!
//! Per FC-0031 §47 Phase 1, this crate implements:
//!
//! * model identity (§6),
//! * principal types (§7),
//! * attributes (§8),
//! * relationships (§9),
//! * resources (§10),
//! * capability definitions (§11),
//! * the canonical IR (§23),
//! * deterministic per-entity IDs (§23, "stable IDs"),
//! * canonical CBOR serialisation and SHA-256 model hashing (§6, §22).
//!
//! Issuance rules (§15), capability sets (§13), executable predicates
//! (§16), delegation policy (§20), and identity binding (§21) are
//! deliberately deferred to later phases.
//!
//! # Canonical CBOR
//!
//! Following the FC-0002 canonical-encoding rules already used by
//! `fc-manifest`, this crate emits deterministic CBOR:
//!
//! * shortest-form integers,
//! * definite-length arrays / maps / strings,
//! * map keys sorted by bytewise-lexicographic order of their canonical
//!   CBOR encoding,
//! * no floating-point values.
//!
//! Every category vector inside a compiled model is sorted by its
//! natural key before hashing so that two source models that differ
//! only in vector order produce the same [`ModelId`].
//!
//! # Determinism
//!
//! * [`ModelId`] is the SHA-256 digest of the canonical CBOR encoding
//!   of the sorted IR.
//! * Per-entity IDs ([`PrincipalId`], [`AttributeId`],
//!   [`RelationshipId`], [`ResourceId`], [`CapabilityId`]) are the
//!   first 16 bytes of a SHA-256 digest over a category-tagged canonical
//!   key string. The tag prefix (e.g. `"principal:"`) prevents
//!   accidental collisions between entities of different categories
//!   that happen to share a name.

#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ciborium::Value as CborValue;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use thiserror::Error;

// ─── Constants ────────────────────────────────────────────────────────────

/// Length of a [`ModelId`], in bytes. Full SHA-256 output width.
pub const MODEL_ID_LEN: usize = 32;

/// Length of a per-entity ID ([`PrincipalId`], [`AttributeId`],
/// [`RelationshipId`], [`ResourceId`], [`CapabilityId`]) in bytes.
/// A truncated SHA-256 digest — 128 bits are more than adequate for
/// intra-model identifier uniqueness, and short IDs keep on-wire
/// FortuneCookies compact.
pub const ENTITY_ID_LEN: usize = 16;

// ─── Model IDs ────────────────────────────────────────────────────────────

/// The 32-byte SHA-256 digest of a compiled model's canonical CBOR
/// encoding. Two source models with the same principals, attributes,
/// relationships, resources, and capabilities — regardless of the order
/// they were written in — produce the same `ModelId`.
///
/// FortuneCookies SHOULD reference this identifier so that the
/// interpretation of a capability cannot silently drift when the source
/// model is edited (FC-0031 §6, §35).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelId(pub [u8; MODEL_ID_LEN]);

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(f, "{:02x}", byte)?;
        }
        Ok(())
    }
}

impl fmt::Debug for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ModelId({})", self)
    }
}

impl Serialize for ModelId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ModelId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let mut buf = [0u8; MODEL_ID_LEN];
        hex::decode_to_slice(&s, &mut buf).map_err(serde::de::Error::custom)?;
        Ok(ModelId(buf))
    }
}

macro_rules! entity_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub [u8; ENTITY_ID_LEN]);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for byte in &self.0 {
                    write!(f, "{:02x}", byte)?;
                }
                Ok(())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                let mut buf = [0u8; ENTITY_ID_LEN];
                hex::decode_to_slice(&s, &mut buf).map_err(serde::de::Error::custom)?;
                Ok($name(buf))
            }
        }
    };
}

entity_id!(
    /// 16-byte truncated SHA-256 identifier of a principal type
    /// (FC-0031 §7). Derived from the canonical key
    /// `"principal:<name>"`.
    PrincipalId
);
entity_id!(
    /// 16-byte truncated SHA-256 identifier of an attribute definition
    /// (FC-0031 §8). Derived from the canonical key
    /// `"attribute:<principal>:<name>"`.
    AttributeId
);
entity_id!(
    /// 16-byte truncated SHA-256 identifier of a relationship
    /// definition (FC-0031 §9). Derived from the canonical key
    /// `"relationship:<name>"`.
    RelationshipId
);
entity_id!(
    /// 16-byte truncated SHA-256 identifier of a resource definition
    /// (FC-0031 §10). Derived from the canonical key
    /// `"resource:<name>"`.
    ResourceId
);
entity_id!(
    /// 16-byte truncated SHA-256 identifier of a capability definition
    /// (FC-0031 §11). Derived from the canonical key
    /// `"capability:<operation>"`, using the WIT-canonical operation
    /// string.
    CapabilityId
);

// ─── Canonical IR ─────────────────────────────────────────────────────────

/// Primitive attribute types (FC-0031 §8). The set is deliberately
/// small: complex application structures should be defined in WIT
/// rather than expanding this type system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttributeType {
    /// Boolean.
    Bool,
    /// UTF-8 string.
    String,
    /// Unsigned 64-bit integer.
    U64,
    /// Signed 64-bit integer.
    S64,
    /// RFC 3339 wall-clock instant.
    Datetime,
    /// Opaque byte string.
    Bytes,
    /// Reference to a principal identifier.
    Principal,
    /// Reference to a resource identifier.
    Resource,
}

impl AttributeType {
    /// The canonical string form used both for CBOR encoding and for
    /// human-facing surfaces.
    pub fn as_str(&self) -> &'static str {
        match self {
            AttributeType::Bool => "bool",
            AttributeType::String => "string",
            AttributeType::U64 => "u64",
            AttributeType::S64 => "s64",
            AttributeType::Datetime => "datetime",
            AttributeType::Bytes => "bytes",
            AttributeType::Principal => "principal",
            AttributeType::Resource => "resource",
        }
    }
}

/// A principal category (FC-0031 §7). The initial implementation
/// carries only the name; identity attributes attach separately (§8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalType {
    /// Category name, e.g. `"user"`, `"service"`, `"agent"`.
    pub name: String,
}

// ─── Issuance-rule AST (FC-0031 §43.1) ────────────────────────────────
//
// Phase 5 grammar — kept intentionally narrow per the spec's
// "do not expand the language without a demonstrated requirement."
// The AST lives in core so it can eventually feed the ModelId hash;
// today it is not yet folded into [`SecurityModel`]'s canonical CBOR
// (issuance-rule → ModelId binding is a follow-on decision). The
// evaluator lives in `security-model-iam` because it consumes an
// `IssuanceContext`.

/// Comparison operator used by [`IssuanceRule::Attribute`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompareOp {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Strictly less than. Meaningful for `U64`, `S64`, and
    /// [`RuleLiteral::Datetime`] pairs; every other pairing is an
    /// evaluator-side type error.
    Lt,
    /// Less than or equal.
    Le,
    /// Strictly greater than.
    Gt,
    /// Greater than or equal.
    Ge,
}

/// A rule-side literal. The variants are a narrow subset of what
/// [`AttributeType`] permits — the extras (Bytes, Principal,
/// Resource) grow on demand per the FC-0031 Phase 5 guidance.
///
/// # Serde tagging
///
/// Adjacent (`tag = "kind"`, `content = "value"`) so a tuple
/// variant carrying a primitive (`Bool(bool)`) survives the
/// round-trip through every serializer serde supports —
/// internal tagging refuses primitives on tuple newtype
/// variants. The on-wire form is `{"kind": "bool", "value":
/// true}`, unchanged from a reader's perspective.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum RuleLiteral {
    /// Boolean literal — compares against `AttributeValue::Bool`.
    Bool(bool),
    /// UTF-8 string literal — compares against
    /// `AttributeValue::String`.
    String(String),
    /// Unsigned 64-bit literal — compares against
    /// `AttributeValue::U64`.
    U64(u64),
    /// Signed 64-bit literal — compares against
    /// `AttributeValue::S64`.
    S64(i64),
    /// RFC-3339 datetime literal, string-encoded. Order comparisons
    /// (`Lt`/`Le`/`Gt`/`Ge`) are lexicographic on the string, which
    /// matches RFC-3339 ordering for well-formed values.
    Datetime(String),
}

impl RuleLiteral {
    /// The [`AttributeType`] the literal is comparable with.
    pub fn ty(&self) -> AttributeType {
        match self {
            RuleLiteral::Bool(_) => AttributeType::Bool,
            RuleLiteral::String(_) => AttributeType::String,
            RuleLiteral::U64(_) => AttributeType::U64,
            RuleLiteral::S64(_) => AttributeType::S64,
            RuleLiteral::Datetime(_) => AttributeType::Datetime,
        }
    }
}

/// FC-0031 §Phase 5 — an issuance-rule AST node.
///
/// The initial grammar covers `all`, `any`, `not`, attribute
/// comparison, relationship, predicate, and approval. Predicate
/// and approval carry only an opaque id in this phase; the
/// corresponding runtime hooks land in Phase 6 (Wasm predicate) and
/// Phase 9 (async approval). An evaluator that sees them without a
/// hook wired up SHOULD refuse the rule rather than silently accept
/// or deny.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum IssuanceRule {
    /// Conjunction — every child rule must evaluate to `true`.
    All {
        /// The child rules.
        children: Vec<IssuanceRule>,
    },
    /// Disjunction — at least one child rule must evaluate to `true`.
    Any {
        /// The child rules.
        children: Vec<IssuanceRule>,
    },
    /// Negation of the wrapped rule.
    Not {
        /// The inner rule.
        rule: Box<IssuanceRule>,
    },
    /// Attribute-vs-literal comparison. `attribute` is the attribute
    /// name on the principal being evaluated; the evaluator looks it
    /// up on the identity context and applies `op` between the
    /// resolved value and `value`.
    Attribute {
        /// The attribute name — resolved on the identity context's
        /// principal at evaluation time.
        attribute: String,
        /// Comparison operator.
        op: CompareOp,
        /// Right-hand-side literal.
        value: RuleLiteral,
    },
    /// Relationship claim — `name(current-principal, to)` must be
    /// present in the identity context. Currently only outgoing
    /// edges from the current principal are supported (matches
    /// [`security_model_iam::IdentityContext::has_relationship_to`]).
    Relationship {
        /// Relationship name — MUST match a model
        /// [`RelationshipDef`].
        name: String,
        /// The `to` endpoint (canonical `type:id` string).
        to: String,
    },
    /// Wasm-predicate reference. Opaque id in Phase 5; resolved by
    /// the Phase 6 predicate registry.
    Predicate {
        /// Predicate identifier — opaque at this layer.
        id: String,
    },
    /// Async-approval reference. Opaque id in Phase 5; resolved by
    /// the Phase 9 approval infrastructure.
    Approval {
        /// Approval identifier — opaque at this layer.
        id: String,
    },
}

impl IssuanceRule {
    /// Convenience — wrap the rule in a `Not`.
    pub fn not(self) -> Self {
        IssuanceRule::Not {
            rule: Box::new(self),
        }
    }

    /// Convenience — build an attribute-equality rule.
    pub fn attr_eq(attribute: impl Into<String>, value: RuleLiteral) -> Self {
        IssuanceRule::Attribute {
            attribute: attribute.into(),
            op: CompareOp::Eq,
            value,
        }
    }
}

// ─── Predicate specs (FC-0031 Phase 6) ────────────────────────────────
//
// A predicate is a Wasm component (or, in test / reference builds, a
// closure) that answers a single yes/no question about an issuance
// context. The specification below is deliberately runtime-agnostic:
// it carries just enough to identify a predicate, declare its
// import surface, and (optionally) authenticate its provenance.
// Actual execution lives in `security-model-iam::predicate` and,
// eventually, a `security-model-predicate-wasmos` adapter.

/// Length of a predicate content hash. SHA-256 output width — same
/// as [`MODEL_ID_LEN`], but the newtype is distinct so a caller
/// cannot accidentally cross the two.
pub const PREDICATE_CONTENT_HASH_LEN: usize = 32;

/// SHA-256 digest of a predicate component's canonical byte
/// representation. Provides the content-addressed identity FC-0031
/// §Phase 6 (`content identity`) requires — a runtime that resolves
/// a predicate by id checks the fetched bytes' hash matches this
/// value before executing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PredicateContentHash(pub [u8; PREDICATE_CONTENT_HASH_LEN]);

impl fmt::Display for PredicateContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(f, "{:02x}", byte)?;
        }
        Ok(())
    }
}

impl fmt::Debug for PredicateContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PredicateContentHash({})", self)
    }
}

impl Serialize for PredicateContentHash {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for PredicateContentHash {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let mut buf = [0u8; PREDICATE_CONTENT_HASH_LEN];
        hex::decode_to_slice(&s, &mut buf).map_err(serde::de::Error::custom)?;
        Ok(PredicateContentHash(buf))
    }
}

/// A COSE-style signature over a predicate's canonical bytes.
///
/// Kept as an opaque `(algorithm, signature)` pair so the model
/// layer never needs to know how a signer is materialised —
/// upstream verification code (fc-signature, fc-verify) does the
/// crypto. FC-0031 §Phase 6 `signature verification` is exactly this
/// upstream check.
///
/// A predicate MAY omit its signature only if the caller is running
/// in a test / fixture context (the reference registry in
/// `security-model-iam` accepts unsigned predicates). Production
/// registries MUST require a signature and reject unsigned specs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateSignature {
    /// The COSE algorithm identifier (`EdDSA`, `ES256`, `ES384`,
    /// `PS256`). Named as text rather than as an enum so this
    /// crate stays free of the fc-signature dep.
    pub algorithm: String,
    /// The signer principal in canonical `type:id` form (e.g.
    /// `did:web:auth.example.com`).
    pub signer: String,
    /// Signature bytes.
    pub signature: Vec<u8>,
}

/// Declaration of a single predicate.
///
/// Serves three roles at once:
///
/// 1. **Identity** — `id` is the model-facing name; `content_hash`
///    is the content-addressed hash a runtime uses to verify the
///    bytes it fetched match this declaration.
/// 2. **Import declaration** — `imports` names every WIT interface
///    the predicate is allowed to import. A component whose actual
///    imports exceed this list MUST be rejected by the runtime
///    before it runs — this is the FC-0031 §Phase 6 `import
///    declaration` guarantee, and the reason a security-model
///    author can audit "what does this predicate consult" without
///    reading the Wasm.
/// 3. **Provenance** — optional signature; see [`PredicateSignature`].
///
/// The predicate WIT surface itself is fixed by FC-0031 §Phase 6
/// (documented in `security-model-iam::predicate`); this spec does
/// not re-declare it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateSpec {
    /// Model-facing identifier. This is what an
    /// [`IssuanceRule::Predicate`] refers to.
    pub id: String,
    /// SHA-256 of the predicate component's canonical bytes.
    pub content_hash: PredicateContentHash,
    /// Import declaration — the WIT interfaces the predicate is
    /// allowed to consult. An empty list means "pure computation
    /// over the [`IssuanceContext`] alone."
    pub imports: Vec<String>,
    /// Optional signature over the predicate bytes.
    pub signature: Option<PredicateSignature>,
}

impl PredicateSpec {
    /// Convenience — an unsigned pure-computation spec.
    pub fn pure(id: impl Into<String>, content_hash: PredicateContentHash) -> Self {
        Self {
            id: id.into(),
            content_hash,
            imports: Vec::new(),
            signature: None,
        }
    }

    /// True iff the spec declares a signature. Registries in
    /// production mode should reject specs where this is `false`.
    pub fn is_signed(&self) -> bool {
        self.signature.is_some()
    }
}

/// A typed attribute on a principal category (FC-0031 §8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeDef {
    /// Principal category the attribute is defined on.
    pub principal: String,
    /// Attribute name, unique within the principal category.
    pub name: String,
    /// Attribute value type.
    pub ty: AttributeType,
}

/// A named relationship between principals and/or resources
/// (FC-0031 §9). Relationships are meaningful predicates; they do not
/// themselves grant authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipDef {
    /// Relationship name, e.g. `"member-of"`, `"owns"`, `"acts-for"`.
    pub name: String,
    /// Endpoint category the relationship originates at. MUST be a
    /// defined principal or resource name.
    pub from: String,
    /// Endpoint category the relationship terminates at. MUST be a
    /// defined principal or resource name.
    pub to: String,
}

/// A protected resource declaration (FC-0031 §10). The `wit_type`
/// links the resource back to the WIT identifier used as its
/// capability-bearing argument; WIT parsing itself is Phase 2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceDef {
    /// Resource name, e.g. `"repository"`.
    pub name: String,
    /// WIT type identity, e.g.
    /// `"tegmentum:git/types.repository-id"` — treated opaquely in
    /// Phase 1.
    pub wit_type: String,
}

/// A capability definition (FC-0031 §11). Capabilities are the
/// on-the-wire authority vocabulary; each one names a WIT operation
/// and, optionally, the operation parameter that carries the protected
/// resource identifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDef {
    /// WIT-canonical operation string,
    /// e.g. `"tegmentum:git/repository.write"`.
    pub operation: String,
    /// Name of the WIT parameter that identifies the protected
    /// resource. `None` for capabilities that are not
    /// resource-scoped (e.g. namespace-wide administrative
    /// operations).
    pub resource_parameter: Option<String>,
}

/// The canonical intermediate representation of a security model
/// (FC-0031 §23). This is what the compiler produces from source
/// artefacts and what the [`ModelId`] hash is computed over.
///
/// Later phases add issuance rules, capability sets, delegation
/// policy, and predicate identities — all deliberately absent here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityModel {
    /// Model namespace, e.g. `"ai.tegmentum.git"` (FC-0031 §6).
    pub namespace: String,
    /// Model version, e.g. `"1.0.0"` (FC-0031 §6).
    pub version: String,
    /// Principal categories (FC-0031 §7).
    pub principals: Vec<PrincipalType>,
    /// Typed attributes on principals (FC-0031 §8).
    pub attributes: Vec<AttributeDef>,
    /// Named relationships (FC-0031 §9).
    pub relationships: Vec<RelationshipDef>,
    /// Protected resource declarations (FC-0031 §10).
    pub resources: Vec<ResourceDef>,
    /// Capability definitions (FC-0031 §11).
    pub capabilities: Vec<CapabilityDef>,
}

/// Pre-validation source that the compiler consumes. Phase 1 wraps a
/// [`SecurityModel`] directly; Phase 2 will add real deserialisation
/// from TOML and WIT extraction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSource {
    /// The source security model, prior to canonicalisation.
    pub model: SecurityModel,
}

/// The output of [`compile`]. Carries the sorted canonical source, its
/// content-addressed [`ModelId`], and the stable per-entity IDs the
/// FortuneCookie encoder will reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledModel {
    /// The canonical (sorted) source model.
    pub source: SecurityModel,
    /// SHA-256 digest of the canonical CBOR encoding.
    pub id: ModelId,
    /// Principal name → stable ID.
    pub principal_ids: BTreeMap<String, PrincipalId>,
    /// `(principal, attribute name)` → stable ID.
    #[serde(with = "attribute_ids_serde")]
    pub attribute_ids: BTreeMap<(String, String), AttributeId>,
    /// Relationship name → stable ID.
    pub relationship_ids: BTreeMap<String, RelationshipId>,
    /// Resource name → stable ID.
    pub resource_ids: BTreeMap<String, ResourceId>,
    /// WIT-canonical operation string → stable ID.
    pub capability_ids: BTreeMap<String, CapabilityId>,
}

impl CompiledModel {
    /// FC-0031 §6 lookup — resolve a WIT-canonical operation string
    /// into its stable [`CapabilityId`], or `None` if the operation
    /// isn't in the model. FortuneCookie integrations use this to
    /// check whether a capability's declared operation is grounded in
    /// the security model whose identity the token carries.
    pub fn capability_id(&self, operation: &str) -> Option<&CapabilityId> {
        self.capability_ids.get(operation)
    }

    /// FC-0031 §6 lookup — resolve a principal-type name into its
    /// stable [`PrincipalId`]. `None` if the type isn't in the model.
    pub fn principal_id(&self, name: &str) -> Option<&PrincipalId> {
        self.principal_ids.get(name)
    }

    /// FC-0031 §6 lookup — resolve a relationship name into its
    /// stable [`RelationshipId`].
    pub fn relationship_id(&self, name: &str) -> Option<&RelationshipId> {
        self.relationship_ids.get(name)
    }

    /// FC-0031 §6 lookup — resolve a resource-type name into its
    /// stable [`ResourceId`].
    pub fn resource_id(&self, name: &str) -> Option<&ResourceId> {
        self.resource_ids.get(name)
    }

    /// FC-0031 §6 lookup — resolve `(principal, attribute)` into its
    /// stable [`AttributeId`].
    pub fn attribute_id(
        &self,
        principal: &str,
        attribute: &str,
    ) -> Option<&AttributeId> {
        self.attribute_ids
            .get(&(principal.to_owned(), attribute.to_owned()))
    }

    /// Assert that every capability named in `operations` is grounded
    /// in this model. Returns the first missing operation, if any.
    /// Callers who take arbitrary capability strings from an
    /// untrusted source (a delegated FortuneCookie, an external
    /// service) use this before treating the strings as authority.
    pub fn verify_operations<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        operations: I,
    ) -> Result<(), String> {
        for op in operations {
            let s = op.as_ref();
            if !self.capability_ids.contains_key(s) {
                return Err(s.to_owned());
            }
        }
        Ok(())
    }
}

// serde helper: JSON objects require string keys, so serialise the
// `(String, String)` attribute-ID map as a Vec of records. This keeps
// `CompiledModel` fully round-trippable through serde_json without
// giving up the ergonomic in-memory `BTreeMap` shape.
mod attribute_ids_serde {
    use super::{AttributeId, BTreeMap, Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Entry {
        principal: String,
        name: String,
        id: AttributeId,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(String, String), AttributeId>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let list: Vec<Entry> = map
            .iter()
            .map(|((p, n), id)| Entry {
                principal: p.clone(),
                name: n.clone(),
                id: *id,
            })
            .collect();
        list.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(String, String), AttributeId>, D::Error> {
        let list: Vec<Entry> = Vec::deserialize(deserializer)?;
        Ok(list
            .into_iter()
            .map(|e| ((e.principal, e.name), e.id))
            .collect())
    }
}

// ─── Errors ───────────────────────────────────────────────────────────────

/// Errors reported by [`compile`]. Phase 1 covers only the checks the
/// canonical-model pass can perform without WIT resolution or predicate
/// evaluation; the broader static-validation list (§42) lands in later
/// phases.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CompileError {
    /// An attribute references a principal category that is not
    /// defined in the same model.
    #[error("attribute `{attribute}` references unknown principal `{principal}`")]
    UnknownPrincipal {
        /// The attribute name in `<principal>.<name>` form.
        attribute: String,
        /// The referenced principal name.
        principal: String,
    },
    /// A relationship endpoint (`from` or `to`) names neither a
    /// defined principal nor a defined resource.
    #[error("relationship `{relationship}` has unknown endpoint `{endpoint}`")]
    UnknownRelationshipEndpoint {
        /// The relationship name.
        relationship: String,
        /// The endpoint name that failed to resolve.
        endpoint: String,
    },
    /// A capability's `resource_parameter` names a resource that is
    /// not declared in the model.
    #[error(
        "capability `{capability}` binds resource parameter to unknown resource `{resource_parameter}`"
    )]
    UnknownResource {
        /// The capability's operation string.
        capability: String,
        /// The referenced resource name.
        resource_parameter: String,
    },
    /// Two entries in the same category share a natural key. §42
    /// forbids duplicate canonical identifiers.
    #[error("duplicate name in category `{category}`: `{name}`")]
    DuplicateName {
        /// The category the duplicate was found in (`"principal"`,
        /// `"attribute"`, `"relationship"`, `"resource"`, or
        /// `"capability"`).
        category: &'static str,
        /// The colliding natural key.
        name: String,
    },
}

// ─── Compilation ──────────────────────────────────────────────────────────

/// Compile a source security model into its canonical form and derive
/// its stable identifiers.
///
/// The function is deterministic: two [`ModelSource`] values whose
/// category vectors differ only in order produce byte-identical
/// [`CompiledModel`] outputs.
///
/// # Errors
///
/// See [`CompileError`]. Compilation halts on the first error;
/// exhaustive error reporting is a later-phase concern.
pub fn compile(input: &ModelSource) -> Result<CompiledModel, CompileError> {
    // Clone once; canonicalisation is a pure transformation of the
    // source, and downstream callers keep the original.
    let mut source = input.model.clone();

    // 1. Sort every category by its natural key. Sorting first means
    //    duplicate detection can be a single adjacent-pair scan.
    source.principals.sort_by(|a, b| a.name.cmp(&b.name));
    source.attributes.sort_by(|a, b| {
        a.principal
            .cmp(&b.principal)
            .then_with(|| a.name.cmp(&b.name))
    });
    source.relationships.sort_by(|a, b| a.name.cmp(&b.name));
    source.resources.sort_by(|a, b| a.name.cmp(&b.name));
    source
        .capabilities
        .sort_by(|a, b| a.operation.cmp(&b.operation));

    // 2. Duplicate detection per category. Adjacent scan post-sort.
    check_dup_principals(&source.principals)?;
    check_dup_attributes(&source.attributes)?;
    check_dup_relationships(&source.relationships)?;
    check_dup_resources(&source.resources)?;
    check_dup_capabilities(&source.capabilities)?;

    // 3-5. Cross-reference validation. Names of both categories go
    //      into a single "known endpoint" set for §9's shared
    //      principal/resource endpoint semantics.
    let principal_names: BTreeSet<&str> =
        source.principals.iter().map(|p| p.name.as_str()).collect();
    let resource_names: BTreeSet<&str> = source.resources.iter().map(|r| r.name.as_str()).collect();
    let endpoint_names: BTreeSet<&str> = principal_names
        .iter()
        .chain(resource_names.iter())
        .copied()
        .collect();

    for attr in &source.attributes {
        if !principal_names.contains(attr.principal.as_str()) {
            return Err(CompileError::UnknownPrincipal {
                attribute: format!("{}.{}", attr.principal, attr.name),
                principal: attr.principal.clone(),
            });
        }
    }

    for rel in &source.relationships {
        if !endpoint_names.contains(rel.from.as_str()) {
            return Err(CompileError::UnknownRelationshipEndpoint {
                relationship: rel.name.clone(),
                endpoint: rel.from.clone(),
            });
        }
        if !endpoint_names.contains(rel.to.as_str()) {
            return Err(CompileError::UnknownRelationshipEndpoint {
                relationship: rel.name.clone(),
                endpoint: rel.to.clone(),
            });
        }
    }

    for cap in &source.capabilities {
        if let Some(resource) = &cap.resource_parameter {
            if !resource_names.contains(resource.as_str()) {
                return Err(CompileError::UnknownResource {
                    capability: cap.operation.clone(),
                    resource_parameter: resource.clone(),
                });
            }
        }
    }

    // 6-7. Canonical CBOR + SHA-256 → ModelId.
    let cbor = encode_canonical_cbor(&source);
    let mut cbor_bytes = Vec::new();
    ciborium::ser::into_writer(&cbor, &mut cbor_bytes)
        .expect("canonical CBOR encoding never fails for owned Value");
    let mut hasher = Sha256::new();
    hasher.update(&cbor_bytes);
    let digest: [u8; 32] = hasher.finalize().into();
    let id = ModelId(digest);

    // 8. Per-entity IDs from category-tagged canonical keys.
    let principal_ids: BTreeMap<String, PrincipalId> = source
        .principals
        .iter()
        .map(|p| {
            (
                p.name.clone(),
                PrincipalId(entity_id_hash(&format!("principal:{}", p.name))),
            )
        })
        .collect();

    let attribute_ids: BTreeMap<(String, String), AttributeId> = source
        .attributes
        .iter()
        .map(|a| {
            (
                (a.principal.clone(), a.name.clone()),
                AttributeId(entity_id_hash(&format!(
                    "attribute:{}:{}",
                    a.principal, a.name
                ))),
            )
        })
        .collect();

    let relationship_ids: BTreeMap<String, RelationshipId> = source
        .relationships
        .iter()
        .map(|r| {
            (
                r.name.clone(),
                RelationshipId(entity_id_hash(&format!("relationship:{}", r.name))),
            )
        })
        .collect();

    let resource_ids: BTreeMap<String, ResourceId> = source
        .resources
        .iter()
        .map(|r| {
            (
                r.name.clone(),
                ResourceId(entity_id_hash(&format!("resource:{}", r.name))),
            )
        })
        .collect();

    let capability_ids: BTreeMap<String, CapabilityId> = source
        .capabilities
        .iter()
        .map(|c| {
            (
                c.operation.clone(),
                CapabilityId(entity_id_hash(&format!("capability:{}", c.operation))),
            )
        })
        .collect();

    Ok(CompiledModel {
        source,
        id,
        principal_ids,
        attribute_ids,
        relationship_ids,
        resource_ids,
        capability_ids,
    })
}

fn entity_id_hash(canonical_key: &str) -> [u8; ENTITY_ID_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(canonical_key.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; ENTITY_ID_LEN];
    out.copy_from_slice(&digest[..ENTITY_ID_LEN]);
    out
}

// ─── Duplicate detection ──────────────────────────────────────────────────

fn check_dup_principals(items: &[PrincipalType]) -> Result<(), CompileError> {
    for pair in items.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(CompileError::DuplicateName {
                category: "principal",
                name: pair[0].name.clone(),
            });
        }
    }
    Ok(())
}

fn check_dup_attributes(items: &[AttributeDef]) -> Result<(), CompileError> {
    for pair in items.windows(2) {
        if pair[0].principal == pair[1].principal && pair[0].name == pair[1].name {
            return Err(CompileError::DuplicateName {
                category: "attribute",
                name: format!("{}.{}", pair[0].principal, pair[0].name),
            });
        }
    }
    Ok(())
}

fn check_dup_relationships(items: &[RelationshipDef]) -> Result<(), CompileError> {
    for pair in items.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(CompileError::DuplicateName {
                category: "relationship",
                name: pair[0].name.clone(),
            });
        }
    }
    Ok(())
}

fn check_dup_resources(items: &[ResourceDef]) -> Result<(), CompileError> {
    for pair in items.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(CompileError::DuplicateName {
                category: "resource",
                name: pair[0].name.clone(),
            });
        }
    }
    Ok(())
}

fn check_dup_capabilities(items: &[CapabilityDef]) -> Result<(), CompileError> {
    for pair in items.windows(2) {
        if pair[0].operation == pair[1].operation {
            return Err(CompileError::DuplicateName {
                category: "capability",
                name: pair[0].operation.clone(),
            });
        }
    }
    Ok(())
}

// ─── Canonical CBOR encoding ──────────────────────────────────────────────

fn text(s: &str) -> CborValue {
    CborValue::Text(s.to_string())
}

/// Sort map entries by bytewise-lexicographic order of each key's
/// canonical CBOR encoding (RFC 8949 §4.2.1, mirroring the pattern
/// used in `fc-manifest`).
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

fn principal_to_cbor(p: &PrincipalType) -> CborValue {
    sort_map(vec![(text("name"), text(&p.name))])
}

fn attribute_to_cbor(a: &AttributeDef) -> CborValue {
    sort_map(vec![
        (text("principal"), text(&a.principal)),
        (text("name"), text(&a.name)),
        (text("type"), text(a.ty.as_str())),
    ])
}

fn relationship_to_cbor(r: &RelationshipDef) -> CborValue {
    sort_map(vec![
        (text("name"), text(&r.name)),
        (text("from"), text(&r.from)),
        (text("to"), text(&r.to)),
    ])
}

fn resource_to_cbor(r: &ResourceDef) -> CborValue {
    sort_map(vec![
        (text("name"), text(&r.name)),
        (text("wit-type"), text(&r.wit_type)),
    ])
}

fn capability_to_cbor(c: &CapabilityDef) -> CborValue {
    let mut entries: Vec<(CborValue, CborValue)> =
        vec![(text("operation"), text(&c.operation))];
    if let Some(rp) = &c.resource_parameter {
        entries.push((text("resource-parameter"), text(rp)));
    }
    sort_map(entries)
}

/// Emit the canonical CBOR `Value` for a *pre-sorted* [`SecurityModel`].
/// Callers must have sorted every category vector already; this
/// function only lays out the on-wire shape.
fn encode_canonical_cbor(m: &SecurityModel) -> CborValue {
    sort_map(vec![
        (text("namespace"), text(&m.namespace)),
        (text("version"), text(&m.version)),
        (
            text("principals"),
            CborValue::Array(m.principals.iter().map(principal_to_cbor).collect()),
        ),
        (
            text("attributes"),
            CborValue::Array(m.attributes.iter().map(attribute_to_cbor).collect()),
        ),
        (
            text("relationships"),
            CborValue::Array(m.relationships.iter().map(relationship_to_cbor).collect()),
        ),
        (
            text("resources"),
            CborValue::Array(m.resources.iter().map(resource_to_cbor).collect()),
        ),
        (
            text("capabilities"),
            CborValue::Array(m.capabilities.iter().map(capability_to_cbor).collect()),
        ),
    ])
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_model() -> ModelSource {
        ModelSource {
            model: SecurityModel {
                namespace: "ai.tegmentum.git".into(),
                version: "1.0.0".into(),
                principals: vec![],
                attributes: vec![],
                relationships: vec![],
                resources: vec![],
                capabilities: vec![],
            },
        }
    }

    fn git_model() -> ModelSource {
        ModelSource {
            model: SecurityModel {
                namespace: "ai.tegmentum.git".into(),
                version: "1.0.0".into(),
                principals: vec![
                    PrincipalType { name: "user".into() },
                    PrincipalType { name: "agent".into() },
                ],
                attributes: vec![
                    AttributeDef {
                        principal: "user".into(),
                        name: "department".into(),
                        ty: AttributeType::String,
                    },
                    AttributeDef {
                        principal: "user".into(),
                        name: "employment-status".into(),
                        ty: AttributeType::String,
                    },
                ],
                relationships: vec![
                    RelationshipDef {
                        name: "owns".into(),
                        from: "user".into(),
                        to: "repository".into(),
                    },
                    RelationshipDef {
                        name: "acts-for".into(),
                        from: "agent".into(),
                        to: "user".into(),
                    },
                ],
                resources: vec![ResourceDef {
                    name: "repository".into(),
                    wit_type: "tegmentum:git/types.repository-id".into(),
                }],
                capabilities: vec![
                    CapabilityDef {
                        operation: "tegmentum:git/repository.write".into(),
                        resource_parameter: Some("repository".into()),
                    },
                    CapabilityDef {
                        operation: "tegmentum:git/repository.read".into(),
                        resource_parameter: Some("repository".into()),
                    },
                ],
            },
        }
    }

    #[test]
    fn compile_empty_model_produces_stable_hash() {
        let first = compile(&empty_model()).expect("compile ok");
        let second = compile(&empty_model()).expect("compile ok");
        assert_eq!(first.id, second.id);
        // A well-known value would ossify the encoding prematurely;
        // just check the digest is populated and 32 bytes wide.
        assert_eq!(first.id.0.len(), MODEL_ID_LEN);
        assert!(first.id.0.iter().any(|b| *b != 0));
    }

    #[test]
    fn compile_orders_categories_canonically() {
        let mut a = git_model();
        // Deliberately reversed input order for every category.
        a.model.principals.reverse();
        a.model.attributes.reverse();
        a.model.relationships.reverse();
        a.model.capabilities.reverse();

        let mut b = git_model();
        b.model.principals.sort_by(|x, y| y.name.cmp(&x.name));
        b.model.capabilities.sort_by(|x, y| x.operation.cmp(&y.operation));

        let compiled_a = compile(&a).expect("compile ok");
        let compiled_b = compile(&b).expect("compile ok");
        assert_eq!(
            compiled_a.id, compiled_b.id,
            "vector order must not affect the compiled model ID"
        );
        assert_eq!(
            compiled_a.source, compiled_b.source,
            "sorted source vectors must be byte-equal"
        );
        // And the sort really did happen.
        assert_eq!(
            compiled_a
                .source
                .principals
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["agent", "user"],
        );
        assert_eq!(
            compiled_a
                .source
                .capabilities
                .iter()
                .map(|c| c.operation.as_str())
                .collect::<Vec<_>>(),
            vec![
                "tegmentum:git/repository.read",
                "tegmentum:git/repository.write",
            ],
        );
    }

    #[test]
    fn compile_derives_stable_per_entity_ids() {
        let first = compile(&git_model()).expect("compile ok");
        let second = compile(&git_model()).expect("compile ok");
        assert_eq!(first.principal_ids, second.principal_ids);
        assert_eq!(first.attribute_ids, second.attribute_ids);
        assert_eq!(first.relationship_ids, second.relationship_ids);
        assert_eq!(first.resource_ids, second.resource_ids);
        assert_eq!(first.capability_ids, second.capability_ids);

        // Per-entity IDs must match the documented canonical-key form.
        let expected_user = {
            let mut h = Sha256::new();
            h.update(b"principal:user");
            let d = h.finalize();
            let mut out = [0u8; ENTITY_ID_LEN];
            out.copy_from_slice(&d[..ENTITY_ID_LEN]);
            out
        };
        assert_eq!(first.principal_ids["user"].0, expected_user);

        let expected_attr = {
            let mut h = Sha256::new();
            h.update(b"attribute:user:department");
            let d = h.finalize();
            let mut out = [0u8; ENTITY_ID_LEN];
            out.copy_from_slice(&d[..ENTITY_ID_LEN]);
            out
        };
        assert_eq!(
            first.attribute_ids[&("user".to_string(), "department".to_string())].0,
            expected_attr
        );
    }

    #[test]
    fn compile_rejects_attribute_on_unknown_principal() {
        let mut src = git_model();
        src.model.attributes.push(AttributeDef {
            principal: "ghost".into(),
            name: "shoe-size".into(),
            ty: AttributeType::U64,
        });
        let err = compile(&src).unwrap_err();
        assert_eq!(
            err,
            CompileError::UnknownPrincipal {
                attribute: "ghost.shoe-size".into(),
                principal: "ghost".into(),
            }
        );
    }

    #[test]
    fn compile_rejects_relationship_endpoint_on_unknown_entity() {
        let mut src = git_model();
        src.model.relationships.push(RelationshipDef {
            name: "haunts".into(),
            from: "ghost".into(),
            to: "user".into(),
        });
        let err = compile(&src).unwrap_err();
        assert_eq!(
            err,
            CompileError::UnknownRelationshipEndpoint {
                relationship: "haunts".into(),
                endpoint: "ghost".into(),
            }
        );

        // And the `to` side.
        let mut src2 = git_model();
        src2.model.relationships.push(RelationshipDef {
            name: "haunts".into(),
            from: "user".into(),
            to: "ghost".into(),
        });
        let err2 = compile(&src2).unwrap_err();
        assert_eq!(
            err2,
            CompileError::UnknownRelationshipEndpoint {
                relationship: "haunts".into(),
                endpoint: "ghost".into(),
            }
        );
    }

    #[test]
    fn compile_rejects_capability_bound_to_unknown_resource() {
        let mut src = git_model();
        src.model.capabilities.push(CapabilityDef {
            operation: "tegmentum:git/anthology.publish".into(),
            resource_parameter: Some("anthology".into()),
        });
        let err = compile(&src).unwrap_err();
        assert_eq!(
            err,
            CompileError::UnknownResource {
                capability: "tegmentum:git/anthology.publish".into(),
                resource_parameter: "anthology".into(),
            }
        );
    }

    #[test]
    fn compile_rejects_duplicate_principal_name() {
        let mut src = git_model();
        src.model.principals.push(PrincipalType { name: "user".into() });
        let err = compile(&src).unwrap_err();
        assert_eq!(
            err,
            CompileError::DuplicateName {
                category: "principal",
                name: "user".into(),
            }
        );
    }

    #[test]
    fn model_id_changes_when_principal_added() {
        let base = compile(&git_model()).expect("compile ok");
        let mut extended = git_model();
        extended.model.principals.push(PrincipalType {
            name: "service".into(),
        });
        let extended = compile(&extended).expect("compile ok");
        assert_ne!(
            base.id, extended.id,
            "adding a principal must change the ModelId"
        );
    }

    #[test]
    fn compiled_model_round_trips_through_serde_json() {
        let compiled = compile(&git_model()).expect("compile ok");
        let json = serde_json::to_string(&compiled).expect("serialize ok");
        let round_trip: CompiledModel =
            serde_json::from_str(&json).expect("deserialize ok");
        assert_eq!(compiled, round_trip);
    }

    // Additional coverage: a relationship endpoint that references a
    // resource (not a principal) is accepted, mirroring §9's shared
    // principal/resource endpoint semantics.
    #[test]
    fn compile_accepts_relationship_endpoint_on_resource() {
        let src = git_model();
        let compiled = compile(&src).expect("compile ok");
        assert!(compiled.relationship_ids.contains_key("owns"));
        assert!(compiled.relationship_ids.contains_key("acts-for"));
    }

    // Additional coverage: capabilities without a resource parameter
    // (e.g. namespace-wide admin operations) compile cleanly.
    #[test]
    fn compile_accepts_capability_without_resource_parameter() {
        let mut src = git_model();
        src.model.capabilities.push(CapabilityDef {
            operation: "tegmentum:git/admin.audit".into(),
            resource_parameter: None,
        });
        let compiled = compile(&src).expect("compile ok");
        assert!(compiled
            .capability_ids
            .contains_key("tegmentum:git/admin.audit"));
    }

    #[test]
    fn compiled_model_lookup_helpers_return_ids() {
        let src = git_model();
        let compiled = compile(&src).expect("compile ok");

        // Every declared entity is reachable through its lookup.
        assert!(compiled.principal_id("user").is_some());
        assert!(compiled.relationship_id("owns").is_some());
        assert!(compiled.resource_id("repository").is_some());
        assert!(compiled
            .capability_id("tegmentum:git/repository.read")
            .is_some());
        assert!(compiled
            .attribute_id("user", "department")
            .is_some());

        // Missing entities return None.
        assert!(compiled.principal_id("nope").is_none());
        assert!(compiled.capability_id("tegmentum:git/does.not.exist").is_none());
        assert!(compiled.attribute_id("user", "no-such").is_none());
    }

    #[test]
    fn verify_operations_flags_missing_capability() {
        let src = git_model();
        let compiled = compile(&src).expect("compile ok");

        // All grounded — returns Ok.
        assert!(compiled
            .verify_operations([
                "tegmentum:git/repository.read",
                "tegmentum:git/repository.write",
            ])
            .is_ok());

        // First missing operation surfaces as the Err payload.
        let err = compiled
            .verify_operations([
                "tegmentum:git/repository.read",
                "tegmentum:git/rogue.write",
            ])
            .expect_err("rogue op flagged");
        assert_eq!(err, "tegmentum:git/rogue.write");
    }
}
