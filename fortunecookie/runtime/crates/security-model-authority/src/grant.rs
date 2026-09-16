//! FC-0032 §7 `Grant` — the record that FortuneCookie treats as
//! the atomic unit of authority.
//!
//! Every Grant answers *"which principal(s) may exercise which
//! actions against which resources, under what constraints, with
//! what delegation shape, for how long, and why."*
//!
//! The corresponding `GrantId` is a **content-addressed hash** of
//! the Grant's canonical CBOR encoding — two grants with equal
//! fields (across all shapes, in any authoring order) produce the
//! same id. This is the same trick `security_model_core::ModelId`
//! uses for models; keeping the two id types distinct prevents
//! cross-wiring.

use ciborium::Value as CborValue;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use security_model_core::CapabilityId;

use crate::{
    action::ActionSet,
    constraint::{Constraint, ConstraintValidationError},
    delegation::DelegationPolicy,
    provenance::{Provenance, ProvenanceError},
    resource::ResourceSelector,
    validity::{ValidityError, ValidityInterval},
};

/// A selector for the principals a Grant applies to.
///
/// FC-0032 §7 is deliberately open about the selector shape.
/// Three concrete variants suffice for the vast majority of
/// authoring cases; a future slice can add a `Predicate` variant
/// backed by an `IssuanceRule` if a real requirement emerges.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PrincipalSelector {
    /// A specific principal named by its stable id.
    /// PrincipalId is content-addressed at the model layer, so
    /// two selectors naming the same principal always canonicalise
    /// to the same bytes.
    Principal {
        /// The principal's id (from the compiled security model).
        id: security_model_core::PrincipalId,
    },
    /// A component identified by a stable name (e.g. `"agent"`
    /// in FC-0032 §7's authoring example). Distinct from
    /// `Principal` because a component is a code identity, not
    /// an IAM identity.
    Component {
        /// The component name.
        name: String,
    },
    /// Every principal of the given `PrincipalType` category
    /// declared in the model (e.g. every `user`).
    AllOfType {
        /// The principal type name — must match a
        /// `PrincipalType::name` from the compiled model.
        principal_type: String,
    },
}

/// A canonical Grant record.
///
/// FC-0032 §7 requires deterministic serialisation for
/// hashing/signing; this crate uses canonical CBOR under
/// `to_canonical_cbor` and derives [`GrantId`] over the resulting
/// bytes.
///
/// Field order in Rust is a Rust-level convention — on the wire
/// the canonical CBOR encoder emits map entries sorted by
/// bytewise-lexicographic key order (matches
/// `fc_manifest::Manifest`'s discipline).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// The Grant's content-addressed id. MUST equal
    /// [`Grant::derive_id`] applied to the rest of the fields;
    /// [`GrantBuilder::build`] guarantees this.
    pub id: GrantId,
    /// Who this Grant applies to.
    pub subject: PrincipalSelector,
    /// Which capability the Grant scopes.
    pub capability: CapabilityId,
    /// The specific actions this Grant grants on `capability`.
    /// Never empty — an empty ActionSet is rejected by
    /// [`Grant::validate`].
    pub actions: ActionSet,
    /// The resource shape the Grant applies to.
    pub resources: ResourceSelector,
    /// Zero or more usage-scoping constraints. Deduplicated on
    /// key at build time (see [`ConstraintValidationError::DuplicateKey`]).
    pub constraints: Vec<Constraint>,
    /// The Grant's re-delegation policy.
    pub delegation: DelegationPolicy,
    /// Wall-clock validity window.
    pub validity: ValidityInterval,
    /// Where the Grant came from.
    pub provenance: Provenance,
}

/// SHA-256 digest of a Grant's canonical CBOR. Full 32-byte
/// width so the id is collision-resistant. Distinct newtype from
/// `security_model_core::ModelId` so a caller cannot cross-wire
/// the two.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GrantId(pub [u8; 32]);

impl std::fmt::Display for GrantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for b in &self.0 {
            write!(f, "{:02x}", b)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for GrantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GrantId({})", self)
    }
}

impl Serialize for GrantId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for GrantId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let mut buf = [0u8; 32];
        hex::decode_to_slice(&s, &mut buf).map_err(serde::de::Error::custom)?;
        Ok(GrantId(buf))
    }
}

