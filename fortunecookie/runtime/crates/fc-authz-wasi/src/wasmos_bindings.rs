//! FC-0029 §22 request-management host bindings, routed through
//! [`wasmos_runtime_api`] — the wasmos runtime abstraction that
//! ADR-0029 shipped so FortuneCookie crates never name `wasmtime::`
//! types directly.
//!
//! # What this module ships
//!
//! [`RequestsHost`] — a `#[host_iface(sync)]` impl over
//! [`Arc<WakingManager>`] that dispatches the two sync FC-0029 §22
//! entry points a runtime can serve today:
//!
//! * `cancel(request-id)` — the FC-0029 §17 `Waiting → Cancelled`
//!   transition.
//! * `expire(request-id)` — the FC-0029 §17 `Waiting → Expired`
//!   transition.
//!
//! Both dispatch synchronously through the manager and, on success,
//! fire the wake registry so any pending `wait_for_terminal` future
//! resolves.
//!
//! # What's deferred
//!
//! The full §22-§23 surface (`authorization.authorize`,
//! `requests.get`, `requests.wait`, `events.subscribe`, and the
//! §4.2 `responses` interface) requires async-mode `#[host_iface]`
//! plus WIT record derives (`request-snapshot`, `authorization-
//! outcome`, `request-event`, ...) plus stream/future
//! serialisation. Each additional interface is a distinct slice on
//! this same substrate. This module lands the pattern; follow-on
//! slices grow from here without churning `Cargo.toml` or the
//! feature gate.
//!
//! # Install path
//!
//! ```text
//!   let host = RequestsHost::new(waking);
//!   let imports = HostImports::new()
//!       .register_sync(
//!           "fortunecookie:authorization-request/requests@0.1.0",
//!           host,
//!       );
//!   // In an adapter crate (never in this crate):
//!   //   wasmos_runtime_wasmtime_v48::async_bridge::install_host_imports(
//!   //       engine, linker, component, imports)?;
//! ```

use wasmos_runtime_api::{
    host_iface, HostCallContext, RuntimeError, RuntimeResult, WitEnum, WitRecord, WitVariant,
};

use crate::{WaitError, WakingManager};
use fc_authz_request::{
    AuthorizationEventKind, AuthorizationOutcome, CapabilityReference,
    Operation as InternalOperation, Requirement as InternalRequirement, RequestState, Scope,
    UseCount,
};

/// FC-0029 §23/§24 event-log entry — WitRecord mirror carrying
/// enough of an [`fc_authz_request::AuthorizationEvent`] for a
/// guest to reason about the request's lifecycle without decoding
/// the full internal variant vocabulary.
///
/// Wire form:
/// ```text
/// record {
///     sequence: u64,
///     at-unix-ms: s64,
///     kind: string,
///     requirement-id: option<string>,
///     deny-code: option<string>,
/// }
/// ```
///
/// The `kind` field is a stable kebab-lower discriminant
/// (matching the internal `AuthorizationEventKind`'s serde tag);
/// `requirement-id` is populated for `requirement-satisfied` and
/// `requirement-added` kinds, `deny-code` for `decision-denied`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct RequestEventView {
    /// Monotonic per-request sequence number, starting at 0.
    pub sequence: u64,
    /// POSIX epoch seconds at which the manager stamped the event.
    pub at_unix_ms: i64,
    /// Kebab-lower discriminant (`"created"`,
    /// `"requirement-satisfied"`, `"decision-allowed"`,
    /// `"decision-denied"`, `"requirement-added"`).
    pub kind: String,
    /// Which requirement, when the kind carries one.
    pub requirement_id: Option<String>,
    /// Deny code, when the kind carries one.
    pub deny_code: Option<String>,
}

impl RequestEventView {
    fn from_event(event: fc_authz_request::AuthorizationEvent) -> Self {
        let (kind_str, requirement_id, deny_code) = match event.kind {
            AuthorizationEventKind::Created => ("created".to_owned(), None, None),
            AuthorizationEventKind::RequirementSatisfied { requirement_id } => (
                "requirement-satisfied".to_owned(),
                Some(requirement_id.as_str().to_owned()),
                None,
            ),
            AuthorizationEventKind::DecisionAllowed => {
                ("decision-allowed".to_owned(), None, None)
            }
            AuthorizationEventKind::DecisionDenied { code } => {
                ("decision-denied".to_owned(), None, Some(code))
            }
            AuthorizationEventKind::RequirementAdded { requirement_id } => (
                "requirement-added".to_owned(),
                Some(requirement_id.as_str().to_owned()),
                None,
            ),
        };
        Self {
            sequence: event.sequence,
            at_unix_ms: event.at,
            kind: kind_str,
            requirement_id,
            deny_code,
        }
    }
}

/// FC-0029 §30 operation — WitRecord mirror of
/// [`fc_authz_request::Operation`]. Carries the four fields that
/// go into the canonical-CBOR + SHA-256 that `fc-authz-cap`
/// derives the operation hash from.
///
/// Wire form:
/// ```text
/// record {
///     interface: string,
///     method: string,
///     resource: option<string>,
///     arguments: list<u8>,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct OperationView {
    /// WIT interface identifier.
    pub interface: String,
    /// Method within the interface.
    pub method: String,
    /// Optional resource / path / target.
    pub resource: Option<String>,
    /// Canonical argument encoding.
    pub arguments: Vec<u8>,
}

impl From<OperationView> for InternalOperation {
    fn from(v: OperationView) -> Self {
        InternalOperation {
            interface: v.interface,
            method: v.method,
            resource: v.resource,
            arguments: v.arguments,
        }
    }
}

/// FC-0030 §4.2 challenge — WitRecord mirror of
/// [`fc_human_contact::Challenge`]. Shape-only artifact here; a
/// companion `ResponsesHost` wrapping
/// [`fc_human_response::HumanResponseService`] lives in a follow-on
/// crate to avoid dragging the fc-human-response dep graph into
/// this crate. Placing the derive here (rather than deferring
/// entirely to that companion crate) proves the WIT shape decodes
/// today, and downstream consumers can name it through
/// `fc_authz_wasi::wasmos_bindings::ChallengeView` when they build
/// the response bindings.
///
/// Wire form:
/// ```text
/// record {
///     id: string,
///     request-id: string,
///     action-class: string,
///     prompt: option<string>,
///     expires-at: s64,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ChallengeView {
    /// Stable challenge id.
    pub id: String,
    /// The durable authorization request this challenge belongs to.
    pub request_id: String,
    /// Short action-class label for the notification.
    pub action_class: String,
    /// Optional human-readable prompt.
    pub prompt: Option<String>,
    /// POSIX epoch seconds at which the challenge stops accepting
    /// responses.
    pub expires_at: i64,
}

/// FC-0030 §4.2 response-result — WitRecord mirror of
/// [`fc_human_response::ResponseResult`]. Shape-only; same rationale
/// as [`ChallengeView`].
///
/// Wire form:
/// ```text
/// record {
///     outcome: authorization-outcome-view,
///     was-replay: bool,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ResponseResultView {
    /// Post-reevaluation outcome from the manager. Reuses
    /// [`AuthorizationOutcomeView`] to keep the wire vocabulary
    /// small.
    pub outcome: AuthorizationOutcomeView,
    /// True on a replay path (`respond` after the request already
    /// transitioned). FC-0030 §8.5 makes replays idempotent.
    pub was_replay: bool,
}

/// FC-0029 §12 satisfied-value — WitVariant mirror of
/// [`fc_authz_request::SatisfiedValue`]. Carries the five primitive
/// shapes a resolver can supply.
///
/// Wire form:
/// ```text
/// variant {
///     string(string),
///     integer(s64),
///     boolean(bool),
///     bytes(list<u8>),
///     list-string(list<string>),
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum SatisfiedValueView {
    /// UTF-8 string.
    String(String),
    /// Signed 64-bit integer.
    Integer(i64),
    /// Boolean.
    Boolean(bool),
    /// Raw bytes.
    Bytes(Vec<u8>),
    /// Ordered list of strings.
    ListString(Vec<String>),
}

