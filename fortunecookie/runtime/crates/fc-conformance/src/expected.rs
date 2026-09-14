//! TOML deserialization of a fixture's expected outcome.
//!
//! Every `<name>.expected.toml` deserialises into an
//! [`ExpectedOutcome`]. The runner compares that against the
//! [`crate::ConformanceOutcome`] the runtime returned and produces a
//! human-readable diff on mismatch.
//!
//! ## Schema
//!
//! Every expected TOML has *exactly one* of the following top-level
//! blocks — [`crate::ConformanceError::ExpectedMissingOutcome`] and
//! [`crate::ConformanceError::ExpectedAmbiguousOutcome`] enforce the
//! either-or rule at load time.
//!
//! ### `[verification]` — successful verification
//!
//! ```toml
//! [verification]
//! decision = "Allow"                # Allow | Deny | Abstain | Challenge
//! trusted_signature_count = 1
//! verified_signature_count = 1
//!
//! [[verification.signatures]]
//! algorithm = "Ed25519"
//! principal_type = "did:web"
//! principal_value = "signer.example.com"
//! verified = true
//! trusted = true
//! ```
//!
//! ### `[error]` — verification refused before execution
//!
//! ```toml
//! [error]
//! kind = "NoTrustedSignature"       # matches fc_verify::VerifierError variant
//! reason = "signer principal not in trust store"
//! ```
//!
//! ### Optional Phase-6 outcome arrays (top-level; absent = empty)
//!
//! ```toml
//! [[grants]]
//! interface = "wasi:filesystem/types@0.2.3"
//! operations = ["read", "stat"]
//! resource = "descriptor"           # optional
//!
//! [[grants.constraints]]
//! key = "root"
//! kind = "string-value"
//! value = "/allowed"
//!
//! [[produced_attributes]]
//! key = "produce.probe"
//! kind = "boolean"
//! value = true
//!
//! [[explanations]]
//! summary = "advisory error from produce guest"
//! severity = "info"
//!
//! [[delegations]]
//! permitted_signers = ["did:web:allowed.example.com"]
//! ```

use serde::Deserialize;

/// Top-level shape of a `<name>.expected.toml` file.
///
/// Exactly one of [`verification`](Self::verification) or
/// [`error`](Self::error) MUST be present — the loader rejects files
/// that pick neither or both.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedOutcome {
    /// Present when the fixture asserts the runtime verified the
    /// envelope to a decision.
    #[serde(default)]
    pub verification: Option<ExpectedVerification>,

    /// Present when the fixture asserts the runtime refused the
    /// envelope before execution.
    #[serde(default)]
    pub error: Option<ExpectedError>,

    /// Expected `authorize`-emitted grants, in observation order.
    #[serde(default)]
    pub grants: Vec<ExpectedGrant>,

    /// Expected `produce`-emitted attributes, in observation order.
    #[serde(default)]
    pub produced_attributes: Vec<ExpectedAttribute>,

    /// Expected manifest-declared attributes carried on the envelope
    /// (independent of what `produce` guests emit).
    #[serde(default)]
    pub manifest_attributes: Vec<ExpectedAttribute>,

    /// Expected `explain`-emitted explanations plus advisory errors,
    /// in observation order.
    #[serde(default)]
    pub explanations: Vec<ExpectedExplanation>,

    /// Expected `delegate`-emitted delegation descriptors, in
    /// observation order.
    #[serde(default)]
    pub delegations: Vec<ExpectedDelegation>,

    /// Cross-executor parity assertions. Only meaningful for the
    /// `parity/` category; runners that don't ship both native and
    /// wasmtime executors may skip the fixture entirely.
    #[serde(default)]
    pub parity: Option<ExpectedParity>,
}

/// Cross-executor parity flags — every `assert_*` field, when `true`,
/// declares that the observation MUST agree between the native and
/// wasmtime executors for the fixture to pass.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedParity {
    /// Assert that the two executors reached the same decision.
    #[serde(default)]
    pub assert_decision: bool,
    /// Assert that the produced-attributes list agrees.
    #[serde(default)]
    pub assert_produced_attributes: bool,
    /// Assert that the grants list agrees.
    #[serde(default)]
    pub assert_grants: bool,
    /// Assert that the explanations list agrees.
    #[serde(default)]
    pub assert_explanations: bool,
    /// Assert that the delegations list agrees.
    #[serde(default)]
    pub assert_delegations: bool,
}