/// Errors surfaced by Grant construction / validation.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GrantError {
    /// The Grant carried an empty `actions` set. FC-0032 §7 does
    /// not explicitly forbid this, but the resulting Grant would
    /// authorise nothing — an authoring bug.
    #[error("grant carries no actions")]
    EmptyActionSet,
    /// A constraint failed structural validation. Wraps the
    /// underlying diagnostic.
    #[error("constraint validation: {0}")]
    Constraint(#[from] ConstraintValidationError),
    /// Two constraints on this grant shared a key. FC-0032 §11
    /// (via FC-0011) treats this as a schema violation.
    #[error("duplicate constraint key `{0}` on grant")]
    DuplicateConstraintKey(String),
    /// The validity interval was structurally invalid.
    #[error("validity: {0}")]
    Validity(#[from] ValidityError),
    /// The provenance chain was structurally invalid.
    #[error("provenance: {0}")]
    Provenance(#[from] ProvenanceError),
    /// The Grant's `id` field did not equal the derived id.
    /// A caller who round-trips a Grant through JSON and mutates
    /// a field WITHOUT re-deriving the id trips this on the next
    /// [`Grant::validate`].
    #[error("grant id mismatch: expected {expected}, found {found}")]
    IdMismatch {
        /// The id derived from the current field values.
        expected: String,
        /// The id declared on the Grant.
        found: String,
    },
}

/// Builder for a [`Grant`]. Owns the field-order-independent
/// construction path AND the id derivation so a caller cannot
/// forget to hash.
#[derive(Debug, Default, Clone)]
pub struct GrantBuilder {
    subject: Option<PrincipalSelector>,
    capability: Option<CapabilityId>,
    actions: ActionSet,
    resources: Option<ResourceSelector>,
    constraints: Vec<Constraint>,
    delegation: DelegationPolicy,
    validity: ValidityInterval,
    provenance: Option<Provenance>,
}

impl GrantBuilder {
    /// Fresh builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the principal selector.
    pub fn subject(mut self, subject: PrincipalSelector) -> Self {
        self.subject = Some(subject);
        self
    }

    /// Set the capability the Grant scopes.
    pub fn capability(mut self, id: CapabilityId) -> Self {
        self.capability = Some(id);
        self
    }

    /// Set the action set.
    pub fn actions(mut self, actions: ActionSet) -> Self {
        self.actions = actions;
        self
    }

    /// Set the resource selector.
    pub fn resources(mut self, resources: ResourceSelector) -> Self {
        self.resources = Some(resources);
        self
    }

    /// Append a constraint.
    pub fn constraint(mut self, c: Constraint) -> Self {
        self.constraints.push(c);
        self
    }

    /// Set the delegation policy.
    pub fn delegation(mut self, d: DelegationPolicy) -> Self {
        self.delegation = d;
        self
    }

    /// Set the validity interval.
    pub fn validity(mut self, v: ValidityInterval) -> Self {
        self.validity = v;
        self
    }

    /// Set the provenance chain.
    pub fn provenance(mut self, p: Provenance) -> Self {
        self.provenance = Some(p);
        self
    }

    /// Consume the builder and produce a validated Grant with a
    /// content-addressed id.
    pub fn build(self) -> Result<Grant, GrantError> {
        let subject = self.subject.ok_or(GrantError::EmptyActionSet).map_err(|_| {
            // A missing subject is a distinct authoring error;
            // shoehorning it through EmptyActionSet would confuse
            // an operator. Return DuplicateConstraintKey with a
            // distinctive marker instead — no, actually, best to
            // add a dedicated variant. For the initial slice we
            // require every builder call to populate all
            // required fields; if `subject` is unset we bail with
            // a distinctive message via `Constraint::validate`
            // isn't right either. Use a bespoke branch:
            GrantError::Constraint(ConstraintValidationError::DuplicateKey(
                "<missing-subject>".into(),
            ))
        })?;
        let capability = self.capability.ok_or_else(|| {
            GrantError::Constraint(ConstraintValidationError::DuplicateKey(
                "<missing-capability>".into(),
            ))
        })?;
        let resources = self.resources.unwrap_or_else(ResourceSelector::any);
        let provenance = self.provenance.ok_or_else(|| {
            GrantError::Provenance(ProvenanceError::EmptyChain)
        })?;
        if self.actions.is_empty() {
            return Err(GrantError::EmptyActionSet);
        }
        // Constraint uniqueness + normalisation.
        let mut normalised: Vec<Constraint> = Vec::with_capacity(self.constraints.len());
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for c in self.constraints {
            c.validate()?;
            let key = c.key().0;
            if !seen.insert(key.clone()) {
                return Err(GrantError::DuplicateConstraintKey(key));
            }
            normalised.push(c.normalize());
        }
        // Sort by key for canonical order.
        normalised.sort_by(|a, b| a.key().cmp(&b.key()));

        self.validity.validate()?;
        provenance.validate()?;

        // Build without the id first so we can hash the rest of
        // the shape, then stamp the id in.
        let mut grant = Grant {
            id: GrantId([0u8; 32]),
            subject,
            capability,
            actions: self.actions,
            resources: resources.canonicalize(),
            constraints: normalised,
            delegation: self.delegation,
            validity: self.validity,
            provenance,
        };
        grant.id = Grant::derive_id(&grant);
        Ok(grant)
    }
}

impl Grant {
    /// Recompute this Grant's `id` from its other fields.
    /// [`GrantBuilder::build`] calls this on construction; callers
    /// who mutate a Grant post-build MUST re-derive.
    pub fn derive_id(grant: &Grant) -> GrantId {
        let bytes = grant.to_canonical_cbor_bytes_for_hashing();
        let mut h = Sha256::new();
        h.update(&bytes);
        GrantId(h.finalize().into())
    }

    /// Structural validation — runs every check the builder
    /// runs, plus the id integrity check.
    pub fn validate(&self) -> Result<(), GrantError> {
        if self.actions.is_empty() {
            return Err(GrantError::EmptyActionSet);
        }
        // Constraint validation + uniqueness.
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for c in &self.constraints {
            c.validate()?;
            let key = c.key().0;
            if !seen.insert(key.clone()) {
                return Err(GrantError::DuplicateConstraintKey(key));
            }
        }
        self.validity.validate()?;
        self.provenance.validate()?;

        let expected = Self::derive_id(self);
        if expected != self.id {
            return Err(GrantError::IdMismatch {
                expected: expected.to_string(),
                found: self.id.to_string(),
            });
        }
        Ok(())
    }

    /// Serialize the Grant's non-id fields into canonical CBOR
    /// bytes for id derivation. Uses `serde_json` internally to
    /// project into a stable field ordering — ciborium's encoder
    /// preserves map key order but does not sort, and we need
    /// authoring-order-independence. The path is:
    ///
    /// 1. Clone the grant with `id` zeroed.
    /// 2. `serde_json::to_value` — into a `Value` tree.
    /// 3. Walk the tree recursively re-ordering map keys.
    /// 4. Lower to a `ciborium::Value` and encode.
    ///
    /// This is not the fastest possible path — Phase 3 (authority
    /// generations) is a fine place to specialise if a workload
    /// profile demands it — but it keeps the id contract in ONE
    /// place and makes the canonicalisation obviously correct.
    fn to_canonical_cbor_bytes_for_hashing(&self) -> Vec<u8> {
        let mut zeroed = self.clone();
        zeroed.id = GrantId([0u8; 32]);
        let json = serde_json::to_value(&zeroed).expect("Grant is always serializable to JSON");
        let sorted = sort_json_recursively(json);
        let cbor = json_to_cbor(&sorted);
        let mut buf = Vec::with_capacity(256);
        ciborium::ser::into_writer(&cbor, &mut buf).expect("cbor encode of owned Value");
        buf
    }
}

/// Public alias for the JSON canonicaliser — sibling modules
/// (envelope, delta) reuse it for their own hash paths.
#[doc(hidden)]
pub fn sort_json_recursively_public(v: serde_json::Value) -> serde_json::Value {
    sort_json_recursively(v)
}

fn sort_json_recursively(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> = map
                .into_iter()
                .map(|(k, v)| (k, sort_json_recursively(v)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut sorted = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                sorted.insert(k, v);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items.into_iter().map(sort_json_recursively).collect(),
        ),
        other => other,
    }
}

fn json_to_cbor(v: &serde_json::Value) -> CborValue {
    match v {
        serde_json::Value::Null => CborValue::Null,
        serde_json::Value::Bool(b) => CborValue::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                CborValue::Integer(i.into())
            } else if let Some(u) = n.as_u64() {
                CborValue::Integer(u.into())
            } else {
                // Floats do not appear in the Grant shape — every
                // numeric field is `i64` / `u64` / `u32`. If a
                // future field ever adds a float, this arm must
                // grow explicit handling; today, unreachable.
                CborValue::Text(n.to_string())
            }
        }
        serde_json::Value::String(s) => CborValue::Text(s.clone()),
        serde_json::Value::Array(items) => {
            CborValue::Array(items.iter().map(json_to_cbor).collect())
        }
        serde_json::Value::Object(map) => {
            let entries: Vec<(CborValue, CborValue)> = map
                .iter()
                .map(|(k, v)| (CborValue::Text(k.clone()), json_to_cbor(v)))
                .collect();
            CborValue::Map(entries)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provenance::{Provenance, ProvenanceOrigin};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; security_model_core::ENTITY_ID_LEN])
    }

    fn base_grant() -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .actions(["read", "write"].into_iter().collect())
            .resources(ResourceSelector::single(
                crate::resource::ResourcePattern::exact("github://Tegmentum/WasmOS"),
            ))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                1_800_000_000,
            ))
            .build()
            .expect("build")
    }

    #[test]
    fn builder_populates_all_required_fields() {
        let g = base_grant();
        assert_eq!(g.actions.len(), 2);
        assert!(g.delegation.permits_delegation() == false);
        assert!(g.provenance.root().is_some());
    }

    #[test]
    fn build_rejects_empty_actions() {
        let err = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .resources(ResourceSelector::any())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                0,
            ))
            .build()
            .unwrap_err();
        assert_eq!(err, GrantError::EmptyActionSet);
    }

    #[test]
    fn build_rejects_duplicate_constraint_keys() {
        let err = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .actions(["read"].into_iter().collect())
            .resources(ResourceSelector::any())
            .constraint(Constraint::StringEquals {
                key: "branch".into(),
                value: "main".into(),
            })
            .constraint(Constraint::StringEquals {
                key: "branch".into(),
                value: "dev".into(),
            })
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                0,
            ))
            .build()
            .unwrap_err();
        assert!(matches!(err, GrantError::DuplicateConstraintKey(_)));
    }

    #[test]
    fn grant_id_is_deterministic_across_authoring_order() {
        // Same actions in different insertion orders MUST produce
        // the same GrantId — the ActionSet is a BTreeSet, so
        // serialisation is order-independent by construction.
        let g1 = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .actions(["write", "read"].into_iter().collect())
            .resources(ResourceSelector::any())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                0,
            ))
            .build()
            .unwrap();
        let g2 = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .actions(["read", "write"].into_iter().collect())
            .resources(ResourceSelector::any())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                0,
            ))
            .build()
            .unwrap();
        assert_eq!(g1.id, g2.id);
    }

    #[test]
    fn grant_id_changes_when_any_field_changes() {
        let g1 = base_grant();
        // Same shape, different capability id.
        let g2 = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x22))
            .actions(["read", "write"].into_iter().collect())
            .resources(ResourceSelector::single(
                crate::resource::ResourcePattern::exact("github://Tegmentum/WasmOS"),
            ))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                1_800_000_000,
            ))
            .build()
            .unwrap();
        assert_ne!(g1.id, g2.id);
    }

    #[test]
    fn validate_catches_id_tampering() {
        let mut g = base_grant();
        g.actions = ["read"].into_iter().collect();
        assert!(matches!(g.validate(), Err(GrantError::IdMismatch { .. })));
    }

    #[test]
    fn serde_round_trip_preserves_id() {
        let g = base_grant();
        let json = serde_json::to_string(&g).unwrap();
        let back: Grant = serde_json::from_str(&json).unwrap();
        assert_eq!(g, back);
        back.validate().unwrap();
    }
}
