//! `NormalizedPolicy` — the canonical form. Semantic source of
//! truth for both RuntimeIR and SolverIR.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use security_model_authority::{
    Constraint, DelegationPolicy, ResourceSelector, ValidityInterval,
};
use security_model_core::{CapabilityId, IssuanceRule};

/// SHA-256 digest of a NormalizedPolicy's canonical CBOR. Used
/// wherever FC-0032 §28 wants a policy_hash — verification
/// evidence, audit records, cache keys.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PolicyId(pub [u8; 32]);

impl std::fmt::Display for PolicyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for b in &self.0 {
            write!(f, "{:02x}", b)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for PolicyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PolicyId({})", self)
    }
}

impl Serialize for PolicyId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for PolicyId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let mut buf = [0u8; 32];
        hex::decode_to_slice(&s, &mut buf).map_err(serde::de::Error::custom)?;
        Ok(PolicyId(buf))
    }
}

/// A canonicalised, model-grounded grant declaration. Sibling
/// shape to [`security_model_authority::Grant`] but retains only
/// the *policy* fields — a NormalizedGrant is a *rule* for
/// producing runtime grants, not a runtime grant itself.
///
/// The runtime evaluator lifts each NormalizedGrant into a full
/// `Grant` (with GrantId + provenance stamped) at issuance
/// time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedGrant {
    /// The grant's stable id (content-addressed hash of this
    /// record's canonical CBOR — same technique the Grant crate
    /// uses).
    pub id: PolicyId,
    /// Subject reference — free-form authoring string
    /// (component name, principal id text, or principal category)
    /// preserved for provenance. The runtime evaluator resolves
    /// this to a concrete PrincipalRef at issuance time.
    pub subject: String,
    /// Grounded capability id. The policy validator ensured this
    /// resolves in the model at compile time.
    pub capability: CapabilityId,
    /// Canonicalised action list (sorted + deduplicated).
    pub actions: Vec<String>,
    /// Canonicalised resource selector (sorted patterns).
    pub resources: ResourceSelector,
    /// Canonicalised constraint list (sorted by key,
    /// deduplicated).
    pub constraints: Vec<Constraint>,
    /// Delegation policy verbatim.
    pub delegation: DelegationPolicy,
    /// Validity interval verbatim.
    pub validity: ValidityInterval,
}

/// A canonicalised issuance rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedRule {
    /// Rule id verbatim (unique within the policy).
    pub id: String,
    /// The rule itself, canonicalised.
    pub rule: IssuanceRule,
}

/// The canonical form of a policy. Deterministic serialisation +
/// content-addressed [`PolicyId`]; two authoring-time-equivalent
/// policies produce byte-identical CBOR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedPolicy {
    /// Schema version (currently 1).
    pub version: u32,
    /// Content-addressed policy id. MUST equal
    /// [`NormalizedPolicy::derive_id`] over the rest of the
    /// fields; the normaliser guarantees this.
    pub id: PolicyId,
    /// Grants in canonical order (sorted by the grant's own
    /// content-addressed id).
    pub grants: Vec<NormalizedGrant>,
    /// Rules in canonical order (sorted by rule id).
    pub rules: Vec<NormalizedRule>,
    /// Metadata preserved from authoring (BTreeMap for
    /// deterministic order).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub metadata: std::collections::BTreeMap<String, String>,
}

impl NormalizedPolicy {
    /// Compute this policy's id from its other fields.
    pub fn derive_id(policy: &NormalizedPolicy) -> PolicyId {
        let mut clone = policy.clone();
        clone.id = PolicyId([0u8; 32]);
        let bytes = canonical_cbor(&clone);
        let mut h = Sha256::new();
        h.update(&bytes);
        PolicyId(h.finalize().into())
    }
}

/// Derive a NormalizedGrant's id from its other fields.
pub fn derive_normalized_grant_id(g: &NormalizedGrant) -> PolicyId {
    let mut clone = g.clone();
    clone.id = PolicyId([0u8; 32]);
    let bytes = canonical_cbor(&clone);
    let mut h = Sha256::new();
    h.update(&bytes);
    PolicyId(h.finalize().into())
}

fn canonical_cbor<T: Serialize>(value: &T) -> Vec<u8> {
    // Go directly through ciborium's serde adapter — the JSON
    // intermediate does not survive internally-tagged enum
    // variants with primitive newtype payloads
    // (`RuleLiteral::Bool(bool)`).
    let cbor: ciborium::Value = ciborium::value::Value::serialized(value)
        .expect("serializable through ciborium");
    let sorted = sort_cbor(cbor);
    let mut buf = Vec::new();
    ciborium::ser::into_writer(&sorted, &mut buf).expect("cbor encode");
    buf
}

/// Recursively re-sort every CBOR map's entries by
/// bytewise-lexicographic key order (matches
/// `fc_manifest::sort_map` discipline). Applied to the value
/// produced by ciborium's serde adapter so a Rust `HashMap`
/// canonicalises identically across allocations.
fn sort_cbor(v: ciborium::Value) -> ciborium::Value {
    match v {
        ciborium::Value::Map(entries) => {
            let mut sorted: Vec<(ciborium::Value, ciborium::Value)> = entries
                .into_iter()
                .map(|(k, v)| (sort_cbor(k), sort_cbor(v)))
                .collect();
            sorted.sort_by(|a, b| encoded_key_bytes(&a.0).cmp(&encoded_key_bytes(&b.0)));
            ciborium::Value::Map(sorted)
        }
        ciborium::Value::Array(items) => {
            ciborium::Value::Array(items.into_iter().map(sort_cbor).collect())
        }
        other => other,
    }
}

fn encoded_key_bytes(k: &ciborium::Value) -> Vec<u8> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(k, &mut buf).expect("key encoding");
    buf
}