impl From<fc_authz_request::SatisfiedValue> for SatisfiedValueView {
    fn from(v: fc_authz_request::SatisfiedValue) -> Self {
        match v {
            fc_authz_request::SatisfiedValue::String(s) => SatisfiedValueView::String(s),
            fc_authz_request::SatisfiedValue::Integer(i) => SatisfiedValueView::Integer(i),
            fc_authz_request::SatisfiedValue::Boolean(b) => SatisfiedValueView::Boolean(b),
            fc_authz_request::SatisfiedValue::Bytes(b) => SatisfiedValueView::Bytes(b),
            fc_authz_request::SatisfiedValue::ListString(l) => {
                SatisfiedValueView::ListString(l)
            }
        }
    }
}

impl From<SatisfiedValueView> for fc_authz_request::SatisfiedValue {
    fn from(v: SatisfiedValueView) -> Self {
        match v {
            SatisfiedValueView::String(s) => fc_authz_request::SatisfiedValue::String(s),
            SatisfiedValueView::Integer(i) => fc_authz_request::SatisfiedValue::Integer(i),
            SatisfiedValueView::Boolean(b) => fc_authz_request::SatisfiedValue::Boolean(b),
            SatisfiedValueView::Bytes(b) => fc_authz_request::SatisfiedValue::Bytes(b),
            SatisfiedValueView::ListString(l) => {
                fc_authz_request::SatisfiedValue::ListString(l)
            }
        }
    }
}

/// FC-0030 §4.2 response-field — WitRecord mirror of
/// [`fc_human_contact::ResponseField`]. Pairs a requirement
/// attribute name with the value the human supplied.
///
/// Wire form: `record { key: string, value: satisfied-value-view }`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ResponseFieldView {
    /// Requirement attribute name.
    pub key: String,
    /// Value the human supplied.
    pub value: SatisfiedValueView,
}

/// FC-0030 §4.2 response — WitRecord mirror of
/// [`fc_human_contact::Response`]. The write direction the human's
/// UI submits back to a `human-response.respond` call.
///
/// Wire form:
/// ```text
/// record {
///     challenge-id: string,
///     nonce: list<u8>,
///     values: list<response-field-view>,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ResponseView {
    /// Which challenge this response satisfies.
    pub challenge_id: String,
    /// Per-response nonce (opaque bytes). Used with `challenge-id`
    /// for replay detection.
    pub nonce: Vec<u8>,
    /// The typed values the human supplied. At least one entry.
    pub values: Vec<ResponseFieldView>,
}

/// FC-0029 §17 request state — WitEnum mirror of
/// [`fc_authz_request::RequestState`]. Payload-free discriminants,
/// so this is the smallest of the wasmos derives (a plain string
/// enum on the wire).
///
/// Wire form: `enum { waiting | allowed | denied | expired | cancelled }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum RequestStateView {
    /// New request, awaiting resolver satisfaction.
    Waiting,
    /// Authorization succeeded.
    Allowed,
    /// Authorization failed.
    Denied,
    /// Request timed out before all requirements were satisfied.
    Expired,
    /// Request was cancelled by the caller.
    Cancelled,
}

impl From<RequestState> for RequestStateView {
    fn from(s: RequestState) -> Self {
        match s {
            RequestState::Waiting => RequestStateView::Waiting,
            RequestState::Allowed => RequestStateView::Allowed,
            RequestState::Denied => RequestStateView::Denied,
            RequestState::Expired => RequestStateView::Expired,
            RequestState::Cancelled => RequestStateView::Cancelled,
        }
    }
}

/// FC-0029 §22 full-shape request snapshot — WitRecord mirror in
/// spec parity with the WIT `request-snapshot` record. Carries the
/// nested requirements list + optional outcome variant. Companion
/// to the telemetry-shaped [`RequestSnapshotView`]; callers pick
/// per use case (dashboards use the summary, replay tools use the
/// full-shape variant).
///
/// Wire form:
/// ```text
/// record {
///     id: string,
///     state: request-state-view,
///     outcome: option<authorization-outcome-view>,
///     requirements: list<requirement-view>,
///     created-at-ms: s64,
///     updated-at-ms: s64,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct FullRequestSnapshotView {
    /// Opaque request id.
    pub id: String,
    /// Typed state discriminant via WitEnum.
    pub state: RequestStateView,
    /// Post-terminal outcome. `None` while `state = Waiting`;
    /// populated after Allowed/Denied (empty for Expired/Cancelled
    /// until §46 grows their outcome variants).
    pub outcome: Option<AuthorizationOutcomeView>,
    /// Full requirement list — each element is spec-shape
    /// (satisfied + provenance included where present).
    pub requirements: Vec<RequirementView>,
    /// Created at (POSIX epoch seconds).
    pub created_at_ms: i64,
    /// Last mutation (POSIX epoch seconds).
    pub updated_at_ms: i64,
}

/// FC-0029 §12 provenance — WitRecord mirror of
/// [`fc_authz_request::Provenance`]. Wire form:
/// `record { resolver-kind, authenticated-principal, at-unix-ms }`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ProvenanceView {
    /// The resolver kind that produced this value.
    pub resolver_kind: String,
    /// Optional authenticated principal (populated by human
    /// resolvers; empty for deterministic / time / external).
    pub authenticated_principal: Option<String>,
    /// POSIX epoch seconds at which the resolver produced the
    /// value.
    pub at_unix_ms: i64,
}

impl From<fc_authz_request::Provenance> for ProvenanceView {
    fn from(p: fc_authz_request::Provenance) -> Self {
        Self {
            resolver_kind: p.resolver_kind,
            authenticated_principal: p.authenticated_principal,
            at_unix_ms: p.at,
        }
    }
}

/// FC-0029 §15 requirement — WitRecord mirror of
/// [`fc_authz_request::Requirement`] in spec-shape parity: carries
/// the full `satisfied: option<satisfied-value>` +
/// `provenance: option<provenance>` fields via [`SatisfiedValueView`]
/// and [`ProvenanceView`] derives.
///
/// Wire form:
/// ```text
/// record {
///     id: string,
///     resolver-kind: string,
///     attribute: string,
///     details: option<string>,
///     satisfied: option<satisfied-value-view>,
///     provenance: option<provenance-view>,
///     target-principal: option<string>,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct RequirementView {
    /// Store-unique id inside the enclosing request.
    pub id: String,
    /// Which resolver flavour is expected to satisfy this
    /// requirement.
    pub resolver_kind: String,
    /// The attribute name the policy queried against.
    pub attribute: String,
    /// Free-form details the resolver may inspect.
    pub details: Option<String>,
    /// Value provided by the resolver, if satisfied.
    pub satisfied: Option<SatisfiedValueView>,
    /// Provenance of `satisfied`, if satisfied.
    pub provenance: Option<ProvenanceView>,
    /// FC-0030 §2.2 — the principal (or role) eligible to satisfy
    /// this requirement, if the policy constrained the responder.
    pub target_principal: Option<String>,
}

impl From<InternalRequirement> for RequirementView {
    fn from(r: InternalRequirement) -> Self {
        Self {
            id: r.id.as_str().to_owned(),
            resolver_kind: r.resolver_kind,
            attribute: r.attribute,
            details: r.details,
            satisfied: r.satisfied.map(Into::into),
            provenance: r.provenance.map(Into::into),
            target_principal: r.target_principal,
        }
    }
}

/// FC-0029 §33 scope — WitVariant mirror of [`fc_authz_request::Scope`].
/// Wire form: `variant { one-shot | repository(string) | session(string) | time-bounded(s64) }`.
///
/// The `TimeBounded` case is flattened to a single-field tuple
/// carrying the deadline (POSIX epoch seconds) rather than the
/// named-field record `{ until }` the internal type uses — WIT
/// tuple-vs-record framing is orthogonal to the derive's Value
/// shape and the flat form is friendlier for guest decoders.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ScopeView {
    /// Single invocation.
    OneShot,
    /// Bound to a repository / project identifier.
    Repository(String),
    /// Bound to an authenticated session id.
    Session(String),
    /// Bound to a wall-clock deadline (POSIX epoch seconds).
    TimeBounded(i64),
}

