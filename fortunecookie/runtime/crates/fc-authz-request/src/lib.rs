//! FC-0029 authorization-request value types (Phase 0 MVP).
//!
//! Normative references:
//!
//! * FC-0029 §7 — `AuthorizationRequest` as a first-class durable object.
//! * FC-0029 §10 — the `Wait` outcome, alongside `Allow` / `Deny`.
//! * FC-0029 §12 — `Provenance` fields carried through resolver
//!   completions.
//! * FC-0029 §15 — `Requirement` schema and satisfaction semantics.
//! * FC-0029 §17 — `RequestState` state machine (`Waiting` →
//!   `Allowed` / `Denied` / `Expired` / `Cancelled`).
//! * FC-0029 §61 — durable-vs-live separation (why these types are
//!   runtime-agnostic, serde-derivable, and store-independent).
//!
//! # What this crate does NOT do
//!
//! * No storage — see [`fc-authz-store`](../fc_authz_store/index.html).
//! * No orchestration — see
//!   [`fc-authz-manager`](../fc_authz_manager/index.html).
//! * No resolvers — see [`fc-resolver`](../fc_resolver/index.html).
//! * No WIT surface — Phase 1+. The MVP keeps the shape in Rust so
//!   the trait boundaries can churn without bindgen re-runs.
//!
//! # Design notes
//!
//! Every public type derives serde `Serialize` + `Deserialize` so
//! any serde format the caller picks can round-trip a
//! [`RequestSnapshot`] (§75 restart test — the MVP proves this with
//! `serde_json` bytes). Enum variants use `#[serde(tag = "kind",
//! rename_all = "kebab-case")]` to mirror the WIT-normative wire form
//! FC-0004 § Types uses elsewhere in FortuneCookie so a future WIT
//! layer can adopt the shape without renames.
//!
//! `RequestId` and `RequirementId` are string-newtype rather than
//! integer or `Uuid` so a store implementation can pick its own
//! id scheme (monotonic counter, ULID, ...). FC-0029 §7 explicitly
//! leaves id generation to the manager.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Durable id for an [`AuthorizationRequest`]. Opaque to callers.
///
/// The `String` shape lets a store pick its own id scheme
/// (§45 — memory uses a monotonic counter; Continuity would use a
/// version-vector-prefixed string). Never parse this — the format is
/// a store-implementation detail.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequestId(pub String);

impl RequestId {
    /// Construct a `RequestId` from any string-like value. Prefer
    /// the store's own id generator; this constructor exists for
    /// tests + wire deserialisation.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The underlying id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Durable id for a single [`Requirement`] under an
/// [`AuthorizationRequest`]. Unique within a request only — a store
/// may reuse the same string across different requests.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequirementId(pub String);

impl RequirementId {
    /// Construct a `RequirementId`.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The underlying id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RequirementId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A hash identifying the operation an authorization request
/// authorizes. FC-0029 §30 makes this the binding target for
/// issued capabilities — a capability carrying `operation_hash: H`
/// is one-shot for operations that hash to `H`.
///
/// Kept opaque bytes so the MVP does not commit to a hash function
/// choice (SHA-256 is the FC-0004 default; other slots may pick
/// SHA-3 per FC-0006 § IANA hash-name table).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OperationHash(pub Vec<u8>);

/// FC-0029 §33 hash-bound capability reference — the structured
/// envelope returned in [`AuthorizationOutcome::Allowed`]. Phase 5
/// grows the shape with `policy_version`, `scope`, `use_count`,
/// `expires_at` while keeping the old `{id, operation_hash}` wire
/// form deserialisable via `#[serde(default)]` so persisted MVP
/// snapshots still restore. Hash-derivation, issuance, and
/// verification live in `fc-authz-cap`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityReference {
    /// Opaque id the manager assigns when transitioning
    /// [`RequestState::Waiting`] → [`RequestState::Allowed`].
    pub id: String,
    /// The operation this capability authorizes. FC-0029 §30 pins
    /// this as the binding target — invocations with different hash
    /// MUST fail via `fc-authz-cap::verify_binding`.
    pub operation_hash: OperationHash,
    /// FC-0029 §32 — policy version at issuance. `0` is the
    /// pre-Phase-5 sentinel.
    #[serde(default)]
    pub policy_version: u32,
    /// FC-0029 §33 — invocation-scope constraints.
    #[serde(default)]
    pub scope: Scope,
    /// FC-0029 §33 — invocation budget.
    #[serde(default)]
    pub use_count: UseCount,
    /// Optional POSIX-time expiry.
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// FC-0029 §33 scope variants. Default: [`Scope::OneShot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Scope {
    /// Single invocation.
    OneShot,
    /// Bound to a repository / project identifier.
    Repository(String),
    /// Bound to an authenticated session id.
    Session(String),
    /// Bound to a wall-clock deadline (POSIX epoch seconds).
    TimeBounded {
        /// Deadline; invocations at or after this instant MUST fail.
        until: i64,
    },
}

impl Default for Scope {
    fn default() -> Self {
        Scope::OneShot
    }
}

/// FC-0029 §33 use-count variants. Default: [`UseCount::OneShot`].
///
/// Advisory — `fc-authz-cap::UseTracker` provides atomic stateful
/// tracking on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum UseCount {
    /// Exactly one invocation.
    OneShot,
    /// Finite invocation budget.
    Bounded {
        /// Remaining invocations. `0` is exhausted.
        remaining: u32,
    },
    /// Unbounded invocations (should always be paired with a tight
    /// scope or `expires_at`).
    Unlimited,
}