/// Body of a `[verification]` block — the success path.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedVerification {
    /// Aggregated decision as a stable string. Matches
    /// `fc_context::Decision`'s Debug-friendly names:
    /// `"Allow"`, `"Deny"`, `"Abstain"`, `"Challenge"`.
    pub decision: String,

    /// Number of signatures the fixture asserts matched a trusted
    /// principal (post-structural filter).
    #[serde(default)]
    pub trusted_signature_count: usize,

    /// Number of signatures the fixture asserts verified
    /// cryptographically. `0` in structural-only fixtures.
    #[serde(default)]
    pub verified_signature_count: usize,

    /// Per-signature observation table, in on-wire order.
    #[serde(default)]
    pub signatures: Vec<ExpectedSignature>,

    /// Threshold that the fixture asserts (m-of-n). Optional — only
    /// meaningful for multi-signer fixtures.
    #[serde(default)]
    pub threshold: Option<usize>,
}

/// Body of an `[error]` block — the refusal path.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedError {
    /// Variant name of the runtime's error enum
    /// (e.g. `"NoTrustedSignature"`, `"Expired"`). Stringified for
    /// portability across runtime implementations.
    pub kind: String,

    /// Human-readable reason snippet. The runner treats this as a
    /// *substring* check on the observed reason so runtimes can carry
    /// implementation-specific detail without breaking every fixture.
    pub reason: String,
}

/// One `[[verification.signatures]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedSignature {
    /// Algorithm name — free-form string. Runtimes SHOULD emit a
    /// stable name (e.g. `"Ed25519"`, `"ES256"`) rather than an
    /// implementation-specific identifier.
    pub algorithm: String,
    /// Signer principal scheme (e.g. `"did:web"`, `"spiffe"`).
    pub principal_type: String,
    /// Signer principal value.
    pub principal_value: String,
    /// `true` when the runtime completed cryptographic verification.
    #[serde(default)]
    pub verified: bool,
    /// `true` when the runtime found the principal in the trust store.
    #[serde(default)]
    pub trusted: bool,
}

/// One `[[grants]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedGrant {
    /// Canonical interface identity (`namespace:package/interface@version`).
    pub interface: String,
    /// Grant operations, in the order the authorizer emitted them.
    #[serde(default)]
    pub operations: Vec<String>,
    /// Optional resource discriminator.
    #[serde(default)]
    pub resource: Option<String>,
    /// Narrowing constraints on the grant.
    #[serde(default)]
    pub constraints: Vec<ExpectedConstraint>,
}

/// One `[[grants.constraints]]` entry.
///
/// The `value` field's actual TOML type depends on `kind`:
///
/// | `kind`                | `value` TOML type                       |
/// | --------------------- | --------------------------------------- |
/// | `"string-value"`      | string                                  |
/// | `"bytes-value"`       | string (lowercase hex)                  |
/// | `"integer-value"`     | integer                                 |
/// | `"boolean-value"`     | boolean                                 |
/// | `"list-string-value"` | array of strings                        |
///
/// The runner normalises both observed and expected values into the
/// same textual form before comparing, so a runtime that emits a
/// `BytesValue` constraint whose bytes are `[0xde, 0xad, 0xbe, 0xef]`
/// still matches an expected `value = "deadbeef"`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedConstraint {
    /// Constraint key (e.g. `"root"`, `"fc.http.method"`).
    pub key: String,
    /// Variant discriminator — one of `"string-value"`,
    /// `"bytes-value"`, `"integer-value"`, `"boolean-value"`,
    /// `"list-string-value"`.
    pub kind: String,
    /// Value payload — TOML type is `kind`-dependent (see the type-
    /// level docs).
    pub value: toml::Value,
}

/// One `[[produced_attributes]]` entry.
///
/// The `value` field's actual TOML type depends on `kind`:
///
/// | `kind`          | `value` TOML type              |
/// | --------------- | ------------------------------ |
/// | `"string"`      | string                         |
/// | `"integer"`     | integer                        |
/// | `"boolean"`     | boolean                        |
/// | `"bytes-hex"`   | string (lowercase hex)         |
/// | `"list-string"` | array of strings               |
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedAttribute {
    /// Attribute key.
    pub key: String,
    /// Attribute kind discriminator.
    pub kind: String,
    /// Attribute value payload.
    pub value: toml::Value,
}

/// One `[[explanations]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedExplanation {
    /// Explanation summary.
    pub summary: String,
    /// Severity token — one of `"info"`, `"warning"`, `"error"`.
    pub severity: String,
}

/// One `[[delegations]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedDelegation {
    /// Permitted downstream signers rendered in `"scheme:value"` form
    /// (e.g. `"did:web:allowed.example.com"`).
    #[serde(default)]
    pub permitted_signers: Vec<String>,
}
