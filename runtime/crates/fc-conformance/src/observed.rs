//! Runtime observation types — the shape a
//! [`crate::ConformanceRuntime`] returns after driving one fixture.
//!
//! The types mirror the on-disk expected shape closely so the diff
//! engine ([`crate::diff`]) can walk both sides field-by-field without
//! bespoke projections. Adapters that already speak in
//! `fc_runtime::RuntimeResult` are expected to project into this type;
//! see [`ConformanceOutcome::from_runtime_result`] for the natural
//! conversion.

use fc_broker::{Constraint as BrokerConstraint, RequestedGrant};
use fc_context::Decision;
use fc_context::{AttributeValue, Explanation, Severity};
use fc_runtime::{DelegationResult, RuntimeResult};

// The observation types are used to compare against the expected TOML.
// They mirror `crate::expected::*` on purpose — see the module docs.

/// The two shapes a runtime may report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeKind {
    /// The runtime executed to a decision.
    Verification {
        /// The aggregated decision as a stable string (matches the
        /// `Debug` name of [`fc_context::Decision`] variants:
        /// `"Allow"`, `"Deny"`, `"Abstain"`, `"Challenge"`).
        decision: String,
        /// Number of signatures on the envelope that matched a
        /// principal in the trust-store snapshot.
        trusted_signature_count: usize,
        /// Number of signatures that verified cryptographically.
        verified_signature_count: usize,
    },
    /// The runtime refused the envelope before executing it.
    Error {
        /// Stable variant name of the runtime's error enum
        /// (e.g. `"NoTrustedSignature"`).
        kind: String,
        /// Human-readable reason. Comparison is substring on the
        /// expected reason so runtimes may add implementation-specific
        /// tail detail.
        reason: String,
    },
}

/// What the runner observed after driving the runtime through the WIT
/// surface. Maps 1:1 to a fixture's `<name>.expected.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceOutcome {
    /// Either the executed-to-a-decision path or the refused-before-
    /// execution path.
    pub outcome: OutcomeKind,
    /// Per-signature observation, in on-wire order.
    pub signatures: Vec<SignatureObservation>,
    /// Every grant emitted by an `authorize` guest, in observation
    /// order. Under FC-0018 v0.2 this surface is append-only —
    /// grants remain visible even on a non-Allow decision.
    pub grants: Vec<GrantObservation>,
    /// Every attribute emitted by a `produce` guest, in observation
    /// order.
    pub produced_attributes: Vec<AttributeObservation>,
    /// Every explanation emitted by an `explain` guest, plus every
    /// advisory-error explanation collected from `produce`, `delegate`,
    /// or `authorize` failures — in observation order.
    pub explanations: Vec<ExplanationObservation>,
    /// Every delegation descriptor emitted by a `delegate` guest, in
    /// observation order.
    pub delegations: Vec<DelegationObservation>,
}

/// Runtime observation of one signature-table entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureObservation {
    /// Algorithm name as a stable string (e.g. `"Ed25519"`,
    /// `"ES256"`).
    pub algorithm: String,
    /// Signer principal scheme discriminator.
    pub principal_type: String,
    /// Signer principal value.
    pub principal_value: String,
    /// `true` when the runtime completed cryptographic verification.
    pub verified: bool,
    /// `true` when the runtime found the principal in the trust store.
    pub trusted: bool,
}

/// Runtime observation of one grant emitted by an `authorize` guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantObservation {
    /// Canonical interface identity
    /// (`namespace:package/interface@version`).
    pub interface: String,
    /// Grant operations, in emission order.
    pub operations: Vec<String>,
    /// Optional resource discriminator.
    pub resource: Option<String>,
    /// Narrowing constraints on the grant.
    pub constraints: Vec<ConstraintObservation>,
}

/// Runtime observation of one grant constraint. See
/// [`ConstraintValueObservation`] for the value variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintObservation {
    /// Constraint key.
    pub key: String,
    /// Constraint value.
    pub value: ConstraintValueObservation,
}