impl Default for UseCount {
    fn default() -> Self {
        UseCount::OneShot
    }
}

/// FC-0029 §30 — a broker's input to the hash-bound issuance path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBinding {
    /// The authorization request this capability derives from.
    pub request_id: RequestId,
    /// The operation the capability is bound to.
    pub operation_hash: OperationHash,
    /// Policy version at issuance.
    pub policy_version: u32,
}

/// FC-0029 §30 — the concrete operation being authorized. Distinct
/// from [`OperationHash`] so the vocabulary can round-trip through
/// serde without pre-hashing. `fc-authz-cap` hashes this via
/// canonical CBOR; field order is significant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    /// WIT interface identifier.
    pub interface: String,
    /// Method within the interface.
    pub method: String,
    /// Optional resource / path / target.
    pub resource: Option<String>,
    /// Canonical argument encoding.
    pub arguments: Vec<u8>,
}

/// Where a satisfied value came from. FC-0029 §12 requires every
/// [`SatisfiedValue`] to carry provenance so audit + reevaluation
/// can distinguish operator-supplied facts from resolver-derived
/// facts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// The resolver kind that produced this value (e.g. `"deterministic"`,
    /// `"time"`, `"human"`, `"credential"`, `"external"`). Free-form to
    /// allow custom resolvers.
    pub resolver_kind: String,
    /// Optional principal that authenticated the response (for
    /// [`ResolverKind::Human`](). Populated in Phase 3 when
    /// `fc-resolver-human` lands; empty in MVP.
    pub authenticated_principal: Option<String>,
    /// POSIX epoch seconds at which the resolver produced the value.
    /// Stamped by the manager, not the resolver — same rationale as
    /// [`fc_audit::AuditEvent::at`].
    pub at: i64,
    /// FC-0029 §26 — optional response id for idempotent
    /// submission. A resolver whose delivery mechanism can
    /// double-fire (an HTTP retry, a WebSocket reconnect, an
    /// operator re-issuing the same challenge) stamps a stable
    /// id here so `submit_value` can de-duplicate: a repeat call
    /// with the same `(request_id, response_id, requirement_id,
    /// value)` tuple is an idempotent no-op that returns the
    /// current snapshot; a repeat with the same `response_id`
    /// but a divergent `(requirement_id, value)` surfaces as
    /// [`StoreError::ResponseIdConflict`].
    ///
    /// Absent (`None`) — no dedup happens and `submit_value`
    /// keeps its pre-Phase-2 single-shot behaviour, so pre-§26
    /// callers see no shape change.
    ///
    /// Additive on the wire via `#[serde(default,
    /// skip_serializing_if)]` — legacy Provenance snapshots
    /// (e.g. Continuity restores predating §26) decode with
    /// `response_id = None`.
    ///
    /// [`StoreError::ResponseIdConflict`]:
    ///   `fc_authz_store::StoreError::ResponseIdConflict`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
}