impl From<Scope> for ScopeView {
    fn from(s: Scope) -> Self {
        match s {
            Scope::OneShot => ScopeView::OneShot,
            Scope::Repository(v) => ScopeView::Repository(v),
            Scope::Session(v) => ScopeView::Session(v),
            Scope::TimeBounded { until } => ScopeView::TimeBounded(until),
        }
    }
}

/// FC-0029 §33 use-count — WitVariant mirror of
/// [`fc_authz_request::UseCount`].
/// Wire form: `variant { one-shot | bounded(u32) | unlimited }`.
///
/// Same flattening posture as [`ScopeView`] — the `Bounded` case
/// carries a naked `u32 remaining` rather than the internal
/// `{ remaining: u32 }` record.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum UseCountView {
    /// Exactly one invocation.
    OneShot,
    /// Finite invocation budget.
    Bounded(u32),
    /// Unbounded invocations.
    Unlimited,
}

impl From<UseCount> for UseCountView {
    fn from(u: UseCount) -> Self {
        match u {
            UseCount::OneShot => UseCountView::OneShot,
            UseCount::Bounded { remaining } => UseCountView::Bounded(remaining),
            UseCount::Unlimited => UseCountView::Unlimited,
        }
    }
}

/// FC-0029 §33 capability-reference — WitRecord mirror of
/// [`fc_authz_request::CapabilityReference`]. Composes
/// [`ScopeView`] + [`UseCountView`] as nested WitVariant fields;
/// proves derive recursion works across the full record-of-variants
/// shape without any handwritten `Value` plumbing.
///
/// Wire form:
/// ```text
/// record {
///     id: string,
///     operation-hash: list<u8>,
///     policy-version: u32,
///     scope: variant { one-shot | ... },
///     use-count: variant { one-shot | ... },
///     expires-at: option<s64>,
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct CapabilityReferenceView {
    /// Opaque cap id the manager assigns on Allowed.
    pub id: String,
    /// FC-0029 §30 — the operation this capability authorizes.
    pub operation_hash: Vec<u8>,
    /// FC-0029 §32 — policy version at issuance.
    pub policy_version: u32,
    /// FC-0029 §33 — invocation scope.
    pub scope: ScopeView,
    /// FC-0029 §33 — invocation budget.
    pub use_count: UseCountView,
    /// Optional POSIX-time expiry (seconds).
    pub expires_at: Option<i64>,
}

impl From<CapabilityReference> for CapabilityReferenceView {
    fn from(c: CapabilityReference) -> Self {
        Self {
            id: c.id,
            operation_hash: c.operation_hash.0,
            policy_version: c.policy_version,
            scope: c.scope.into(),
            use_count: c.use_count.into(),
            expires_at: c.expires_at,
        }
    }
}

/// FC-0029 §5 denial mirror — WitRecord over [`fc_authz_request::Denial`].
/// Small enough to carry both fields verbatim; used as a nested
/// payload inside [`AuthorizationOutcomeView::Denied`].
///
/// Wire form: `record { code, message }`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct DenialView {
    /// Stable code — matches [`fc_authz_request::Denial::code`].
    pub code: String,
    /// Human-readable detail.
    pub message: String,
}

/// FC-0029 §10 authorization-outcome — WitVariant-derived mirror of
/// the WIT `authorization-outcome` variant. Fully-typed payloads:
/// `Allowed(CapabilityReferenceView)` (a WitRecord composing two
/// nested WitVariants — [`ScopeView`] + [`UseCountView`]),
/// `Denied(DenialView)` (a WitRecord), and `Waiting(u32)` (still
/// simplified; the full WaitingState WitRecord lands with the
/// Requirement-list mirror as a follow-on slice).
///
/// Wire form:
/// ```text
/// variant {
///     allowed(record { id, operation-hash, policy-version, scope, use-count, expires-at }),
///     denied(record { code, message }),
///     waiting(u32),
/// }
/// ```
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum AuthorizationOutcomeView {
    /// Terminal `Allowed`. Payload: the fully-shaped
    /// [`CapabilityReferenceView`].
    Allowed(CapabilityReferenceView),
    /// Terminal `Denied`. Payload: [`DenialView`] with code +
    /// message.
    Denied(DenialView),
    /// Non-terminal `Waiting`. Payload: current requirement count.
    /// The full-shape WaitingState WitRecord lands with the
    /// Requirement WitRecord mirror.
    Waiting(u32),
}

impl AuthorizationOutcomeView {
    fn from_outcome(outcome: AuthorizationOutcome) -> Self {
        match outcome {
            AuthorizationOutcome::Allowed(cap) => {
                AuthorizationOutcomeView::Allowed(cap.into())
            }
            AuthorizationOutcome::Denied(denial) => {
                AuthorizationOutcomeView::Denied(DenialView {
                    code: denial.code,
                    message: denial.message,
                })
            }
            AuthorizationOutcome::Waiting(state) => {
                AuthorizationOutcomeView::Waiting(
                    u32::try_from(state.requirements.len()).unwrap_or(u32::MAX),
                )
            }
        }
    }
}

/// FC-0029 §22 request-snapshot summary — a WitRecord-derived
/// mirror that carries the small, telemetry-shaped subset of the
/// full `request-snapshot` WIT record. Suitable when a caller
/// wants request-level state without paying the cost of
/// serialising the requirement list + outcome variant. For the
/// spec-shape parity variant see [`FullRequestSnapshotView`].
///
/// Field names snake→kebab automatically per the wasmos WitRecord
/// derive; the wire form is
/// `record { id, state, is-terminal, requirement-count,
/// created-at-ms, updated-at-ms }`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct RequestSnapshotView {
    /// Opaque request id — stringified per FC-0029 §7.
    pub id: String,
    /// State discriminant as a kebab-lower string
    /// (`"waiting"` / `"allowed"` / `"denied"` / `"expired"` /
    /// `"cancelled"`).
    pub state: String,
    /// Whether `state` is one of the terminal variants.
    pub is_terminal: bool,
    /// Number of requirements currently attached to the request.
    /// A live-view caller can decide whether to fetch the full list
    /// separately.
    pub requirement_count: u32,
    /// FC-0029 §7 `created_at` — POSIX epoch seconds, mirrored
    /// verbatim from the store.
    pub created_at_ms: i64,
    /// FC-0029 §7 `updated_at` — advances on every state or
    /// requirement change.
    pub updated_at_ms: i64,
}

/// FC-0029 §22 sync host bindings over a [`WakingManager`].
///
/// Constructed once, registered under the interface name
/// `fortunecookie:authorization-request/requests@0.1.0`. Cheap to
/// clone — `WakingManager` is `Arc` internally.
#[derive(Clone)]
pub struct RequestsHost {
    waking: WakingManager,
}

impl RequestsHost {
    /// Wrap `waking` so a wasmos adapter can install it as a host
    /// import into a component instance.
    pub fn new(waking: WakingManager) -> Self {
        Self { waking }
    }

    /// Underlying [`WakingManager`], for tests or callers that
    /// want to drive the same wake registry a guest reaches.
    pub fn waking(&self) -> &WakingManager {
        &self.waking
    }
}