impl ConstraintObservation {
    /// The `kind` discriminator string used by
    /// `<name>.expected.toml` — matches
    /// [`crate::expected::ExpectedConstraint::kind`].
    pub fn kind_str(&self) -> &'static str {
        self.value.kind_str()
    }
}

/// The five variants of a grant constraint, mirroring the WIT
/// `constraint` variant and [`fc_broker::Constraint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstraintValueObservation {
    /// String-valued constraint (e.g. `"root" = "/allowed"`).
    StringValue(String),
    /// Bytes-valued constraint (e.g. a token binding). Rendered as
    /// lowercase hex on the wire.
    BytesValue(Vec<u8>),
    /// Integer-valued constraint (e.g. `"fc.http.max-bytes" = 65_536`).
    IntegerValue(i64),
    /// Boolean-valued constraint.
    BooleanValue(bool),
    /// List-of-strings constraint (e.g. an authority allowlist).
    ListStringValue(Vec<String>),
}

impl ConstraintValueObservation {
    /// The `kind` discriminator string used by expected TOML.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::StringValue(_) => "string-value",
            Self::BytesValue(_) => "bytes-value",
            Self::IntegerValue(_) => "integer-value",
            Self::BooleanValue(_) => "boolean-value",
            Self::ListStringValue(_) => "list-string-value",
        }
    }
}

impl From<&BrokerConstraint> for ConstraintObservation {
    fn from(c: &BrokerConstraint) -> Self {
        match c {
            BrokerConstraint::StringValue(k, v) => Self {
                key: k.clone(),
                value: ConstraintValueObservation::StringValue(v.clone()),
            },
            BrokerConstraint::BytesValue(k, v) => Self {
                key: k.clone(),
                value: ConstraintValueObservation::BytesValue(v.clone()),
            },
            BrokerConstraint::IntegerValue(k, v) => Self {
                key: k.clone(),
                value: ConstraintValueObservation::IntegerValue(*v),
            },
            BrokerConstraint::BooleanValue(k, v) => Self {
                key: k.clone(),
                value: ConstraintValueObservation::BooleanValue(*v),
            },
            BrokerConstraint::ListStringValue(k, v) => Self {
                key: k.clone(),
                value: ConstraintValueObservation::ListStringValue(v.clone()),
            },
        }
    }
}

/// Runtime observation of one attribute emitted by a `produce` guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeObservation {
    /// Attribute key.
    pub key: String,
    /// Attribute value.
    pub value: AttributeValueObservation,
}

impl AttributeObservation {
    /// The `kind` discriminator string used by expected TOML — matches
    /// [`crate::expected::ExpectedAttribute::kind`].
    pub fn kind_str(&self) -> &'static str {
        self.value.kind_str()
    }
}

/// The five variants of a produced attribute, mirroring
/// [`fc_context::AttributeValue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeValueObservation {
    /// String-valued attribute.
    String(String),
    /// Integer-valued attribute.
    Integer(i64),
    /// Boolean-valued attribute.
    Boolean(bool),
    /// Bytes-valued attribute. Rendered as lowercase hex on the wire
    /// (matches expected `kind = "bytes-hex"`).
    Bytes(Vec<u8>),
    /// List-of-strings attribute.
    ListString(Vec<String>),
}

impl AttributeValueObservation {
    /// The `kind` discriminator string used by expected TOML.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::String(_) => "string",
            Self::Integer(_) => "integer",
            Self::Boolean(_) => "boolean",
            Self::Bytes(_) => "bytes-hex",
            Self::ListString(_) => "list-string",
        }
    }
}

impl From<&AttributeValue> for AttributeValueObservation {
    fn from(v: &AttributeValue) -> Self {
        match v {
            AttributeValue::String(s) => Self::String(s.clone()),
            AttributeValue::Integer(i) => Self::Integer(*i),
            AttributeValue::Boolean(b) => Self::Boolean(*b),
            AttributeValue::Bytes(b) => Self::Bytes(b.clone()),
            AttributeValue::ListString(l) => Self::ListString(l.clone()),
        }
    }
}