/// A concrete value a resolver produced to satisfy a
/// [`Requirement`]. Mirrors FC-0004's `attribute-value` variant so
/// the shapes composable end-to-end without a bespoke conversion
/// layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum SatisfiedValue {
    /// UTF-8 string.
    String(String),
    /// Signed 64-bit integer.
    Integer(i64),
    /// Boolean.
    Boolean(bool),
    /// Raw bytes — the caller decides encoding (hex, base64, ...) at
    /// the audit-emission surface, not here.
    Bytes(Vec<u8>),
    /// Ordered list of strings.
    ListString(Vec<String>),
}

/// A single unmet fact standing between a request and an `Allow`
/// decision. FC-0029 §15 defines this as the resolver's contract —
/// a resolver keyed by `resolver_kind` promises to eventually
/// produce a [`SatisfiedValue`] for `attribute`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    /// Store-unique id inside the enclosing request.
    pub id: RequirementId,
    /// Which resolver flavour is expected to satisfy this
    /// requirement. Registry lookup key for
    /// [`fc-resolver::ResolverRegistry`].
    pub resolver_kind: String,
    /// The attribute name the policy queried against. Reevaluation
    /// re-runs the policy with `input.attributes[attribute] = value`
    /// after the resolver satisfies this requirement.
    pub attribute: String,
    /// Free-form details the resolver may inspect (e.g. a challenge
    /// prompt string for a human resolver). MVP does not use this.
    #[serde(default)]
    pub details: Option<String>,
    /// Value provided by the resolver. `None` until satisfied.
    #[serde(default)]
    pub satisfied: Option<SatisfiedValue>,
    /// Provenance of `satisfied`. `None` until satisfied.
    #[serde(default)]
    pub provenance: Option<Provenance>,
    /// FC-0030 §2.2 — which principal(s) are eligible to satisfy
    /// this requirement. `None` means "any authenticated responder"
    /// (used by non-human resolvers like Deterministic/Time). Human
    /// resolvers set this to constrain who may respond; `fc-human-
    /// response::respond` uses it to reject wrong-caller submissions.
    /// The field is a raw string here so FC-0029 stays independent
    /// of the `PrincipalReference` shape (which lives in
    /// `fc-contact-registry` under FC-0030). Callers encode
    /// `principal:alice` or `role:release-manager` as the string
    /// form; `fc-contact-registry::PrincipalReference::parse` is the
    /// canonical parser.
    #[serde(default)]
    pub target_principal: Option<String>,
}

/// Live-view snapshot of what a caller is currently waiting on.
/// FC-0029 §17 exposes this via `wait()` / `subscribe()` in later
/// phases; MVP surfaces it directly through
/// [`AuthorizationOutcome::Waiting`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingState {
    /// Which durable request this snapshot describes.
    pub request_id: RequestId,
    /// The requirements as of this snapshot. Includes both unsatisfied
    /// and satisfied entries — a caller inspecting mid-flight can see
    /// partial progress.
    pub requirements: Vec<Requirement>,
}

/// FC-0029 §5 — the reason a request ended in `Denied`. Mirrors the
/// existing `fc_context::DenyReason` shape so a manager can adapt a
/// policy denial into an authorization outcome without a bespoke
/// converter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Denial {
    /// Stable code — matches [`fc_context::DenyReason::code`] when a
    /// verifier component produced the underlying deny.
    pub code: String,
    /// Human-readable detail.
    pub message: String,
}

/// FC-0029 §10 — the outcome of an authorization attempt against a
/// durable request. Deliberately separate from
/// [`fc_context::Decision`] so the synchronous `verify` path stays
/// wait-free; only the deferred `manager.authorize()` entry returns
/// this shape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AuthorizationOutcome {
    /// Authorization succeeded — the caller may proceed. Carries a
    /// derived capability reference the caller uses to invoke the
    /// operation (§30).
    Allowed(CapabilityReference),
    /// Authorization failed terminally. Includes the reason.
    Denied(Denial),
    /// One or more facts must be established before authorization
    /// can complete. The caller polls `manager.get(request_id)` or
    /// (Phase 2+) subscribes to the wait stream.
    Waiting(WaitingState),
}