#[host_iface(sync)]
impl RequestsHost {
    /// FC-0029 §17 caller cancel — `Waiting → Cancelled`. The
    /// manager transitions the request and fires the wake registry;
    /// any pending `wait_for_terminal` future resolves with the
    /// stored outcome (which for Cancelled is `None`, surfacing
    /// `WaitError::TerminalWithoutOutcome` — that shape is expected
    /// until §46 grows a cancel-outcome variant).
    ///
    /// Auto-kebab: `cancel` → `cancel`.
    fn cancel(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<()> {
        let request_id = fc_authz_request::RequestId::new(request_id);
        self.waking
            .cancel(&request_id)
            .map_err(|e| RuntimeError::msg(format!("cancel failed: {e}")))
    }

    /// FC-0029 §17 deadline-driven expiry — `Waiting → Expired`.
    /// A future async manager (Phase 2+) schedules this off the
    /// request's deadline; today it's an operator-driven poke.
    ///
    /// Auto-kebab: `expire` → `expire`.
    fn expire(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<()> {
        let request_id = fc_authz_request::RequestId::new(request_id);
        self.waking
            .expire(&request_id)
            .map_err(|e| RuntimeError::msg(format!("expire failed: {e}")))
    }

    /// FC-0029 §22 partial `get` — returns the request's current
    /// state as a string discriminant (`"waiting"`, `"allowed"`,
    /// `"denied"`, `"expired"`, `"cancelled"`). This is the
    /// derive-free slice of the full `get -> request-snapshot`
    /// surface; the record-returning slice lands alongside the
    /// WitRecord derive for `request-snapshot`.
    ///
    /// Auto-kebab: `get_state` → `get-state`.
    fn get_state(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<String> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("get_state: {e}")))?;
        Ok(format!("{:?}", snap.state).to_lowercase())
    }

    /// FC-0029 §30 operation-hash derivation — takes an
    /// [`OperationView`] WitRecord ARG (proving the arg-lift path
    /// for WitRecord types) and returns the canonical-CBOR +
    /// SHA-256 32-byte hash `fc-authz-cap` computes.
    ///
    /// Guest code calling `authorization.authorize(op)` needs the
    /// same hash to correlate a later capability with the request
    /// it derived from; exposing it as a host-side helper avoids
    /// reimplementing canonical CBOR in every guest.
    ///
    /// Auto-kebab: `hash_operation` → `hash-operation`.
    fn hash_operation(
        &self,
        _ctx: &mut HostCallContext<'_>,
        op: OperationView,
    ) -> RuntimeResult<Vec<u8>> {
        let internal: InternalOperation = op.into();
        Ok(fc_authz_cap::derive_operation_hash(&internal).0)
    }