/// Runtime observation of one explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplanationObservation {
    /// Summary line.
    pub summary: String,
    /// Severity token — one of `"info"`, `"warning"`, `"error"`.
    pub severity: String,
}

impl From<&Explanation> for ExplanationObservation {
    fn from(e: &Explanation) -> Self {
        // FC-0004 § Types defines an Explanation as `(summary,
        // details[])`; downstream fixtures only assert on the
        // aggregate summary and the highest severity seen. If the
        // details set is empty (as with the native executor's
        // aggregated line) the severity defaults to "info", which
        // matches the conservative "no per-component observation"
        // choice the executor makes when it joins summaries.
        let severity = e
            .details
            .iter()
            .map(|d| d.severity)
            .max_by_key(severity_rank)
            .map(severity_str)
            .unwrap_or("info")
            .to_string();
        Self {
            summary: e.summary.clone(),
            severity,
        }
    }
}

fn severity_rank(s: &Severity) -> u8 {
    match s {
        Severity::Info => 0,
        Severity::Warning => 1,
        Severity::Error => 2,
    }
}

fn severity_str(s: Severity) -> &'static str {
    match s {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
    }
}

/// Runtime observation of one delegation descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationObservation {
    /// Permitted downstream signers, rendered `"scheme:value"`
    /// (matches [`fc_manifest::Principal`]'s `Display` impl).
    pub permitted_signers: Vec<String>,
}

impl From<&DelegationResult> for DelegationObservation {
    fn from(d: &DelegationResult) -> Self {
        Self {
            permitted_signers: d
                .permitted_signers
                .iter()
                .map(|p| format!("{}:{}", p.scheme, p.value))
                .collect(),
        }
    }
}

impl GrantObservation {
    /// Project a broker-side [`RequestedGrant`] into an observation.
    pub fn from_requested(g: &RequestedGrant) -> Self {
        Self {
            interface: g.interface.canonical(),
            operations: g.operations.clone(),
            resource: g.resource.clone(),
            constraints: g.constraints.iter().map(Into::into).collect(),
        }
    }
}

impl ConformanceOutcome {
    /// Project a native [`RuntimeResult`] into a
    /// [`ConformanceOutcome`] assuming the fixture executed to a
    /// decision. The runner adds the signature-observation vector
    /// separately because signatures come from the verifier, not from
    /// Phase-6 execution.
    ///
    /// `trusted_signature_count` and `verified_signature_count` are
    /// caller-supplied — the native `RuntimeResult` doesn't surface
    /// them and adapters typically read them off
    /// [`fc_verify::Verification`].
    pub fn from_runtime_result(
        result: &RuntimeResult,
        trusted_signature_count: usize,
        verified_signature_count: usize,
        signatures: Vec<SignatureObservation>,
    ) -> Self {
        let decision = decision_str(&result.decision).to_string();
        Self {
            outcome: OutcomeKind::Verification {
                decision,
                trusted_signature_count,
                verified_signature_count,
            },
            signatures,
            grants: result
                .grants
                .iter()
                .map(GrantObservation::from_requested)
                .collect(),
            produced_attributes: result
                .produced_attributes
                .iter()
                .map(|attr| AttributeObservation {
                    key: attr.key.clone(),
                    value: AttributeValueObservation::from(&attr.value),
                })
                .collect(),
            explanations: result
                .explanations
                .iter()
                .map(ExplanationObservation::from)
                .collect(),
            delegations: result
                .delegations
                .iter()
                .map(DelegationObservation::from)
                .collect(),
        }
    }
}

/// Stable text name for a [`fc_context::Decision`] variant.
///
/// Matches the tokens used in `<name>.expected.toml` — `"Allow"`,
/// `"Deny"`, `"Abstain"`, `"Challenge"`.
pub fn decision_str(d: &Decision) -> &'static str {
    match d {
        Decision::Allow => "Allow",
        Decision::Deny(_) => "Deny",
        Decision::Abstain => "Abstain",
        Decision::Challenge(_) => "Challenge",
    }
}