/// FC-0029 §17 — durable state machine for an
/// [`AuthorizationRequest`]. Transitions are enforced by the store's
/// compare-and-set entry (§46, §47); the enum here is the vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequestState {
    /// New request, awaiting resolver satisfaction. `Waiting` is
    /// the entry state.
    Waiting,
    /// Authorization succeeded — `outcome` is `Some(Allowed(_))`.
    Allowed,
    /// Authorization failed — `outcome` is `Some(Denied(_))`.
    Denied,
    /// Request timed out before all requirements were satisfied.
    /// Terminal.
    Expired,
    /// Request was cancelled by the caller. Terminal.
    Cancelled,
}

impl RequestState {
    /// FC-0029 §17 — the state machine is monotonic: `Waiting` is
    /// the only non-terminal state. Every other state accepts no
    /// further transitions.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, RequestState::Waiting)
    }
}

/// FC-0029 §7 — durable authorization request. The full record a
/// store persists; `RequestSnapshot` is a caller-facing view.
///
/// The state field is authoritative. Whenever `state` is
/// [`RequestState::Waiting`], `outcome` MUST be `None`; whenever
/// `state` is [`RequestState::Allowed`] or [`RequestState::Denied`],
/// `outcome` MUST be `Some(_)` with the matching variant. The
/// [`fc-authz-store`](../fc_authz_store/index.html) `set_state`
/// entry enforces this invariant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationRequest {
    /// Durable id, assigned by the store on `create`.
    pub id: RequestId,
    /// The operation this request authorizes. `operation_hash`
    /// forms the binding target for the issued capability (§30).
    pub operation_hash: OperationHash,
    /// Current state. See [`RequestState`] for the state machine.
    pub state: RequestState,
    /// Populated only when `state.is_terminal()` and non-`Expired`
    /// / non-`Cancelled` (Phase 1 will add outcome bodies for those
    /// via `AuthorizationOutcome::Denied` with a synthetic reason;
    /// MVP leaves them as `None`).
    pub outcome: Option<AuthorizationOutcome>,
    /// Ordered list of requirements. `satisfied` fields mutate as
    /// resolvers report back.
    pub requirements: Vec<Requirement>,
    /// POSIX epoch seconds at which the request was created.
    pub created_at: i64,
    /// Latest POSIX epoch seconds at which the request was mutated
    /// — created, requirement-satisfied, or state-transitioned.
    /// Bump on every event append so an ETag-style consumer can
    /// short-circuit on unchanged snapshots.
    pub updated_at: i64,
    /// FC-0029 §47 — monotonic optimistic-concurrency version.
    /// Starts at `0` on `create`; each store mutation
    /// (`submit_value`, `set_state`, `add_requirement`) bumps it
    /// by one. A concurrent writer holding an outdated version
    /// fails `compare_and_set_state` with
    /// `StoreError::VersionMismatch` — the version never rolls
    /// back and never repeats within a single request's
    /// lifetime.
    ///
    /// Additive via `#[serde(default)]` so pre-FC-0029-Phase-2
    /// wire snapshots (in-flight during a live upgrade) decode
    /// with `version = 0` — a Continuity restore that predates
    /// this field observes fresh writes bumping from 0 the
    /// same way a new request would.
    #[serde(default)]
    pub version: u64,
}

/// FC-0029 §7 — read-only snapshot returned from `manager.get()` /
/// `store.get()`. Currently a struct-alias for
/// [`AuthorizationRequest`]; a future divergence (e.g. redacted
/// fields for cross-tenant queries) can grow this shape without
/// changing the store's on-disk record.
pub type RequestSnapshot = AuthorizationRequest;

/// FC-0029 §58 — one durable audit event tied to an authorization
/// request. Emitted by the manager on every state transition +
/// resolver interaction; ordered by `sequence` within a request so
/// consumers can replay deterministically.
///
/// A distinct type from [`fc_audit::AuditEvent`] because the
/// existing audit event ties to a `cookie_id` + capability grant;
/// FC-0029 events tie to a `request_id` + `sequence`. Phase 3+
/// wires an adapter that lifts these events into `fc_audit` sinks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationEvent {
    /// The request this event belongs to.
    pub request_id: RequestId,
    /// Monotonic per-request sequence number. Starts at 0 for the
    /// `Created` event.
    pub sequence: u64,
    /// POSIX epoch seconds at which the manager stamped the event.
    pub at: i64,
    /// The event class.
    pub kind: AuthorizationEventKind,
}