    /// FC-0029 §17 typed state — returns the [`RequestStateView`]
    /// WitEnum directly. Companion to [`Self::get_state`] (which
    /// returns a stringified discriminant); guests using the wasmos
    /// derive path prefer this over the string form for exhaustive
    /// pattern matches.
    ///
    /// Auto-kebab: `get_state_typed` → `get-state-typed`.
    fn get_state_typed(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<RequestStateView> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("get_state_typed: {e}")))?;
        Ok(snap.state.into())
    }

    /// Convenience — reports whether the request has reached a
    /// terminal state. Same information as `get_state`, but avoids
    /// the round-trip discriminant parsing on the caller side.
    ///
    /// Auto-kebab: `is_terminal` → `is-terminal`.
    fn is_terminal(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<bool> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("is_terminal: {e}")))?;
        Ok(!matches!(
            snap.state,
            fc_authz_request::RequestState::Waiting
        ))
    }

    /// FC-0029 §22 `get-requirements` — list<RequirementView>.
    /// Returns the current set of requirements attached to the
    /// request, each as a [`RequirementView`] WitRecord. This
    /// exercises the `Vec<T: WitBridge>` auto-lift on the
    /// wasmos `#[host_iface]` return path.
    ///
    /// Auto-kebab: `get_requirements` → `get-requirements`.
    fn get_requirements(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<Vec<RequirementView>> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("get_requirements: {e}")))?;
        Ok(snap.requirements.into_iter().map(Into::into).collect())
    }

    /// FC-0029 §22 `get-snapshot-full` — spec-shape parity with
    /// the WIT `request-snapshot` record. Returns a
    /// [`FullRequestSnapshotView`] including the nested
    /// `list<requirement-view>` and `option<authorization-outcome-view>`
    /// fields. Callers who want just state + counts (dashboards,
    /// pollers) use [`Self::get_snapshot`] to avoid the extra
    /// serialisation cost.
    ///
    /// Auto-kebab: `get_snapshot_full` → `get-snapshot-full`.
    fn get_snapshot_full(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<FullRequestSnapshotView> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("get_snapshot_full: {e}")))?;
        Ok(FullRequestSnapshotView {
            id: snap.id.as_str().to_owned(),
            state: snap.state.into(),
            outcome: snap.outcome.map(AuthorizationOutcomeView::from_outcome),
            requirements: snap.requirements.into_iter().map(Into::into).collect(),
            created_at_ms: snap.created_at,
            updated_at_ms: snap.updated_at,
        })
    }

    /// FC-0029 §22 `get` — telemetry-shaped snapshot summary.
    /// Returns a [`RequestSnapshotView`] WitRecord (id + state +
    /// is-terminal + requirement-count + timestamps). The full
    /// spec surface with nested requirements + outcome variant
    /// lands as a separate slice.
    ///
    /// Auto-kebab: `get_snapshot` → `get-snapshot`.
    fn get_snapshot(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<RequestSnapshotView> {
        let id = fc_authz_request::RequestId::new(request_id);
        let snap = self
            .waking
            .poll_snapshot(&id)
            .map_err(|e| RuntimeError::msg(format!("get_snapshot: {e}")))?;
        let state = format!("{:?}", snap.state).to_lowercase();
        let is_terminal =
            !matches!(snap.state, fc_authz_request::RequestState::Waiting);
        Ok(RequestSnapshotView {
            id: snap.id.as_str().to_owned(),
            state,
            is_terminal,
            requirement_count: u32::try_from(snap.requirements.len())
                .unwrap_or(u32::MAX),
            created_at_ms: snap.created_at,
            updated_at_ms: snap.updated_at,
        })
    }

    /// FC-0029 §23/§24 `poll-next-event` — pre-stream substitute
    /// for `events.subscribe(request-id) -> stream<request-event>`.
    /// Returns the next event with `sequence >= from_sequence`, or
    /// `None` when no such event exists yet.
    ///
    /// A guest polls this in a loop, advancing `from_sequence` past
    /// each event it receives; the wire behaviour is identical to
    /// a stream subscription except the guest owns pacing. This
    /// works today with only wasmos primitives that already exist
    /// (`option<record>` return); a true `stream<T>` binding waits
    /// on `wasmos-runtime-api` growing a host-side stream primitive
    /// (currently `Value::Stream` is defined but has no
    /// `StreamWriter` / `open_stream` helper to construct one from
    /// a Rust future).
    ///
    /// Auto-kebab: `poll_next_event` → `poll-next-event`.
    fn poll_next_event(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
        from_sequence: u64,
    ) -> RuntimeResult<Option<RequestEventView>> {
        let id = fc_authz_request::RequestId::new(request_id);
        let events = self
            .waking
            .manager()
            .store()
            .events(&id)
            .map_err(|e| RuntimeError::msg(format!("poll_next_event: {e}")))?;
        Ok(events
            .into_iter()
            .find(|e| e.sequence >= from_sequence)
            .map(RequestEventView::from_event))
    }

    /// FC-0029 §22 `add-requirement` — post-hoc adds a requirement
    /// to a live request. The manager rejects on terminal requests.
    /// Fires the wake registry so a pending waiter sees the state
    /// bump; note the request stays `Waiting` (adding a requirement
    /// never drives a terminal transition on its own).
    ///
    /// Takes flat scalar args instead of a `requirement` record so
    /// this slice stays free of the WitRecord derive; the
    /// record-taking slice lands alongside `requirement`'s derive.
    ///
    /// Auto-kebab: `add_requirement` → `add-requirement`.
    fn add_requirement(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
        requirement_id: String,
        resolver_kind: String,
        attribute: String,
    ) -> RuntimeResult<()> {
        let id = fc_authz_request::RequestId::new(request_id);
        let requirement = fc_authz_request::Requirement {
            id: fc_authz_request::RequirementId::new(requirement_id),
            resolver_kind,
            attribute,
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        self.waking
            .add_requirement(&id, requirement)
            .map_err(|e| RuntimeError::msg(format!("add_requirement: {e}")))
    }
}

/// FC-0029 §22 async host-side companion to [`RequestsHost`].
///
/// Async methods live in a separate `#[host_iface]` (no `(sync)`)
/// impl because the emitted trait polarity differs — the async
/// variant emits `impl HostCall` (async_trait), the sync variant
/// emits `impl SyncHostCall`. A caller registers BOTH under the
/// same interface if they want the full surface (or picks one to
/// start); the wire dispatch names never collide because each
/// method's kebab-cased name lives in its own trait implementation
/// slot.
#[derive(Clone)]
pub struct RequestsHostAsync {
    waking: WakingManager,
}

impl RequestsHostAsync {
    /// Wrap `waking` for async host-import registration.
    pub fn new(waking: WakingManager) -> Self {
        Self { waking }
    }
}

#[host_iface]
impl RequestsHostAsync {
    /// FC-0029 §22 `wait` — resolve when the request reaches a
    /// terminal state, then return the terminal-state name as a
    /// string discriminant (`"allowed"`, `"denied"`, `"expired"`,
    /// or `"cancelled"`).
    ///
    /// This is the async-surface analogue of [`RequestsHost::cancel`]
    /// / [`RequestsHost::expire`] but sitting on top of
    /// [`WakingManager::wait_for_terminal`]. Returning a string
    /// discriminant instead of the full `authorization-outcome`
    /// variant keeps this slice free of the WitVariant / WitRecord
    /// derives that the full §22-§23 surface will grow — that shape
    /// lands in a follow-on slice on the same substrate.
    ///
    /// Auto-kebab: `wait_terminal_kind` → `wait-terminal-kind`.
    async fn wait_terminal_kind(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<String> {
        let id = fc_authz_request::RequestId::new(request_id);
        match self.waking.wait_for_terminal(id).await {
            Ok(AuthorizationOutcome::Allowed(_)) => Ok("allowed".into()),
            Ok(AuthorizationOutcome::Denied(_)) => Ok("denied".into()),
            Ok(AuthorizationOutcome::Waiting(_)) => {
                // Never fires — wait_for_terminal only resolves on
                // terminal states. Belt-and-braces.
                Err(RuntimeError::msg(
                    "wait_for_terminal returned Waiting — store invariant",
                ))
            }
            // TerminalWithoutOutcome fires for Cancelled / Expired
            // (the store doesn't yet stamp an outcome on those). We
            // don't have a per-transition kind here, so fall back to
            // reading the store's state directly.
            Err(WaitError::TerminalWithoutOutcome(id)) => {
                let snap = self
                    .waking
                    .poll_snapshot(&id)
                    .map_err(|e| RuntimeError::msg(format!("snapshot: {e}")))?;
                Ok(format!("{:?}", snap.state).to_lowercase())
            }
            Err(e) => Err(RuntimeError::msg(format!("wait failed: {e}"))),
        }
    }

    /// FC-0029 §20 `authorization.authorize` — request
    /// authorization for `op`, with no additional requirements.
    /// Returns the manager's outcome immediately (Waiting /
    /// Allowed / Denied) as a fully-typed
    /// [`AuthorizationOutcomeView`]. A caller who wants to attach
    /// pre-declared requirements uses the manager crate's
    /// `AuthorizeInput` directly today; a follow-on slice can add
    /// a `authorize-with-requirements` overload once the
    /// Requirement WitRecord arg-lift path is exercised.
    ///
    /// Auto-kebab: `authorize` → `authorize`.
    async fn authorize(
        &self,
        _ctx: &mut HostCallContext<'_>,
        op: OperationView,
    ) -> RuntimeResult<AuthorizationOutcomeView> {
        let internal_op: InternalOperation = op.into();
        let hash = fc_authz_cap::derive_operation_hash(&internal_op);
        let input = fc_authz_manager::AuthorizeInput {
            operation_hash: hash,
            requirements: vec![],
            audit_context: None,
            capability_policy: None,
        };
        let (_id, outcome) = self
            .waking
            .authorize(input)
            .map_err(|e| RuntimeError::msg(format!("authorize: {e}")))?;
        Ok(AuthorizationOutcomeView::from_outcome(outcome))
    }

    /// FC-0029 §22 `wait` — resolve when the request reaches a
    /// terminal state and return the full
    /// [`AuthorizationOutcomeView`] variant. Companion to
    /// [`Self::wait_terminal_kind`] — this slice exercises the
    /// WitVariant derive on the wire form, with simplified
    /// payloads (case + string/u32) rather than the full nested
    /// records. The record-payload slice lands alongside those
    /// companion derives.
    ///
    /// Auto-kebab: `wait_outcome` → `wait-outcome`.
    async fn wait_outcome(
        &self,
        _ctx: &mut HostCallContext<'_>,
        request_id: String,
    ) -> RuntimeResult<AuthorizationOutcomeView> {
        let id = fc_authz_request::RequestId::new(request_id);
        match self.waking.wait_for_terminal(id).await {
            Ok(outcome) => Ok(AuthorizationOutcomeView::from_outcome(outcome)),
            // Cancelled / Expired: no outcome on the store. Surface
            // as `Denied(<state>)` to keep the variant total —
            // richer semantics wait for §46's cancel/expire outcome
            // variants.
            Err(WaitError::TerminalWithoutOutcome(id)) => {
                let snap = self
                    .waking
                    .poll_snapshot(&id)
                    .map_err(|e| RuntimeError::msg(format!("snapshot: {e}")))?;
                let code = format!("{:?}", snap.state).to_lowercase();
                Ok(AuthorizationOutcomeView::Denied(DenialView {
                    code: format!("terminal-without-outcome:{code}"),
                    message: format!(
                        "request {id} reached terminal state {code} without a persisted outcome"
                    ),
                }))
            }
            Err(e) => Err(RuntimeError::msg(format!("wait_outcome: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WakeRegistry;
    use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
    use fc_authz_request::{
        OperationHash, RequestState, Requirement, RequirementId, SatisfiedValue,
    };
    use fc_authz_store::MemoryAuthorizationStore;
    use fc_resolver::{ResolutionStatus, Resolver, ResolverRegistry, RetryPolicy};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    use wasmos_runtime_api::{HostCallCtxImpl, HostImports, Value};

    struct PendingResolver;
    impl Resolver for PendingResolver {
        fn kind(&self) -> &str {
            "static-pending"
        }
        fn retry_policy(&self) -> RetryPolicy {
            RetryPolicy::Never
        }
        fn resolve(
            &self,
            _r: &fc_authz_request::RequestId,
            _q: &Requirement,
        ) -> ResolutionStatus {
            ResolutionStatus::Pending
        }
    }

    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            panic!("test handler shouldn't need new_host_resource")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            panic!("test handler shouldn't need resource_rep")
        }
    }

    fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let counter = Arc::new(AtomicI64::new(100));
        Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
    }

    fn require(id: &str) -> Requirement {
        Requirement {
            id: RequirementId::new(id),
            resolver_kind: "static-pending".into(),
            attribute: "x".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    fn build_waking() -> WakingManager {
        let store = Arc::new(MemoryAuthorizationStore::new());
        let mut registry = ResolverRegistry::new();
        registry.register(Arc::new(PendingResolver));
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            registry,
            ticking_clock(),
        ));
        WakingManager::new(manager, WakeRegistry::new())
    }

    #[tokio::test]
    async fn requests_cancel_via_host_iface_transitions_to_cancelled() {
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"cancel-test".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");

        // Install via HostImports — the same registration the
        // wasmos adapter's install_host_imports consumes.
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .expect("registered");

        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let out = handler
            .call(&mut ctx, "cancel", vec![Value::String(id.as_str().into())])
            .await
            .expect("cancel dispatch");
        assert!(out.is_empty(), "cancel returns unit");

        let snapshot = waking.poll_snapshot(&id).expect("snapshot");
        assert_eq!(snapshot.state, RequestState::Cancelled);
    }

    #[tokio::test]
    async fn requests_expire_via_host_iface_transitions_to_expired() {
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"expire-test".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");

        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();

        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        handler
            .call(&mut ctx, "expire", vec![Value::String(id.as_str().into())])
            .await
            .expect("expire dispatch");

        let snapshot = waking.poll_snapshot(&id).expect("snapshot");
        assert_eq!(snapshot.state, RequestState::Expired);
    }

    #[tokio::test]
    async fn requests_async_wait_terminal_kind_resolves_after_cancel() {
        // Async #[host_iface] slice: wait_terminal_kind awaits
        // WakingManager::wait_for_terminal, then converts the
        // resolved state into a string discriminant. Drive
        // Waiting → Cancelled from a peer task and assert the
        // handler resolves with "cancelled".
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"async-wait".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");

        let async_host = RequestsHostAsync::new(waking.clone());
        let imports = HostImports::new().register(
            "fortunecookie:authorization-request/requests@0.1.0",
            std::sync::Arc::new(async_host),
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .expect("registered");

        // Spawn the handler's wait_terminal_kind future first,
        // then transition the request from a peer task.
        let request_id_str = id.as_str().to_owned();
        let handler_clone = handler.clone();
        let wait_task = tokio::spawn(async move {
            let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
            let mut ctx = HostCallContext::new(boxed);
            handler_clone
                .call(
                    &mut ctx,
                    "wait-terminal-kind",
                    vec![Value::String(request_id_str)],
                )
                .await
        });

        // Yield to give the wait future a chance to register its
        // waker, then drive the transition.
        tokio::task::yield_now().await;
        waking.cancel(&id).expect("cancel");

        let out = wait_task.await.expect("join").expect("handler resolves");
        assert_eq!(out, vec![Value::String("cancelled".into())]);
    }

    #[tokio::test]
    async fn requests_get_state_returns_kebab_discriminant() {
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"get-state".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let out = handler
            .call(&mut ctx, "get-state", vec![Value::String(id.as_str().into())])
            .await
            .expect("get-state");
        assert_eq!(out, vec![Value::String("waiting".into())]);

        // Transition to Cancelled and verify the discriminant flips.
        waking.cancel(&id).unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let out = handler
            .call(&mut ctx, "get-state", vec![Value::String(id.as_str().into())])
            .await
            .unwrap();
        assert_eq!(out, vec![Value::String("cancelled".into())]);
    }

    #[tokio::test]
    async fn requests_is_terminal_reports_state_flip() {
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"is-terminal".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();

        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let out = handler
            .call(
                &mut ctx,
                "is-terminal",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .unwrap();
        assert_eq!(out, vec![Value::Bool(false)]);

        waking.expire(&id).unwrap();

        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let out = handler
            .call(
                &mut ctx,
                "is-terminal",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .unwrap();
        assert_eq!(out, vec![Value::Bool(true)]);
    }

    #[tokio::test]
    async fn requests_get_snapshot_returns_witrecord_view() {
        // First WitRecord-derived slice: verify the returned
        // Value matches the WitRecord's field-wise shape, and
        // that from_value round-trips it back into the mirror
        // type.
        use wasmos_runtime_api::WitBridge;

        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"snap-view".to_vec()),
                requirements: vec![require("R1"), require("R2")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let mut out = handler
            .call(
                &mut ctx,
                "get-snapshot",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("get-snapshot");
        assert_eq!(out.len(), 1, "single record return");
        let record_val = out.pop().unwrap();

        // Decode the Value back into RequestSnapshotView through
        // the WitRecord derive — proves both directions.
        let view = RequestSnapshotView::from_value(record_val)
            .expect("WitRecord round-trip");
        assert_eq!(view.id, id.as_str());
        assert_eq!(view.state, "waiting");
        assert!(!view.is_terminal);
        assert_eq!(view.requirement_count, 2);
        assert!(view.created_at_ms > 0);
        assert!(view.updated_at_ms >= view.created_at_ms);
    }

    #[tokio::test]
    async fn requests_async_wait_outcome_yields_witvariant() {
        // First WitVariant slice: wait_outcome awaits terminal and
        // returns the AuthorizationOutcomeView variant. Cancelled
        // maps through the "terminal-without-outcome" bridge into
        // Denied. Downstream can decode the wire Value back into
        // the mirror type via WitVariant::from_value.
        use wasmos_runtime_api::WitBridge;

        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"wait-outcome".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let async_host = RequestsHostAsync::new(waking.clone());
        let imports = HostImports::new().register(
            "fortunecookie:authorization-request/requests@0.1.0",
            std::sync::Arc::new(async_host),
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .expect("registered");

        let request_id_str = id.as_str().to_owned();
        let handler_clone = handler.clone();
        let wait_task = tokio::spawn(async move {
            let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
            let mut ctx = HostCallContext::new(boxed);
            handler_clone
                .call(
                    &mut ctx,
                    "wait-outcome",
                    vec![Value::String(request_id_str)],
                )
                .await
        });

        tokio::task::yield_now().await;
        waking.cancel(&id).expect("cancel");

        let mut out = wait_task.await.expect("join").expect("handler resolves");
        assert_eq!(out.len(), 1, "single variant return");
        let variant_val = out.pop().unwrap();

        let view = AuthorizationOutcomeView::from_value(variant_val)
            .expect("WitVariant round-trip");
        // Cancelled produces the "terminal-without-outcome:cancelled"
        // synthetic DenialView — proves the variant decodes AND
        // the nested WitRecord payload decodes with it (both
        // `code` and `message` fields survive the wire round-trip).
        match view {
            AuthorizationOutcomeView::Denied(denial) => {
                assert!(
                    denial.code.contains("cancelled"),
                    "expected cancelled code: {denial:?}"
                );
                assert!(
                    denial.message.contains("cancelled"),
                    "expected cancelled in message: {denial:?}"
                );
            }
            other => panic!("expected Denied variant, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn requests_async_wait_outcome_allowed_carries_full_capability_view() {
        // Fully-shaped Allowed path — proves the nested
        // WitVariant → WitRecord → WitVariant recursion works
        // end-to-end. Zero-requirements → immediate Allowed;
        // the manager mints a stub CapabilityReference; wait-outcome
        // resolves with AuthorizationOutcomeView::Allowed carrying
        // the full CapabilityReferenceView with nested ScopeView +
        // UseCountView derivatives.
        use fc_authz_manager::AuthorizationRequestManager;
        use fc_resolver_test::DeterministicResolver;
        use wasmos_runtime_api::WitBridge;

        let store = Arc::new(MemoryAuthorizationStore::new());
        let mut registry = ResolverRegistry::new();
        registry.register(Arc::new(DeterministicResolver::new()));
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            registry,
            ticking_clock(),
        ));
        let waking = WakingManager::new(manager, WakeRegistry::new());

        // Zero-requirements → immediate Allowed with the pre-Phase-3
        // stub CapabilityReference (Scope::OneShot, UseCount::OneShot,
        // policy_version = 0, no expiry).
        let (id, _outcome) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"allowed-cap".to_vec()),
                requirements: vec![],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");

        let async_host = RequestsHostAsync::new(waking.clone());
        let imports = HostImports::new().register(
            "fortunecookie:authorization-request/requests@0.1.0",
            std::sync::Arc::new(async_host),
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        // Request already terminal — wait-outcome resolves
        // immediately from the poll path.
        let mut out = handler
            .call(
                &mut ctx,
                "wait-outcome",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("wait-outcome");
        let variant_val = out.pop().unwrap();
        let view = AuthorizationOutcomeView::from_value(variant_val)
            .expect("outcome view round-trip");

        match view {
            AuthorizationOutcomeView::Allowed(cap) => {
                // Manager assigns cap-<request-id> as stub id.
                assert!(
                    cap.id.starts_with("cap-"),
                    "unexpected cap.id: {}",
                    cap.id
                );
                // Pre-Phase-3 stub fields.
                assert_eq!(cap.policy_version, 0);
                assert_eq!(cap.expires_at, None);
                // Nested variants decoded through their own derives.
                assert!(matches!(cap.scope, ScopeView::OneShot));
                assert!(matches!(cap.use_count, UseCountView::OneShot));
                // operation_hash survives byte-for-byte.
                assert_eq!(cap.operation_hash, b"allowed-cap");
            }
            other => panic!("expected Allowed variant, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn requests_get_requirements_returns_list_of_witrecords() {
        // list<WitRecord> return path via the wasmos derive's
        // Vec<T> auto-lift. Adds two requirements at authorize
        // time, calls get-requirements, decodes each element
        // back into RequirementView through WitBridge, and
        // asserts fields survive.
        use wasmos_runtime_api::WitBridge;

        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"get-reqs".to_vec()),
                requirements: vec![require("R1"), require("R2")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let mut out = handler
            .call(
                &mut ctx,
                "get-requirements",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("get-requirements");
        assert_eq!(out.len(), 1, "single list return");
        let list_val = out.pop().unwrap();

        // The wire form is Value::List of records; decode each
        // element through RequirementView::from_value.
        let list = match list_val {
            Value::List(items) => items,
            other => panic!("expected Value::List, got {other:?}"),
        };
        assert_eq!(list.len(), 2);
        let views: Vec<RequirementView> = list
            .into_iter()
            .map(|v| RequirementView::from_value(v).expect("record round-trip"))
            .collect();
        assert_eq!(views[0].id, "R1");
        assert_eq!(views[0].resolver_kind, "static-pending");
        assert_eq!(views[0].attribute, "x");
        assert!(views[0].satisfied.is_none());
        assert!(views[0].provenance.is_none());
        assert_eq!(views[1].id, "R2");
    }

    #[tokio::test]
    async fn requests_get_requirements_shows_satisfied_and_provenance() {
        // Satisfied-path check: after submit_fact, RequirementView
        // carries the full satisfied: option<satisfied-value-view>
        // plus provenance: option<provenance-view>. Proves both
        // Options + the nested WitVariant/WitRecord derive.
        use fc_authz_manager::AuthorizationRequestManager;
        use fc_resolver_test::DeterministicResolver;
        use wasmos_runtime_api::WitBridge;

        let store = Arc::new(MemoryAuthorizationStore::new());
        let resolver = Arc::new(DeterministicResolver::new());
        let mut registry = ResolverRegistry::new();
        registry.register(resolver.clone());
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            registry,
            ticking_clock(),
        ));
        let waking = WakingManager::new(manager, WakeRegistry::new());

        let req = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "deterministic".into(),
            attribute: "human.confirmed".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"satisfied-req".to_vec()),
                requirements: vec![req],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        // Drive to Allowed with a specific SatisfiedValue.
        resolver.set_response(
            id.clone(),
            RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
        );
        waking
            .submit_fact(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                "deterministic",
            )
            .expect("submit");

        let host = RequestsHost::new(waking);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let mut out = handler
            .call(
                &mut ctx,
                "get-requirements",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("get-requirements");
        let list_val = out.pop().unwrap();
        let list = match list_val {
            Value::List(items) => items,
            other => panic!("expected list: {other:?}"),
        };
        let view = RequirementView::from_value(list.into_iter().next().unwrap())
            .expect("requirement view");
        assert_eq!(view.id, "R1");
        assert!(matches!(
            view.satisfied,
            Some(SatisfiedValueView::Boolean(true))
        ));
        let provenance = view.provenance.expect("provenance populated");
        assert_eq!(provenance.resolver_kind, "deterministic");
    }

    #[tokio::test]
    async fn requests_get_state_typed_returns_witenum() {
        use wasmos_runtime_api::WitBridge;

        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"typed-state".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let mut out = handler
            .call(
                &mut ctx,
                "get-state-typed",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("get-state-typed");
        let enum_val = out.pop().unwrap();
        let view = RequestStateView::from_value(enum_val).expect("enum decode");
        assert_eq!(view, RequestStateView::Waiting);

        // Transition to Expired and re-fetch.
        waking.expire(&id).unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let mut out = handler
            .call(
                &mut ctx,
                "get-state-typed",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .unwrap();
        let view = RequestStateView::from_value(out.pop().unwrap()).unwrap();
        assert_eq!(view, RequestStateView::Expired);
    }

    #[tokio::test]
    async fn requests_hash_operation_takes_witrecord_arg() {
        // WitRecord ARG-lift path — proves the wasmos derive
        // decodes an OperationView from a Value::Record on the way
        // in. Also verifies the returned hash matches
        // fc_authz_cap::derive_operation_hash directly.
        use fc_authz_request::Operation as InternalOperation;
        use wasmos_runtime_api::WitBridge;

        let waking = build_waking();
        let host = RequestsHost::new(waking);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let op = OperationView {
            interface: "wasi:filesystem/types@0.2.6".into(),
            method: "read-file".into(),
            resource: Some("descriptor:42".into()),
            arguments: vec![1, 2, 3, 4],
        };
        let op_value = op.clone().to_value();

        let mut out = handler
            .call(&mut ctx, "hash-operation", vec![op_value])
            .await
            .expect("hash-operation");
        let hash_val = out.pop().unwrap();

        // wasmos auto-lifts Vec<u8> as Value::Bytes (the WIT
        // `list<u8>` fast path) rather than a generic Value::List
        // of u8. Extract the bytes directly.
        let hash: Vec<u8> = match hash_val {
            Value::Bytes(b) => b.to_vec(),
            other => panic!("expected Value::Bytes, got {other:?}"),
        };
        assert_eq!(hash.len(), 32, "SHA-256 is 32 bytes");

        // Compare against a direct in-process derivation — proves
        // the arg-lift round-trip preserves the operation shape
        // exactly.
        let internal: InternalOperation = op.into();
        let expected = fc_authz_cap::derive_operation_hash(&internal);
        assert_eq!(hash, expected.0);
    }

    #[tokio::test]
    async fn requests_async_authorize_yields_allowed_for_zero_requirements() {
        // Full round-trip on the §20 authorize entry point:
        // caller-supplied OperationView WitRecord arg → derives
        // hash → drives the manager → returns
        // AuthorizationOutcomeView (Allowed with nested
        // CapabilityReferenceView + Scope + UseCount variants).
        use wasmos_runtime_api::WitBridge;

        // Use a manager backed by a real (albeit no-op) resolver
        // registry so zero-requirements goes straight to Allowed.
        let waking = build_waking();
        let async_host = RequestsHostAsync::new(waking);
        let imports = HostImports::new().register(
            "fortunecookie:authorization-request/requests@0.1.0",
            std::sync::Arc::new(async_host),
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let op = OperationView {
            interface: "wasi:filesystem/types@0.2.6".into(),
            method: "read-file".into(),
            resource: Some("/tmp/example".into()),
            arguments: vec![0xde, 0xad, 0xbe, 0xef],
        };

        let mut out = handler
            .call(&mut ctx, "authorize", vec![op.to_value()])
            .await
            .expect("authorize");
        let outcome_val = out.pop().unwrap();
        let view = AuthorizationOutcomeView::from_value(outcome_val)
            .expect("outcome round-trip");

        match view {
            AuthorizationOutcomeView::Allowed(cap) => {
                assert!(cap.id.starts_with("cap-"));
                assert_eq!(cap.policy_version, 0);
                assert!(matches!(cap.scope, ScopeView::OneShot));
                assert!(matches!(cap.use_count, UseCountView::OneShot));
                // Hash was derived from the caller's op — verify.
                let internal: fc_authz_request::Operation = op.into();
                let expected =
                    fc_authz_cap::derive_operation_hash(&internal);
                assert_eq!(cap.operation_hash, expected.0);
            }
            other => panic!("expected Allowed for zero-requirements: {other:?}"),
        }
    }

    #[test]
    fn responses_challenge_view_round_trips_as_value() {
        // Shape-only test — no host_iface dispatch, just proves the
        // ChallengeView WitRecord derive lifts to/from Value cleanly.
        // A companion crate wraps HumanResponseService and hangs a
        // ResponsesHost off this same WitRecord.
        use wasmos_runtime_api::WitBridge;

        let ch = ChallengeView {
            id: "HC-9".into(),
            request_id: "FC-9".into(),
            action_class: "deploy.confirm".into(),
            prompt: Some("Confirm production deploy?".into()),
            expires_at: 1_800_000_000,
        };
        let value = ch.clone().to_value();
        let restored = ChallengeView::from_value(value).expect("round-trip");
        assert_eq!(restored, ch);
    }

    #[test]
    fn responses_response_result_view_round_trips_as_value() {
        // The nested AuthorizationOutcomeView composes cleanly — a
        // WitRecord whose only field is itself a WitVariant carrying
        // yet more nested records + variants (the fully-nested
        // Allowed case with CapabilityReferenceView + ScopeView +
        // UseCountView). Exercises the deepest derive recursion we
        // support today.
        use wasmos_runtime_api::WitBridge;

        let cap = CapabilityReferenceView {
            id: "cap-FC-9".into(),
            operation_hash: vec![0xab; 32],
            policy_version: 1,
            scope: ScopeView::TimeBounded(2_000_000_000),
            use_count: UseCountView::Bounded(3),
            expires_at: Some(2_000_000_000),
        };
        let result = ResponseResultView {
            outcome: AuthorizationOutcomeView::Allowed(cap.clone()),
            was_replay: false,
        };
        let value = result.clone().to_value();
        let restored = ResponseResultView::from_value(value).expect("round-trip");
        assert_eq!(restored, result);
        // Verify the Allowed(CapabilityReferenceView) payload
        // survives byte-verbatim.
        match restored.outcome {
            AuthorizationOutcomeView::Allowed(c) => assert_eq!(c, cap),
            other => panic!("expected Allowed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn requests_poll_next_event_yields_lifecycle_events() {
        // Pre-stream substitute for events.subscribe. Guest polls
        // with from_sequence advanced past each event; wire form
        // is `option<record>` which the wasmos derive supports
        // today without any new primitives.
        use wasmos_runtime_api::WitBridge;

        // Deterministic resolver so we can drive Waiting → Allowed
        // with predictable events.
        let store = Arc::new(MemoryAuthorizationStore::new());
        let resolver = Arc::new(fc_resolver_test::DeterministicResolver::new());
        let mut registry = ResolverRegistry::new();
        registry.register(resolver.clone());
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            registry,
            ticking_clock(),
        ));
        let waking = WakingManager::new(manager, WakeRegistry::new());

        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"poll-events".to_vec()),
                requirements: vec![require_deterministic("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        // Drive to Allowed by supplying the resolver value.
        resolver.set_response(
            id.clone(),
            RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
        );
        waking
            .submit_fact(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                "deterministic",
            )
            .expect("submit");

        let host = RequestsHost::new(waking);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();

        // Drain the event log from sequence 0. Expect Created (0)
        // → RequirementSatisfied (1) → DecisionAllowed (2) → None.
        let mut events: Vec<RequestEventView> = Vec::new();
        let mut next_seq: u64 = 0;
        for _ in 0..8 {
            let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
            let mut ctx = HostCallContext::new(boxed);
            let mut out = handler
                .call(
                    &mut ctx,
                    "poll-next-event",
                    vec![
                        Value::String(id.as_str().into()),
                        Value::U64(next_seq),
                    ],
                )
                .await
                .expect("poll");
            let opt_val = out.pop().unwrap();
            let opt: Option<RequestEventView> =
                <Option<RequestEventView> as WitBridge>::from_value(opt_val)
                    .expect("option round-trip");
            match opt {
                Some(ev) => {
                    next_seq = ev.sequence + 1;
                    events.push(ev);
                }
                None => break,
            }
        }
        assert_eq!(events.len(), 3, "3 lifecycle events");
        assert_eq!(events[0].kind, "created");
        assert_eq!(events[1].kind, "requirement-satisfied");
        assert_eq!(events[1].requirement_id.as_deref(), Some("R1"));
        assert_eq!(events[2].kind, "decision-allowed");
    }

    #[tokio::test]
    async fn requests_get_snapshot_full_carries_nested_requirements_and_outcome() {
        // Full-shape snapshot: FullRequestSnapshotView with
        // nested list<requirement-view> and
        // option<authorization-outcome-view>. Exercises the
        // deepest composition of derives — a WitRecord with a
        // list-of-WitRecords AND an option-of-WitVariant field.
        use fc_authz_manager::AuthorizationRequestManager;
        use fc_resolver_test::DeterministicResolver;
        use wasmos_runtime_api::WitBridge;

        let store = Arc::new(MemoryAuthorizationStore::new());
        let resolver = Arc::new(DeterministicResolver::new());
        let mut registry = ResolverRegistry::new();
        registry.register(resolver.clone());
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            registry,
            ticking_clock(),
        ));
        let waking = WakingManager::new(manager, WakeRegistry::new());

        let req = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "deterministic".into(),
            attribute: "human.confirmed".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"full-snap".to_vec()),
                requirements: vec![req],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        resolver.set_response(
            id.clone(),
            RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
        );
        waking
            .submit_fact(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                "deterministic",
            )
            .expect("submit");

        let host = RequestsHost::new(waking);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let mut out = handler
            .call(
                &mut ctx,
                "get-snapshot-full",
                vec![Value::String(id.as_str().into())],
            )
            .await
            .expect("get-snapshot-full");
        let record_val = out.pop().unwrap();
        let snap = FullRequestSnapshotView::from_value(record_val)
            .expect("full snapshot round-trip");
        assert_eq!(snap.id, id.as_str());
        assert_eq!(snap.state, RequestStateView::Allowed);
        assert_eq!(snap.requirements.len(), 1);
        assert_eq!(snap.requirements[0].id, "R1");
        assert!(matches!(
            snap.requirements[0].satisfied,
            Some(SatisfiedValueView::Boolean(true))
        ));
        match snap.outcome {
            Some(AuthorizationOutcomeView::Allowed(cap)) => {
                assert!(cap.id.starts_with("cap-"));
            }
            other => panic!("expected Allowed outcome, got {other:?}"),
        }
    }

    // Helper for the poll_next_event test — needs a deterministic
    // resolver rather than the PendingResolver the rest of the
    // suite uses.
    fn require_deterministic(id: &str) -> Requirement {
        Requirement {
            id: RequirementId::new(id),
            resolver_kind: "deterministic".into(),
            attribute: "x".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    #[tokio::test]
    async fn requests_add_requirement_appends_and_stays_waiting() {
        let waking = build_waking();
        let (id, _) = waking
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"add-req".to_vec()),
                requirements: vec![require("R1")],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        let host = RequestsHost::new(waking.clone());
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        handler
            .call(
                &mut ctx,
                "add-requirement",
                vec![
                    Value::String(id.as_str().into()),
                    Value::String("R2".into()),
                    Value::String("static-pending".into()),
                    Value::String("extra-check".into()),
                ],
            )
            .await
            .expect("add-requirement");

        let snap = waking.poll_snapshot(&id).unwrap();
        assert_eq!(snap.state, RequestState::Waiting);
        assert_eq!(snap.requirements.len(), 2);
        assert_eq!(snap.requirements[1].id.as_str(), "R2");
        assert_eq!(snap.requirements[1].attribute, "extra-check");
    }

    #[tokio::test]
    async fn requests_cancel_on_unknown_id_surfaces_error() {
        let waking = build_waking();
        let host = RequestsHost::new(waking);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/requests@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/requests@0.1.0")
            .unwrap();

        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);
        let err = handler
            .call(
                &mut ctx,
                "cancel",
                vec![Value::String("no-such-id".into())],
            )
            .await
            .expect_err("unknown id must error");
        // The manager surfaces StoreError::NotFound which flows
        // through WaitError::Manager into RuntimeError::execution
        // — the exact message shape is manager-owned, we just
        // assert some error came back.
        let msg = format!("{err:?}");
        assert!(
            msg.contains("cancel failed") || msg.contains("not found") || msg.contains("NotFound"),
            "unexpected error shape: {msg}"
        );
    }
}
