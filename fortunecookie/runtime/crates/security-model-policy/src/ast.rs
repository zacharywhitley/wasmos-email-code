//! Authoring-format AST — the shape a human authors and the
//! parser produces. Retains the field order + optional
//! decorations a canonical form would drop.

use serde::{Deserialize, Serialize};

use security_model_authority::{
    Constraint, DelegationPolicy, ResourceSelector, ValidityInterval,
};
use security_model_core::IssuanceRule;

/// A whole policy document. Composes:
///
/// - **grants** — one or more static grant declarations. Same
///   authoring shape FC-0032 §7's YAML example uses.
/// - **rules** — issuance rules the runtime evaluator consults
///   when deciding whether to mint a *new* grant on request.
/// - **metadata** — free-form key/value bag the author attaches
///   for provenance / labelling. Never load-bearing on
///   decisions; carried through canonicalisation so it survives
///   round-trips and audit exports.
///
/// Version is a monotonically-increasing integer the author
/// controls — a bump is a signal that downstream consumers
/// should re-verify.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyAst {
    /// Schema version. The current crate implements v1; any
    /// other value is rejected on parse.
    pub version: u32,
    /// Human-facing policy name. Distinct from the
    /// content-addressed PolicyId — a policy can be renamed
    /// without invalidating dependents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Free-form documentation. Never load-bearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Authoring-time metadata. Passed through canonicalisation
    /// unchanged.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub metadata: std::collections::BTreeMap<String, String>,
    /// Static grants declared by the policy.
    #[serde(default)]
    pub grants: Vec<GrantAst>,
    /// Issuance rules — consulted at capability-request time.
    #[serde(default)]
    pub rules: Vec<RuleAst>,
}

impl PolicyAst {
    /// The current supported schema version.
    pub const CURRENT_VERSION: u32 = 1;

    /// Fresh, empty v1 policy.
    pub fn new() -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            name: None,
            description: None,
            metadata: Default::default(),
            grants: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl Default for PolicyAst {
    fn default() -> Self {
        Self::new()
    }
}

/// One static grant declaration. This is the authoring shape —
/// [`security_model_authority::Grant`] is the canonical/hashed
/// shape [`crate::normalize`] converts into.
///
/// `capability` names an operation string (e.g. `"github.repository.read"`)
/// that a compiled model MUST ground to a
/// [`security_model_core::CapabilityId`] at validation time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantAst {
    /// The authoring-side name of the subject principal — a
    /// component name (e.g. `"agent"`), a principal category
    /// (`"user"`), or a specific principal id text
    /// (`"user:alice"`). Resolved at validation time.
    pub subject: String,
    /// Operation string — see the FC-0031 §Phase 2 canonical
    /// operation form (`namespace:package/interface.method@version`).
    /// Grounded via the compiled model's `capability_id`.
    pub capability: String,
    /// Actions to grant. Empty means "every action on the
    /// capability" (matches the "actions: [\"*\"]" YAML
    /// shorthand in FC-0032 §8).
    #[serde(default)]
    pub actions: Vec<String>,
    /// Resource selector. Serialised through
    /// `security_model_authority::ResourceSelector`.
    pub resources: ResourceSelector,
    /// Optional constraints.
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    /// Optional delegation policy. Default forbids delegation.
    #[serde(default)]
    pub delegation: DelegationPolicy,
    /// Optional validity window.
    #[serde(default)]
    pub validity: ValidityInterval,
}

/// One issuance rule declaration. Compact wrapper around the
/// existing [`IssuanceRule`] AST from `security-model-core` so
/// callers can reuse the Phase-5 evaluator directly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleAst {
    /// Rule id — free-form; unique within the policy.
    pub id: String,
    /// Optional documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The rule itself.
    pub rule: IssuanceRule,
}