/// The event classes emitted for an authorization request. FC-0029
/// §58 lists sixteen; MVP implements the four that Phase 0 exercises
/// — everything else lands as follow-up variants without breaking
/// serde compatibility (all-lowercase discriminator, additive-only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AuthorizationEventKind {
    /// New authorization request was durably persisted.
    Created,
    /// One requirement was satisfied (a resolver reported a value).
    RequirementSatisfied {
        /// Which requirement.
        requirement_id: RequirementId,
    },
    /// State transitioned to `Allowed` after all requirements were
    /// satisfied and reevaluation succeeded.
    DecisionAllowed,
    /// State transitioned to `Denied` — either the initial policy
    /// evaluation returned a definitive `Deny` (rare — a policy that
    /// denies without preconditions never reaches the request store)
    /// or reevaluation after requirement satisfaction returned
    /// `Deny`.
    DecisionDenied {
        /// Copy of the [`Denial::code`] carried in the outcome.
        code: String,
    },
    /// FC-0029 §23/§24 — a fresh requirement was appended to a
    /// live (still `Waiting`) authorization request.
    RequirementAdded {
        /// Which requirement was appended.
        requirement_id: RequirementId,
    },
}

/// Errors that a store or manager surface when a state transition
/// or shape invariant is violated. FC-0029 §46 pins the taxonomy;
/// MVP implements the four that Phase 0 exercises.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthzRequestError {
    /// The store has no record with the given [`RequestId`].
    #[error("no such authorization request: {0}")]
    NotFound(RequestId),
    /// The store has no record with the given [`RequirementId`]
    /// under the given request.
    #[error("no such requirement {requirement} under request {request}")]
    RequirementNotFound {
        /// The request that was expected to carry this requirement.
        request: RequestId,
        /// The requirement id that could not be found.
        requirement: RequirementId,
    },
    /// A state transition would violate the FC-0029 §17 state
    /// machine (e.g. transitioning out of a terminal state, or
    /// setting `outcome` inconsistently with `state`).
    #[error("illegal state transition: {0}")]
    IllegalTransition(String),
    /// A caller-supplied [`SatisfiedValue`] shape does not match
    /// the shape the requirement expects. Bookkeeping error — the
    /// resolver should catch this before submission, but the store
    /// checks defensively.
    #[error("value shape mismatch for requirement {0}")]
    ValueShapeMismatch(RequirementId),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_state_terminality_matches_spec() {
        assert!(!RequestState::Waiting.is_terminal());
        assert!(RequestState::Allowed.is_terminal());
        assert!(RequestState::Denied.is_terminal());
        assert!(RequestState::Expired.is_terminal());
        assert!(RequestState::Cancelled.is_terminal());
    }

    #[test]
    fn authorization_outcome_round_trips_through_json() {
        // §75's restart test proves the store's serde path; this
        // covers the value-type layer independently so a shape drift
        // fails before the harder acceptance test.
        let outcome = AuthorizationOutcome::Waiting(WaitingState {
            request_id: RequestId::new("FC-1"),
            requirements: vec![Requirement {
                id: RequirementId::new("R1"),
                resolver_kind: "deterministic".into(),
                attribute: "human.confirmed".into(),
                details: None,
                satisfied: None,
                provenance: None,
                target_principal: None,
            }],
        });
        let bytes = serde_json::to_vec(&outcome).unwrap();
        let restored: AuthorizationOutcome = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, outcome);
    }

    #[test]
    fn satisfied_value_variants_all_round_trip() {
        for v in [
            SatisfiedValue::String("hi".into()),
            SatisfiedValue::Integer(-42),
            SatisfiedValue::Boolean(true),
            SatisfiedValue::Bytes(vec![1, 2, 3]),
            SatisfiedValue::ListString(vec!["a".into(), "b".into()]),
        ] {
            let bytes = serde_json::to_vec(&v).unwrap();
            let restored: SatisfiedValue = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(restored, v);
        }
    }
}
