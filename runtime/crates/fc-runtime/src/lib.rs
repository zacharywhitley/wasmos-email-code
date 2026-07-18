//! FortuneCookie native graph executor.
//!
//! Normative references:
//!
//! * FC-0005 § Phase 6 — Execute the authorization graph.
//! * FC-0005 § Phase 7 — Aggregate results.
//! * FC-0005 § Attribute-bag semantics — immutability and
//!   producer-conflict rule.
//! * FC-0005 § Decision aggregation and grant integration — union of
//!   grants, projection of authorizer `deny` outputs to synthetic verify
//!   denials.
//! * FC-0005 § Ordering of `produce`, `verify`, `authorize`, and
//!   `explain` — the per-role invocation order this crate enforces
//!   inside every Kahn batch.
//!
//! ## What this crate does
//!
//! Given a [`fc_verify::Verification`] (envelope framed, signature table
//! parsed, manifest canonically parsed, graph built, components
//! resolved — FC-0005 Phases 1..5 complete) and a [`ComponentRegistry`]
//! that maps every non-delegate `component-decl.id` to a Rust closure
//! implementing that component's behaviour, [`Executor::execute`] runs
//! Phase 6 (schedule the graph) and Phase 7 (aggregate the results)
//! purely in native Rust:
//!
//! 1. Seed the [`fc_context::AttributeBag`] with a minimal set of
//!    framing attributes (`fc.cookie.id`, `fc.cookie.issuer`; see
//!    [`FRAMING_COOKIE_ID`] / [`FRAMING_ISSUER`]).
//! 2. Walk the graph's [`fc_verify::VerifiedGraph::concurrent_batches`]
//!    in Kahn order. Within a batch, invoke every [`ComponentBehaviour::Produce`]
//!    node first, then every [`ComponentBehaviour::Verify`] /
//!    [`ComponentBehaviour::Authorize`] node.
//! 3. `produce` outputs merge into the internal attribute bag so
//!    downstream [`HostCtx::get`] calls can observe them, and append
//!    to [`RuntimeResult::produced_attributes`] for callers. The
//!    internal bag is deliberately not surfaced on
//!    [`RuntimeResult::attributes`] — that field is always empty,
//!    mirroring [`fc_runtime_wasmtime::WasmtimeExecutor`]. Both the
//!    bag and the produced-attributes surface follow FC-0018 v0.2's
//!    first-writer-wins rule for duplicate keys — a second producer
//!    writing an existing key is silently dropped rather than raising
//!    a runtime error. [`RuntimeError::ProducerConflict`] stays on the
//!    enum for pre-FC-0018 API compatibility but is no longer emitted
//!    by this executor.
//! 4. `verify` outputs accumulate into a decision list. `authorize`
//!    outputs project (`Ok` → [`fc_context::Decision::Allow`], `Deny` →
//!    synthetic verify `deny(fc.authz.authorizer-denied)`) and append to
//!    the same list. `Deny` in either role short-circuits every
//!    subsequent `verify` / `authorize` invocation for the rest of the
//!    run (Kahn batches that would have run those roles later skip
//!    them). Produce nodes continue to fire so the final attribute bag
//!    is populated for post-decision explain nodes.
//! 5. After all batches, [`fc_context::aggregate_decision`] collapses
//!    the list into the final [`fc_context::Decision`]. Under
//!    FC-0018 v0.2 grants are append-only: every `authorize::Ok`
//!    output survives on [`RuntimeResult::grants`] regardless of the
//!    aggregated decision. Audit materialisation stays gated on
//!    [`fc_context::Decision::Allow`], mirroring the pre-FC-0018 § Grant
//!    integration constraint for the audit surface only.
//! 6. Explain nodes run last (Phase 7 tail), in graph topological order,
//!    against the completed attribute bag. Their summaries are joined
//!    with `"; "` for [`RuntimeResult::explanation`] and each
//!    per-component [`Explanation`] is appended to
//!    [`RuntimeResult::explanations`] (FC-0018 v0.2 § Aggregation
//!    semantics).
//! 7. If configured with an [`fc_audit::AuditSink`], one
//!    [`fc_audit::EventKind::Materialised`] event is emitted per
//!    granted [`fc_broker::RequestedGrant`]. `instance` names the
//!    authorize component that emitted the grant; the audit `at`
//!    timestamp is [`Executor::with_now`]'s value; `details` is the
//!    literal string `"authorize output"`.
//!
//! ## What this crate does NOT do
//!
//! * No wasmtime, no WebAssembly instantiation. This crate demonstrates
//!   the execution semantics; a follow-on crate that wraps this same
//!   interface will replace the [`ComponentBehaviour`] closures with
//!   instantiated components. FC-0005 § Phase 4 (component
//!   instantiation) is a separate concern.
//! * No CPU-budget enforcement, no memory-cap enforcement. Native
//!   closures run to completion.
//! * No concurrency. Batches are walked sequentially — the "concurrent
//!   batches" name refers to Kahn-level independence, not the executor
//!   parallelising. FC-0005 explicitly permits sequential execution
//!   (§ Determinism).
//! * No child-cookie issuance. Nodes with
//!   [`fc_manifest::ComponentRole::Delegate`] fire their registered
//!   [`ComponentBehaviour::Delegate`] closure and land the returned
//!   [`DelegationResult`] on [`RuntimeResult::delegations`], but
//!   minting the attenuated child cookie is out of scope here (see
//!   FC-0018 § Interaction with FC-0007 and FC-0005 § Interaction with
//!   delegation).
//!
//! ## Framing attribute injection
//!
//! FC-0005 § Phase 5 lists six recommended framing attributes; this
//! scaffold seeds only the two that every downstream test relies on:
//!
//! | Key               | Type   | Value                                            |
//! | ----------------- | ------ | ------------------------------------------------ |
//! | [`FRAMING_COOKIE_ID`] | String | Lowercase hex of the 32-byte cookie id           |
//! | [`FRAMING_ISSUER`]    | String | Rendered principal (`did:web:auth.example.com`) |
//!
//! Both are strings — the wasmtime-backed successor will populate the
//! remaining attributes and switch [`FRAMING_COOKIE_ID`] to the
//! spec-preferred byte-string encoding once we plumb the WIT resource
//! conversions.
//!
//! ## Audit event shape
//!
//! [`fc_audit::AuditEvent`] carries an [`fc_audit::EffectiveGrantSummary`],
//! not a full [`fc_broker::EffectiveGrant`], because summaries omit
//! constraint values (potentially PII). Materialised events emitted by
//! this executor:
//!
//! * `kind = EventKind::Materialised`
//! * `at = executor.now`
//! * `cookie_id = verification.cookie_id`
//! * `instance = <authorize component's `name` field from the manifest>`
//! * `interface = grant.interface.to_audit()`
//! * `grant.provenance_cookie_id = verification.cookie_id`
//! * `grant.delegation_chain = None` (scaffold: delegation composition
//!   is not implemented here)
//! * `grant.issued_at = executor.now`
//! * `grant.expires_at = grant.expires_at`
//! * `details = "authorize output"`
//!
//! Emission is fire-and-forget — the audit sink's error path is
//! observable via [`fc_audit::AuditSink::dropped`] / [`fc_audit::AuditSink::last_error`].

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use fc_audit::AuditSink;
use fc_broker::{Constraint, EffectiveGrant, RequestedGrant, COOKIE_ID_LEN};
use fc_context::{
    aggregate_decision, Attribute, AttributeBag, AttributeValue, Attributes, BagError, Decision,
    DenyReason, Explanation, ExplanationDetail, Severity,
};
use fc_manifest::{ComponentRole, MetadataValue, Principal};
use fc_verify::Verification;
use thiserror::Error;

/// Attribute key seeded from the verifying cookie's id (lowercase hex).
///
/// FC-0005 § Phase 5 recommends this attribute and typs it as bytes;
/// this scaffold uses hex for symmetry with [`FRAMING_ISSUER`]. See the
/// module docs.
pub const FRAMING_COOKIE_ID: &str = "fc.cookie.id";

/// Attribute key seeded from the manifest's `issuer` field, rendered as
/// `did:web:auth.example.com`, `did:key:…`, `spiffe:…`, or `opaque:…`.
pub const FRAMING_ISSUER: &str = "fc.cookie.issuer";

/// Code emitted on a synthetic verify `deny` projected from an
/// [`AuthorizeOutput::Deny`]. Mirrors FC-0005 § Decision aggregation.
pub const AUTHORIZER_DENIED_CODE: &str = "fc.authz.authorizer-denied";

// ---------------------------------------------------------------------------
// GrantProvider — assembles the FC-0009 effective grant set for a guest
// ---------------------------------------------------------------------------

/// Assembles the FC-0009 effective grant set surfaced to guests through
/// `fortunecookie:authorization/grants`.
///
/// The runtime consults a `GrantProvider` when it instantiates a guest
/// that imports the `grants` interface. Implementations project whatever
/// broker-side state they own (broker manifests, attenuation config,
/// per-cookie session tables) into the guest-visible
/// [`fc_broker::EffectiveGrant`] shape.
///
/// Providers are consulted **once per Verify invocation**, keyed on the
/// verification's `cookie_id`. Returning an empty vector is fine — the
/// guest simply observes an empty grant table.
///
/// Implementations are `Send + Sync` because they may be shared across
/// wasmtime stores, and multiple verifications may run concurrently
/// against the same provider handle.
pub trait GrantProvider: Send + Sync {
    /// Return the effective grants available to a guest running against
    /// the cookie identified by `cookie_id`. Called at most once per
    /// [`Executor::execute`] / `WasmtimeExecutor::execute` invocation
    /// per Verify component; the returned vector is not cached across
    /// calls.
    fn grants_for(&self, cookie_id: &[u8; 32]) -> Vec<EffectiveGrant>;
}

/// The no-broker default: every call returns an empty grant set.
///
/// This is what guests observe when the runtime has not been configured
/// with a real broker. `fortunecookie:authorization/grants.list()`
/// returns an empty vector and `grant-for(iface)` returns `none` for
/// every interface.
#[derive(Debug, Clone, Copy, Default)]
pub struct EmptyGrantProvider;

impl EmptyGrantProvider {
    /// Construct a fresh [`EmptyGrantProvider`].
    pub fn new() -> Self {
        Self
    }
}

impl GrantProvider for EmptyGrantProvider {
    fn grants_for(&self, _cookie_id: &[u8; 32]) -> Vec<EffectiveGrant> {
        Vec::new()
    }
}

/// A [`GrantProvider`] backed by a static grant vector — the grants are
/// returned verbatim for every cookie id.
///
/// Handy for tests and for embedders that pin a fixed policy: the same
/// grant table is surfaced to every guest, so its contents are
/// completely determined by construction.
#[derive(Debug, Clone, Default)]
pub struct StaticGrantProvider {
    grants: Vec<EffectiveGrant>,
}

impl StaticGrantProvider {
    /// Construct a provider that always returns `grants`.
    pub fn new(grants: Vec<EffectiveGrant>) -> Self {
        Self { grants }
    }

    /// A shared reference to the fixed grant set.
    pub fn grants(&self) -> &[EffectiveGrant] {
        &self.grants
    }
}

impl GrantProvider for StaticGrantProvider {
    fn grants_for(&self, _cookie_id: &[u8; 32]) -> Vec<EffectiveGrant> {
        self.grants.clone()
    }
}

// ---------------------------------------------------------------------------
// HostCtx
// ---------------------------------------------------------------------------

/// Runtime-supplied context handed to every [`ComponentBehaviour`]
/// closure.
///
/// [`HostCtx`] is a read-only projection: the closure sees the
/// [`AttributeBag`] that all earlier components have written into, plus
/// this component's own `config` (from [`fc_manifest::ComponentDecl::config`]),
/// plus a fixed `cookie_id`, a fixed `now`, and this component's
/// `name`. Closures cannot mutate the bag directly — they return their
/// contribution as either an [`Attributes`] value (Produce), a
/// [`Decision`] (Verify), an [`AuthorizeOutput`] (Authorize), or an
/// [`Explanation`] (Explain), and the executor merges the results per
/// FC-0005.
///
/// The lifetime `'a` ties [`HostCtx`] to the executor's owned state for
/// the duration of one closure call.
#[derive(Debug)]
pub struct HostCtx<'a> {
    bag: &'a AttributeBag,
    config: &'a BTreeMap<String, MetadataValue>,
    cookie_id: [u8; 32],
    now: i64,
    self_name: &'a str,
}

impl<'a> HostCtx<'a> {
    /// Look up an attribute the runtime seeded (see [`FRAMING_COOKIE_ID`]
    /// / [`FRAMING_ISSUER`]) or an earlier [`ComponentBehaviour::Produce`]
    /// wrote. Returns [`None`] if no producer has emitted `key`.
    pub fn get(&self, key: &str) -> Option<&'a AttributeValue> {
        self.bag.get(key)
    }

    /// Cookie id of the verification this closure is running inside.
    /// Byte-identical to [`fc_verify::Verification::cookie_id`].
    pub fn cookie_id(&self) -> [u8; 32] {
        self.cookie_id
    }

    /// Wall-clock time (POSIX seconds) sampled at [`Executor::execute`]
    /// entry. Fixed across every closure in a single verification per
    /// FC-0005 § Phase 5.
    pub fn now(&self) -> i64 {
        self.now
    }

    /// This component's `component-decl.name` (unique within the
    /// manifest). Handy for logs the closure emits under the executor's
    /// audit sink.
    pub fn self_name(&self) -> &'a str {
        self.self_name
    }

    /// The `component-decl.config` map for this component. Producers /
    /// verifiers use this for per-instance tuning (allowed audiences,
    /// max attempts, etc.).
    pub fn config(&self) -> &'a BTreeMap<String, MetadataValue> {
        self.config
    }

    /// Convenience — look up `key` in [`Self::config`].
    pub fn config_get(&self, key: &str) -> Option<&'a MetadataValue> {
        self.config.get(key)
    }
}

// ---------------------------------------------------------------------------
// ComponentBehaviour / AuthorizeOutput / registry
// ---------------------------------------------------------------------------

/// One authorize closure's output. Mirrors the WIT variant
/// `fortunecookie:authorization/authorizer` returns (FC-0009). See
/// FC-0005 § Decision aggregation for how `Deny` projects onto the
/// verify decision stream.
pub enum AuthorizeOutput {
    /// The authorizer agrees to the operation and requests these
    /// grants. The final [`RuntimeResult::grants`] keeps them iff the
    /// aggregated decision is [`Decision::Allow`].
    Ok(Vec<RequestedGrant>),
    /// The authorizer refuses. Projected to a synthetic verify
    /// [`Decision::Deny`] with `code = "fc.authz.authorizer-denied"` and
    /// `message = explanation.summary`.
    Deny(Explanation),
}

impl std::fmt::Debug for AuthorizeOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ok(grants) => f
                .debug_tuple("Ok")
                .field(&format!("<{} grants>", grants.len()))
                .finish(),
            Self::Deny(exp) => f.debug_tuple("Deny").field(&exp.summary).finish(),
        }
    }
}

/// Behaviour a hosted component provides — the executor's per-node
/// dispatch surface.
///
/// Callers register one variant per component in the manifest under the
/// component's SHA-256 id. The variant's discriminant MUST match the
/// component's declared [`ComponentRole`]:
///
/// | Manifest role        | Registry variant             |
/// | -------------------- | ---------------------------- |
/// | [`ComponentRole::Produce`]   | [`ComponentBehaviour::Produce`]   |
/// | [`ComponentRole::Verify`]    | [`ComponentBehaviour::Verify`]    |
/// | [`ComponentRole::Authorize`] | [`ComponentBehaviour::Authorize`] |
/// | [`ComponentRole::Explain`]   | [`ComponentBehaviour::Explain`]   |
/// | [`ComponentRole::Delegate`]  | [`ComponentBehaviour::Delegate`]  |
///
/// A mismatch is a [`RuntimeError::RoleMismatch`].
///
/// Closures are `Send + Sync` so multiple executors can share a
/// registry; there is no `FnMut` variant because FC-0005 forbids
/// components from carrying state across invocations within a single
/// verification (they are memoised by id at instantiation, but must
/// behave as pure functions of their inputs).
pub enum ComponentBehaviour {
    /// Attribute producer (FC-0005 role `produce`). The returned
    /// [`Attributes`] is merged into the bag and appended to
    /// [`RuntimeResult::produced_attributes`] with first-writer-wins
    /// on duplicate keys (FC-0018 v0.2 § Aggregation semantics).
    Produce(Box<dyn Fn(&HostCtx) -> Attributes + Send + Sync>),
    /// Verify component (FC-0005 role `verify`). Contributes a
    /// [`Decision`] to the aggregation stream.
    Verify(Box<dyn Fn(&HostCtx) -> Decision + Send + Sync>),
    /// Authorize component (FC-0005 role `authorize` / FC-0009).
    /// Contributes either grants (Ok) or a projected verify `deny`
    /// (Deny).
    Authorize(Box<dyn Fn(&HostCtx) -> AuthorizeOutput + Send + Sync>),
    /// Explain component (FC-0005 role `explain`). Invoked after the
    /// final decision, in graph topological order, against the
    /// completed attribute bag.
    Explain(Box<dyn Fn(&HostCtx) -> Explanation + Send + Sync>),
    /// Delegate component (FC-0005 role `delegate` / FC-0007). The
    /// closure returns a [`Result`] so guests can signal an advisory
    /// failure via `Err(explanation)` per FC-0018 § Advisory failures;
    /// the `Ok(DelegationResult)` branch appends to
    /// [`RuntimeResult::delegations`], the `Err(Explanation)` branch
    /// appends to [`RuntimeResult::explanations`], and neither branch
    /// mutates the aggregated [`Decision`].
    Delegate(
        Box<dyn Fn(&HostCtx) -> Result<DelegationResult, Explanation> + Send + Sync>,
    ),
}

impl ComponentBehaviour {
    fn role_str(&self) -> &'static str {
        match self {
            Self::Produce(_) => "produce",
            Self::Verify(_) => "verify",
            Self::Authorize(_) => "authorize",
            Self::Explain(_) => "explain",
            Self::Delegate(_) => "delegate",
        }
    }
}

impl std::fmt::Debug for ComponentBehaviour {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ComponentBehaviour")
            .field(&self.role_str())
            .finish()
    }
}

/// Content-addressed registry mapping every non-delegate component id
/// in a manifest to a [`ComponentBehaviour`].
///
/// [`Executor::execute`] looks up each [`fc_manifest::ComponentDecl::id`]
/// in this map before scheduling. A missing entry is a
/// [`RuntimeError::MissingComponent`]; a role mismatch (registered as
/// [`ComponentBehaviour::Produce`] but declared `verify`, etc.) is a
/// [`RuntimeError::RoleMismatch`].
///
/// The registry is a plain map — construct it once, populate it via
/// [`Self::register`], and hand it to the executor by shared reference.
#[derive(Default)]
pub struct ComponentRegistry {
    behaviours: HashMap<[u8; 32], ComponentBehaviour>,
}

impl ComponentRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            behaviours: HashMap::new(),
        }
    }

    /// Register `behaviour` under `id`. A second call with the same
    /// `id` overwrites the previous entry — the caller is responsible
    /// for feeding the executor a consistent registry.
    pub fn register(&mut self, id: [u8; 32], behaviour: ComponentBehaviour) {
        self.behaviours.insert(id, behaviour);
    }

    /// `true` iff a behaviour is registered for `id`.
    pub fn has(&self, id: &[u8; 32]) -> bool {
        self.behaviours.contains_key(id)
    }

    /// Look up the behaviour for `id`, if any.
    pub fn get(&self, id: &[u8; 32]) -> Option<&ComponentBehaviour> {
        self.behaviours.get(id)
    }

    /// Number of registered behaviours.
    pub fn len(&self) -> usize {
        self.behaviours.len()
    }

    /// `true` iff no behaviours are registered.
    pub fn is_empty(&self) -> bool {
        self.behaviours.is_empty()
    }
}

impl std::fmt::Debug for ComponentRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentRegistry")
            .field("len", &self.behaviours.len())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Errors + result
// ---------------------------------------------------------------------------

/// Errors surfaced by [`Executor::execute`]. Each variant maps to a
/// concrete FC-0005 failure class.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// A component declared in the manifest has no matching behaviour
    /// in the registry. The payload is the lowercase hex of the missing
    /// component-id.
    #[error("component missing from registry: {0}")]
    MissingComponent(String),

    /// The manifest declares a component with one role but the
    /// registry entry for its id is a different variant of
    /// [`ComponentBehaviour`].
    #[error("role mismatch: {name} is declared {declared:?}, registered as {registered:?}")]
    RoleMismatch {
        /// The component's `component-decl.name` (unique within the
        /// manifest).
        name: String,
        /// The role declared by the manifest.
        declared: String,
        /// The role of the closure registered under this component's id.
        registered: String,
    },

    /// Two producers wrote the same attribute key. Retained for API
    /// compatibility with pre-FC-0018 callers; under FC-0018 v0.2 the
    /// aggregation surface follows first-writer-wins (silent drop) so
    /// this variant is no longer produced by [`Executor::execute`].
    #[error("producer conflict: attribute `{key}` written by both `{a}` and `{b}`")]
    ProducerConflict {
        /// The offending attribute key.
        key: String,
        /// The first producer to write `key`. Names come from
        /// [`fc_manifest::ComponentDecl::name`]; framing attributes
        /// use the literal `"<framing>"` sentinel.
        a: String,
        /// The second producer to write `key` — the one whose write
        /// triggered the conflict.
        b: String,
    },

    /// A [`ComponentBehaviour::Delegate`] closure returned
    /// `Err(explanation)`. Surfaces on the per-role
    /// [`Executor::execute_delegate`] entry point; the
    /// [`Executor::execute`] aggregation pipeline consumes this variant
    /// internally and appends the carried [`Explanation`] to
    /// [`RuntimeResult::explanations`] without disturbing the aggregated
    /// [`Decision`] (FC-0018 v0.2 § Advisory failures).
    #[error("guest returned an explanation: {}", .0.summary)]
    GuestExplanation(Explanation),
}

/// Alias used by the FC-0018 v0.2 per-role entry points
/// ([`Executor::execute_produce`], [`Executor::execute_explain`],
/// [`Executor::execute_delegate`], [`Executor::execute_authorize`]).
///
/// Kept as an alias — rather than a distinct enum — so [`Executor::execute`]
/// can continue to surface the same error type from every entry point
/// on the executor. The `GuestExplanation` variant is only produced by
/// the per-role entry points; [`Executor::execute`] catches it
/// internally and re-projects it onto [`RuntimeResult::explanations`].
pub type ExecutorError = RuntimeError;

/// FC-0007 delegation-descriptor projected into a native Rust shape.
///
/// Mirrors the `fortunecookie:core/delegate.delegation-result` WIT
/// record so the wasmtime executor can hand callers a value that does
/// not require reaching into `fc-runtime-wasmtime`'s bindgen-generated
/// tree. Every field corresponds 1:1 to a field on the WIT record; see
/// FC-0007 § Delegation-result record for the field-by-field rationale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationResult {
    /// Downstream signer identities the parent authorises.
    pub permitted_signers: Vec<Principal>,
    /// Extra narrowing constraints the parent authorises the runtime
    /// to add to the child.
    pub permitted_constraint_additions: Vec<Constraint>,
    /// Maximum additional delegation depth the parent permits below
    /// itself.
    pub permitted_depth: u32,
    /// Attenuation strategies the parent authorises for the child.
    pub permitted_scope_hints: Vec<ScopeHint>,
    /// Additional components (by content-addressed id) to include in
    /// the child cookie.
    pub additional_components: Vec<[u8; 32]>,
    /// Additional constraint config for the child cookie's components.
    pub config_overrides: Vec<ConfigOverride>,
    /// Optional stricter `expires` for the child cookie (POSIX seconds).
    pub expires_at: Option<i64>,
}

/// Per-component config override carried inside a [`DelegationResult`].
/// Mirrors `fortunecookie:core/delegate.config-override`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOverride {
    /// Name of the target component.
    pub component: String,
    /// Config key being overridden.
    pub key: String,
    /// New value for the config key.
    pub value: AttributeValue,
}

/// Attenuation strategy hint carried inside a [`DelegationResult`].
/// Mirrors `fortunecookie:core/delegate.scope-hint`; see FC-0007 for
/// the case semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeHint {
    /// Sub-tool executes within the same execution graph as the caller.
    InGraph,
    /// Sibling cell on the same host.
    SameHost,
    /// Sibling cell on a different host.
    CrossHost,
    /// Cookie will be stored, transported, or used out-of-band.
    Offline,
}

/// The output of a successful [`Executor::execute`] call.
///
/// Every field is owned so callers can hand [`RuntimeResult`] straight
/// to a broker, an audit shipper, or a client HTTP response without any
/// lifetime plumbing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeResult {
    /// The aggregated decision per FC-0005 § Decision aggregation.
    pub decision: Decision,
    /// Grants from every [`AuthorizeOutput::Ok`] output, in the order
    /// the executor observed them. FC-0018 v0.2 § Aggregation semantics
    /// treats this surface as append-only; on a non-Allow decision the
    /// grants remain visible for diagnostic purposes but the native
    /// executor still gates audit materialisation on
    /// [`Decision::Allow`].
    pub grants: Vec<RequestedGrant>,
    /// Legacy flat attribute bag. Always empty — framing attributes
    /// are surfaced to guests through the [`HostCtx`] handle (native)
    /// and the guest-visible `ctx` resource (wasmtime), never leaked
    /// onto the runtime result; Phase 6 `produce` outputs land on
    /// [`RuntimeResult::produced_attributes`] instead. The field is
    /// kept as an always-empty [`Attributes`] value for API
    /// compatibility with pre-FC-0018 callers and to keep the native
    /// and wasmtime `RuntimeResult` shapes byte-identical.
    #[deprecated(
        since = "0.1.0",
        note = "always empty since wave 15; use produced_attributes for guest outputs and manifest.attributes for declared attributes"
    )]
    pub attributes: Attributes,
    /// Combined output of every explain component that ran. `None`
    /// when no explain component contributed anything.
    pub explanation: Option<Explanation>,
    /// Attributes emitted by every FC-0005 Phase 6 `produce` guest, in
    /// verify-order. Populated by both the wasmtime and native
    /// executors; duplicates are dropped under FC-0018 v0.2's
    /// first-writer-wins rule.
    pub produced_attributes: Vec<Attribute>,
    /// Individual explanations appended by FC-0005 Phase 6 `explain`
    /// guests as well as advisory-failure `Err(explanation)` outputs
    /// from `produce` / `delegate` / `authorize` closures. The
    /// executor treats a Phase 6 error as advisory — it appends the
    /// guest's [`Explanation`] here and continues the run rather than
    /// short-circuiting.
    pub explanations: Vec<Explanation>,
    /// Delegation descriptors emitted by every FC-0005 Phase 6
    /// `delegate` guest, in verify-order. Empty when no `delegate`
    /// guest was present.
    pub delegations: Vec<DelegationResult>,
}

// ---------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------

/// Native executor for FC-0005 Phases 6-7.
///
/// Construct with [`Executor::new`], optionally set a wall-clock via
/// [`Executor::with_now`] and an audit sink via
/// [`Executor::with_audit_sink`], then call [`Executor::execute`] with
/// a [`Verification`] and a matching [`ComponentRegistry`].
pub struct Executor {
    now: i64,
    audit_sink: Option<Arc<dyn AuditSink>>,
}

impl std::fmt::Debug for Executor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executor")
            .field("now", &self.now)
            .field(
                "audit_sink",
                &self.audit_sink.as_ref().map(|_| "<dyn AuditSink>"),
            )
            .finish()
    }
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    /// Construct a new executor. Defaults: `now = 0`, no audit sink.
    pub fn new() -> Self {
        Self {
            now: 0,
            audit_sink: None,
        }
    }

    /// Set the wall-clock time this run observes. See FC-0005 § Phase 5
    /// — closures see this value via [`HostCtx::now`] and audit events
    /// stamp `at` with it.
    pub fn with_now(mut self, now: i64) -> Self {
        self.now = now;
        self
    }

    /// Attach an [`fc_audit::AuditSink`]. Materialised grants emit one
    /// event each — see the module docs for the event shape.
    pub fn with_audit_sink(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = Some(sink);
        self
    }

    /// Run FC-0005 Phase 6 (execute the graph) followed by Phase 7
    /// (aggregate results) against `verification`, using `registry`
    /// for component behaviour.
    ///
    /// # Errors
    ///
    /// * [`RuntimeError::MissingComponent`] — the manifest references a
    ///   non-delegate component id the registry does not carry.
    /// * [`RuntimeError::RoleMismatch`] — the manifest role and the
    ///   registered [`ComponentBehaviour`] variant disagree.
    /// * [`RuntimeError::ProducerConflict`] — two producers wrote the
    ///   same key.
    ///
    /// Any decision-shaped outcome (`allow`, `deny`, `abstain`,
    /// `challenge`) is a successful result and travels via
    /// [`RuntimeResult::decision`] — the return type never conflates a
    /// runtime error with a policy denial (FC-0005 § Failure semantics).
    pub fn execute(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
    ) -> Result<RuntimeResult, RuntimeError> {
        // -----------------------------------------------------------------
        // 0. Validate registry entries for every component up-front so
        //    downstream code can trust the lookup. Under FC-0018 v0.2
        //    the native executor drives every declared role — including
        //    `delegate` — so the registry MUST carry a matching
        //    behaviour for each `component-decl.id`.
        // -----------------------------------------------------------------
        for comp in &verification.manifest.components {
            let behaviour = registry.get(&comp.id).ok_or_else(|| {
                RuntimeError::MissingComponent(hex_encode(&comp.id))
            })?;
            let declared = role_str(comp.role);
            let registered = behaviour.role_str();
            if declared != registered {
                return Err(RuntimeError::RoleMismatch {
                    name: comp.name.clone(),
                    declared: declared.to_string(),
                    registered: registered.to_string(),
                });
            }
        }

        // -----------------------------------------------------------------
        // 1. Seed the attribute bag with framing attributes.
        // -----------------------------------------------------------------
        let mut bag = AttributeBag::new();
        // `producer_of` tracks the human-readable component name that
        // wrote each key so a subsequent conflict can name both parties.
        // Framing writes use the literal "<framing>" sentinel.
        let mut producer_of: BTreeMap<String, String> = BTreeMap::new();

        seed_framing(&mut bag, &mut producer_of, verification);

        // -----------------------------------------------------------------
        // 2. Walk concurrent batches. Within a batch: Produce first,
        //    then Verify + Authorize. Explain nodes are handled after
        //    aggregation (step 5).
        // -----------------------------------------------------------------
        //
        // `denied` is the "any V/A returned Deny so far" flag. Once it
        // flips, further Verify/Authorize closures are skipped for the
        // remainder of the run (FC-0005: verify(deny) short-circuits
        // the graph; authorize(deny) is projected onto verify(deny) for
        // the same purpose). Produce closures still run so post-decision
        // explain nodes see the full attribute bag.
        //
        // Wave 11 grant routing (FC-0018 v0.2 + FC-0002 § Component id
        // invariant): an authorize component may target a grant at a
        // specific component in the manifest via
        // [`RequestedGrant::component`]. The all-zeros sentinel means
        // "applies to any component" (backward-compat / wildcard). Any
        // other id MUST match some
        // [`fc_manifest::ComponentDecl::id`] in this manifest — a guest
        // that emits a grant for an unknown id has its grant dropped
        // and the drop is surfaced as an advisory
        // [`Explanation`] on [`RuntimeResult::explanations`].
        let manifest_component_ids: HashSet<[u8; COOKIE_ID_LEN]> = verification
            .manifest
            .components
            .iter()
            .map(|c| c.id)
            .collect();

        let mut decisions: Vec<Decision> = Vec::new();
        // Grants + the authorize component that emitted them, kept in
        // parallel so we can attribute audit events to the right
        // component even though RuntimeResult.grants is a flat
        // Vec<RequestedGrant>.
        let mut grants_with_origin: Vec<(RequestedGrant, String)> = Vec::new();
        // FC-0018 v0.2 § Aggregation semantics — Phase 6 per-role
        // aggregation surfaces. `produced_keys` tracks which attribute
        // keys have already been seen so the first-writer-wins rule
        // silently drops later duplicates.
        let mut produced_attributes: Vec<Attribute> = Vec::new();
        let mut produced_keys: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut explanations: Vec<Explanation> = Vec::new();
        let mut delegations: Vec<DelegationResult> = Vec::new();
        let mut denied = false;

        for batch in verification.graph.concurrent_batches() {
            // Produce pass — run before Verify/Authorize so any
            // attributes this batch's producers emit are visible to
            // this batch's consumers. Graph construction already
            // guarantees a producer and its consumer never land in the
            // same batch, but the two-pass shape keeps the invariant
            // local and makes the code trivially safe against a future
            // graph refactor.
            for &nid in batch {
                let comp = &verification.manifest.components[nid.index() as usize];
                if comp.role != ComponentRole::Produce {
                    continue;
                }
                let behaviour = registry
                    .get(&comp.id)
                    .expect("validated in the up-front pass");
                let ComponentBehaviour::Produce(f) = behaviour else {
                    // Also validated up-front, but the exhaustive match
                    // here means an accidental future divergence would
                    // fail loudly rather than silently mis-dispatch.
                    unreachable!("role validated");
                };
                let ctx = HostCtx {
                    bag: &bag,
                    config: &comp.config,
                    cookie_id: verification.cookie_id,
                    now: self.now,
                    self_name: &comp.name,
                };
                let attrs = f(&ctx);
                for attr in attrs.entries {
                    // FC-0018 v0.2 § Aggregation semantics — the
                    // produced-attributes surface is first-writer-wins
                    // on duplicate keys. Track the key set separately
                    // so a later producer's write is silently dropped
                    // from the aggregation vector without touching the
                    // earlier writer's entry.
                    if !produced_keys.contains(&attr.key) {
                        produced_keys.insert(attr.key.clone());
                        produced_attributes.push(Attribute {
                            key: attr.key.clone(),
                            value: attr.value.clone(),
                        });
                    }
                    // The bag mirrors the same first-writer-wins rule
                    // (FC-0005 § Attribute-bag semantics — the write-
                    // once invariant); a second producer writing the
                    // same key is silently dropped rather than
                    // over-writing the earlier value or raising an
                    // error. The `producer_of` map only tracks the
                    // successful first writer for diagnostic surfaces
                    // that inspect provenance later.
                    match bag.put(attr.key.clone(), attr.value) {
                        Ok(()) => {
                            producer_of.insert(attr.key, comp.name.clone());
                        }
                        Err(BagError::DuplicateKey(_)) => {
                            // First-writer-wins — nothing to do.
                        }
                    }
                }
            }

            // Verify / Authorize / Delegate pass.
            for &nid in batch {
                let comp = &verification.manifest.components[nid.index() as usize];
                let behaviour = registry
                    .get(&comp.id)
                    .expect("validated in the up-front pass");
                let ctx = HostCtx {
                    bag: &bag,
                    config: &comp.config,
                    cookie_id: verification.cookie_id,
                    now: self.now,
                    self_name: &comp.name,
                };
                match comp.role {
                    ComponentRole::Verify | ComponentRole::Authorize => {
                        if denied {
                            continue;
                        }
                        match behaviour {
                            ComponentBehaviour::Verify(f) => {
                                let d = f(&ctx);
                                if matches!(d, Decision::Deny(_)) {
                                    denied = true;
                                }
                                decisions.push(d);
                            }
                            ComponentBehaviour::Authorize(f) => match f(&ctx) {
                                AuthorizeOutput::Ok(gs) => {
                                    for g in gs {
                                        if grant_targets_known_component(
                                            &g,
                                            &manifest_component_ids,
                                        ) {
                                            grants_with_origin
                                                .push((g, comp.name.clone()));
                                        } else {
                                            // Wave 11 grant routing —
                                            // the guest named a
                                            // component id that does
                                            // not appear in this
                                            // manifest. Drop the grant
                                            // and surface the drop as
                                            // an advisory Explanation
                                            // so operators can see the
                                            // misconfiguration in
                                            // RuntimeResult.explanations.
                                            explanations.push(
                                                unknown_component_explanation(
                                                    &comp.name,
                                                    &g.component,
                                                ),
                                            );
                                        }
                                    }
                                    // FC-0005 § Decision aggregation: an
                                    // authorize component that emits
                                    // grants implicitly agrees to the
                                    // operation — its projected
                                    // contribution is Allow.
                                    decisions.push(Decision::Allow);
                                }
                                AuthorizeOutput::Deny(explanation) => {
                                    // FC-0005 § Decision aggregation
                                    // projects an authorize::Deny onto
                                    // a synthetic verify Deny with the
                                    // AUTHORIZER_DENIED_CODE. FC-0018
                                    // v0.2 additionally requires the
                                    // guest's rationale to land on the
                                    // explanations aggregation surface
                                    // so operators see it alongside
                                    // Phase 6 advisory failures.
                                    explanations.push(explanation.clone());
                                    decisions.push(Decision::Deny(DenyReason {
                                        code: AUTHORIZER_DENIED_CODE.to_string(),
                                        message: explanation.summary,
                                    }));
                                    denied = true;
                                }
                            },
                            _ => unreachable!("role validated"),
                        }
                    }
                    ComponentRole::Delegate => {
                        // FC-0018 § Advisory failures — delegate is
                        // advisory: Ok(dr) appends to
                        // RuntimeResult.delegations, Err(exp) appends
                        // to RuntimeResult.explanations, and neither
                        // branch mutates the aggregated Decision.
                        let ComponentBehaviour::Delegate(f) = behaviour else {
                            unreachable!("role validated");
                        };
                        match f(&ctx) {
                            Ok(dr) => delegations.push(dr),
                            Err(exp) => explanations.push(exp),
                        }
                    }
                    ComponentRole::Produce | ComponentRole::Explain => {
                        // Produce ran in the pass above; Explain runs
                        // after the batch loop against the completed
                        // attribute bag.
                    }
                }
            }
        }

        // -----------------------------------------------------------------
        // 3. Aggregate — the FC-0005 § Decision aggregation algebra.
        // -----------------------------------------------------------------
        let final_decision = aggregate_decision(&decisions);

        // -----------------------------------------------------------------
        // 4. Grant integration: FC-0018 v0.2 § Aggregation semantics
        //    treats `grants` as append-only across every
        //    Authorize::Ok, mirroring the wasmtime executor. The
        //    Allow-only filter FC-0005 § Grant integration described
        //    now lives on the audit-emission path below so a Deny run
        //    still surfaces the (advisory) grants but does not
        //    materialise any of them into audit events.
        // -----------------------------------------------------------------
        let (grants, granting_origins): (Vec<RequestedGrant>, Vec<String>) =
            grants_with_origin.into_iter().unzip();

        // -----------------------------------------------------------------
        // 5. Explain pass — post-aggregation, in graph topological
        //    order, against the completed attribute bag. Populates both
        //    the flat `explanation` collapse (backward compat) and the
        //    FC-0018 v0.2 `explanations` aggregation surface.
        // -----------------------------------------------------------------
        let explanation = self.run_explain(
            verification,
            registry,
            &bag,
            &mut explanations,
        );

        // -----------------------------------------------------------------
        // 6. Audit — one Materialised event per granted RequestedGrant.
        //    Fire-and-forget: AuditSink::emit is infallible by contract;
        //    delivery-loss is observable via sink.dropped(). Gated on
        //    Decision::Allow so a non-Allow run stays audit-silent
        //    even though `grants` now surfaces the advisory Ok outputs
        //    the authorize components emitted.
        // -----------------------------------------------------------------
        if let Some(sink) = &self.audit_sink {
            if matches!(final_decision, Decision::Allow) {
                for (grant, origin) in grants.iter().zip(granting_origins.iter()) {
                    let event = build_materialised_event(
                        self.now,
                        verification.cookie_id,
                        origin,
                        grant,
                    );
                    sink.emit(&event);
                }
            }
        }

        // The `attributes` field is `#[deprecated]` as of wave 15 and
        // scheduled for removal on the next major bump. Initialising it
        // here is still required (the field is part of the public
        // struct's shape) so this allow keeps the executor
        // warning-free; every downstream *read* of the field remains
        // subject to the deprecation diagnostic.
        #[allow(deprecated)]
        let result = RuntimeResult {
            decision: final_decision,
            grants,
            // Mirrors `WasmtimeExecutor::execute` — the flat
            // `attributes` surface is always empty. Producer outputs
            // land on `produced_attributes` and framing attributes are
            // surfaced only to guests through `HostCtx` / the `ctx`
            // resource. The internal `bag` still carries every write
            // for the duration of this run so `HostCtx::get` calls
            // observe them; it just does not leak onto the runtime
            // result. See the module docs for the wave-13 rationale.
            attributes: Attributes::default(),
            explanation,
            produced_attributes,
            explanations,
            delegations,
        };
        Ok(result)
    }

    /// Invoke every Explain component in graph topological order and
    /// collapse their outputs into a single [`Explanation`] while also
    /// appending each per-component [`Explanation`] to `explanations`
    /// (FC-0018 v0.2 § Aggregation semantics). Returns [`None`] iff no
    /// Explain component contributed anything.
    fn run_explain(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
        bag: &AttributeBag,
        explanations: &mut Vec<Explanation>,
    ) -> Option<Explanation> {
        let mut summaries: Vec<String> = Vec::new();
        let mut details = Vec::new();
        for &nid in verification.graph.topological_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            if comp.role != ComponentRole::Explain {
                continue;
            }
            let behaviour = registry
                .get(&comp.id)
                .expect("validated in the up-front pass");
            let ComponentBehaviour::Explain(f) = behaviour else {
                unreachable!("role validated");
            };
            let ctx = HostCtx {
                bag,
                config: &comp.config,
                cookie_id: verification.cookie_id,
                now: self.now,
                self_name: &comp.name,
            };
            let expl = f(&ctx);
            // FC-0018 v0.2 — populate the per-guest aggregation surface
            // alongside the flat collapse so downstream consumers see
            // both shapes without a second Explain pass.
            explanations.push(expl.clone());
            if !expl.summary.is_empty() {
                summaries.push(expl.summary);
            }
            details.extend(expl.details);
        }
        if summaries.is_empty() && details.is_empty() {
            None
        } else {
            Some(Explanation {
                summary: summaries.join("; "),
                details,
            })
        }
    }

    // ---------------------------------------------------------------------
    // FC-0018 v0.2 per-role entry points
    // ---------------------------------------------------------------------

    /// Invoke `comp`'s registered [`ComponentBehaviour::Produce`] closure
    /// once and return the emitted attributes.
    ///
    /// Mirrors [`WasmtimeExecutor::execute_produce`] on the wasmtime
    /// side: the runtime asks the registry for the specific role, and
    /// the closure returns either an attribute list or nothing. There
    /// is no in-scope failure surface here — the native
    /// [`ComponentBehaviour::Produce`] signature carries no `Err`
    /// branch, so this method never yields [`ExecutorError::GuestExplanation`].
    ///
    /// Returns:
    /// * `Ok(None)` — no behaviour is registered under `comp.id`, or the
    ///   registered behaviour is for a different role. The role-mismatch
    ///   is silently reported as opt-out to align with the wasmtime
    ///   "guest does not export the interface" contract.
    /// * `Ok(Some(attrs))` — the closure fired and returned `attrs`.
    ///
    /// [`WasmtimeExecutor::execute_produce`]: (external — see fc-runtime-wasmtime)
    pub fn execute_produce(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
        comp: &fc_manifest::ComponentDecl,
    ) -> Result<Option<Vec<Attribute>>, ExecutorError> {
        let Some(ComponentBehaviour::Produce(f)) = registry.get(&comp.id) else {
            return Ok(None);
        };
        let bag = self.seed_bag(verification);
        let ctx = HostCtx {
            bag: &bag,
            config: &comp.config,
            cookie_id: verification.cookie_id,
            now: self.now,
            self_name: &comp.name,
        };
        let attrs = f(&ctx);
        Ok(Some(attrs.entries))
    }

    /// Invoke `comp`'s registered [`ComponentBehaviour::Explain`] closure
    /// once and return the emitted [`Explanation`].
    ///
    /// Mirrors [`WasmtimeExecutor::execute_explain`]. The native
    /// [`ComponentBehaviour::Explain`] signature carries no `Err`
    /// branch so this method never yields
    /// [`ExecutorError::GuestExplanation`].
    ///
    /// Returns:
    /// * `Ok(None)` — no `Explain` behaviour is registered for `comp.id`.
    /// * `Ok(Some(explanation))` — the closure fired and returned an
    ///   [`Explanation`].
    pub fn execute_explain(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
        comp: &fc_manifest::ComponentDecl,
    ) -> Result<Option<Explanation>, ExecutorError> {
        let Some(ComponentBehaviour::Explain(f)) = registry.get(&comp.id) else {
            return Ok(None);
        };
        let bag = self.seed_bag(verification);
        let ctx = HostCtx {
            bag: &bag,
            config: &comp.config,
            cookie_id: verification.cookie_id,
            now: self.now,
            self_name: &comp.name,
        };
        Ok(Some(f(&ctx)))
    }

    /// Invoke `comp`'s registered [`ComponentBehaviour::Delegate`] closure
    /// once. The closure's `Result` return threads directly into this
    /// method's `Result`: `Ok(dr)` → `Ok(Some(dr))`, and
    /// `Err(explanation)` → [`ExecutorError::GuestExplanation`].
    ///
    /// Mirrors [`WasmtimeExecutor::execute_delegate`]. The advisory-
    /// failure contract (FC-0018 § Advisory failures) is realised on
    /// the [`Executor::execute`] side: it consumes the
    /// `GuestExplanation` variant here and appends the carried
    /// [`Explanation`] to [`RuntimeResult::explanations`] without
    /// disturbing the aggregated [`Decision`].
    pub fn execute_delegate(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
        comp: &fc_manifest::ComponentDecl,
    ) -> Result<Option<DelegationResult>, ExecutorError> {
        let Some(ComponentBehaviour::Delegate(f)) = registry.get(&comp.id) else {
            return Ok(None);
        };
        let bag = self.seed_bag(verification);
        let ctx = HostCtx {
            bag: &bag,
            config: &comp.config,
            cookie_id: verification.cookie_id,
            now: self.now,
            self_name: &comp.name,
        };
        match f(&ctx) {
            Ok(dr) => Ok(Some(dr)),
            Err(exp) => Err(ExecutorError::GuestExplanation(exp)),
        }
    }

    /// Invoke `comp`'s registered [`ComponentBehaviour::Authorize`]
    /// closure once and project the returned [`AuthorizeOutput`] onto
    /// this method's `Result` shape.
    ///
    /// Mirrors [`WasmtimeExecutor::execute_authorize`]. The FC-0009
    /// `authorize-result::ok(list<requested-grant>)` branch surfaces as
    /// `Ok(Some(grants))`; the `deny(explanation)` branch surfaces as
    /// [`ExecutorError::GuestExplanation`]. [`Executor::execute`]
    /// consumes both branches internally: the `Ok` branch appends
    /// grants to [`RuntimeResult::grants`], and the `Deny` branch keeps
    /// FC-0005 § Decision aggregation's projection onto a synthetic
    /// verify `Deny` (via [`AUTHORIZER_DENIED_CODE`]).
    pub fn execute_authorize(
        &self,
        verification: &Verification,
        registry: &ComponentRegistry,
        comp: &fc_manifest::ComponentDecl,
    ) -> Result<Option<Vec<RequestedGrant>>, ExecutorError> {
        let Some(ComponentBehaviour::Authorize(f)) = registry.get(&comp.id) else {
            return Ok(None);
        };
        let bag = self.seed_bag(verification);
        let ctx = HostCtx {
            bag: &bag,
            config: &comp.config,
            cookie_id: verification.cookie_id,
            now: self.now,
            self_name: &comp.name,
        };
        match f(&ctx) {
            AuthorizeOutput::Ok(gs) => {
                // Wave 11 grant routing — filter grants whose
                // `component` field does not name any component in the
                // manifest. Mirrors the full-pipeline path in
                // [`Executor::execute`]. The per-role entry point does
                // not have an explanations aggregation surface to
                // surface the drop, so the drop is silent here; the
                // full-pipeline path is authoritative for diagnostic
                // rendering.
                let manifest_ids: HashSet<[u8; COOKIE_ID_LEN]> = verification
                    .manifest
                    .components
                    .iter()
                    .map(|c| c.id)
                    .collect();
                let filtered: Vec<RequestedGrant> = gs
                    .into_iter()
                    .filter(|g| grant_targets_known_component(g, &manifest_ids))
                    .collect();
                Ok(Some(filtered))
            }
            AuthorizeOutput::Deny(exp) => Err(ExecutorError::GuestExplanation(exp)),
        }
    }

    /// Seed a fresh [`AttributeBag`] with the framing attributes the
    /// per-role entry points hand to their closures. Kept private so
    /// [`Executor::execute`]'s in-line seed and the per-role entry
    /// points stay in lock-step on the framing values.
    fn seed_bag(&self, verification: &Verification) -> AttributeBag {
        let mut bag = AttributeBag::new();
        let mut producer_of: BTreeMap<String, String> = BTreeMap::new();
        seed_framing(&mut bag, &mut producer_of, verification);
        bag
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn role_str(role: ComponentRole) -> &'static str {
    match role {
        ComponentRole::Produce => "produce",
        ComponentRole::Verify => "verify",
        ComponentRole::Authorize => "authorize",
        ComponentRole::Explain => "explain",
        ComponentRole::Delegate => "delegate",
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // Deliberate use of format! to keep dependencies minimal — the
        // hex helper crate is a dev-dependency in this workspace.
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn render_principal(p: &Principal) -> String {
    match p {
        Principal::DidWeb(s) => format!("did:web:{}", s),
        Principal::DidKey(s) => format!("did:key:{}", s),
        Principal::Spiffe(s) => format!("spiffe:{}", s),
        Principal::Opaque(s) => format!("opaque:{}", s),
    }
}

fn seed_framing(
    bag: &mut AttributeBag,
    producer_of: &mut BTreeMap<String, String>,
    verification: &Verification,
) {
    // Both seeded writes are on a fresh bag, so BagError::DuplicateKey
    // is not reachable — the manifest cannot contribute two `fc.cookie.*`
    // keys before framing runs. Panicking here would be equivalent to
    // an assertion; the .expect keeps the diagnostic loud without
    // returning a Result the caller cannot meaningfully act on.
    bag.put(
        FRAMING_COOKIE_ID,
        AttributeValue::String(hex_encode(&verification.cookie_id)),
    )
    .expect("fresh bag cannot conflict on fc.cookie.id");
    producer_of.insert(FRAMING_COOKIE_ID.to_string(), "<framing>".to_string());

    bag.put(
        FRAMING_ISSUER,
        AttributeValue::String(render_principal(&verification.manifest.issuer)),
    )
    .expect("fresh bag cannot conflict on fc.cookie.issuer");
    producer_of.insert(FRAMING_ISSUER.to_string(), "<framing>".to_string());
}

/// Wave 11 grant routing predicate — a [`RequestedGrant`] survives
/// grant integration iff its `component` field is either the all-zeros
/// wildcard or matches a [`fc_manifest::ComponentDecl::id`] in the
/// current manifest.
///
/// The all-zeros sentinel is preserved for backward compatibility with
/// guests that predate FC-0002's `component-id` widening — see the
/// module docs' Wave 11 note.
fn grant_targets_known_component(
    grant: &RequestedGrant,
    manifest_component_ids: &HashSet<[u8; COOKIE_ID_LEN]>,
) -> bool {
    grant.component == [0u8; COOKIE_ID_LEN]
        || manifest_component_ids.contains(&grant.component)
}

/// Build the advisory [`Explanation`] a Wave 11 grant-routing drop
/// surfaces on [`RuntimeResult::explanations`]. The summary names the
/// offending component id in lowercase hex so operators can grep the
/// manifest for it; the per-detail [`ExplanationDetail::component`]
/// carries the authorize guest that emitted the grant.
fn unknown_component_explanation(
    authorizer: &str,
    unknown_id: &[u8; COOKIE_ID_LEN],
) -> Explanation {
    let hex_id = hex_encode(unknown_id);
    Explanation {
        summary: format!(
            "authorize `{}` targeted unknown component id {}; grant dropped",
            authorizer, hex_id,
        ),
        details: vec![ExplanationDetail {
            component: authorizer.to_string(),
            severity: Severity::Warning,
            message: format!(
                "requested grant referenced component id {} which does not \
                 appear in the manifest; the grant was dropped without \
                 disturbing the aggregated decision",
                hex_id,
            ),
        }],
    }
}

fn build_materialised_event(
    now: i64,
    cookie_id: [u8; 32],
    instance: &str,
    grant: &RequestedGrant,
) -> fc_audit::AuditEvent {
    let constraint_keys = grant
        .constraints
        .iter()
        .map(|c| c.key().to_string())
        .collect();
    fc_audit::AuditEvent {
        kind: fc_audit::EventKind::Materialised,
        at: now,
        cookie_id,
        instance: instance.to_string(),
        interface: grant.interface.to_audit(),
        grant: Some(fc_audit::EffectiveGrantSummary {
            interface: grant.interface.to_audit(),
            resource: grant.resource.clone(),
            operations: grant.operations.clone(),
            constraint_keys,
            provenance_cookie_id: cookie_id,
            delegation_chain: None,
            issued_at: now,
            expires_at: grant.expires_at,
        }),
        details: "authorize output".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use fc_audit::MemorySink;
    use fc_broker::{Constraint, InterfaceId, RequestedGrant};
    use fc_context::{
        Attribute, Attributes, ChallengeRequest, Decision, DenyReason, Explanation,
        ExplanationDetail, Severity,
    };
    use fc_manifest::{
        ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
    };
    use fc_testing::{build_signed_envelope, StubSigner};

    // -----------------------------------------------------------------
    // Fixtures — a hand-built manifest with provides/consumes lets us
    // exercise the implicit-graph derivation path in fc-graph without
    // wrestling with fc-testing's ManifestBuilder (which is oriented
    // around verify_order, not per-component consumes).
    // -----------------------------------------------------------------

    fn test_issuer_principal() -> Principal {
        Principal::DidWeb("auth.example.com".into())
    }

    fn test_signer_principal() -> Principal {
        Principal::DidWeb("signer.example.com".into())
    }

    fn comp_decl(
        bytes_seed: &str,
        name: &str,
        role: ComponentRole,
        provides: &[&str],
        consumes: &[&str],
    ) -> (ComponentDecl, Vec<u8>) {
        // Distinct seeds -> distinct SHA-256 ids for the registry.
        let bytes = bytes_seed.as_bytes().to_vec();
        let id = fc_artifact::component_id(&bytes);
        let decl = ComponentDecl {
            id,
            name: name.into(),
            role,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            consumes: consumes.iter().map(|s| s.to_string()).collect(),
            config: BTreeMap::new(),
        };
        (decl, bytes)
    }

    fn manifest(components: Vec<ComponentDecl>) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: test_issuer_principal(),
            issued: 1_800_000_000,
            not_before: None,
            expires: Some(1_800_003_600),
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
        }
    }

    fn setup_verification(
        m: Manifest,
        bag: BTreeMap<[u8; 32], Vec<u8>>,
    ) -> fc_verify::Verification {
        let signer = StubSigner::ed25519(test_signer_principal());
        let (envelope_bytes, _) = build_signed_envelope(&m, bag, &signer).expect("issue");
        let verifier = fc_verify::Verifier::builder()
            .trusted_signer(test_signer_principal())
            .now(1_800_000_100)
            .build()
            .unwrap();
        verifier.verify(&envelope_bytes).expect("verify")
    }

    fn attrs_one(key: &str, value: AttributeValue) -> Attributes {
        Attributes {
            entries: vec![Attribute {
                key: key.to_string(),
                value,
            }],
        }
    }

    fn requested_grant(iface: &str) -> RequestedGrant {
        RequestedGrant {
            // Wave-10 widening — the fc_broker record now carries a
            // FC-0002-shaped 32-byte `component` alongside the
            // interface / resource / operations fields. The test
            // exercises grant aggregation, not id routing, so a zero
            // id is sufficient.
            component: [0u8; 32],
            interface: InterfaceId::new("wasi", iface, "types", "0.2.3"),
            resource: Some("/tmp".into()),
            operations: vec!["read".into()],
            constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
            expires_at: Some(1_800_003_600),
        }
    }

    // -----------------------------------------------------------------
    // linear_produce_then_verify_allow
    // -----------------------------------------------------------------

    #[test]
    // Regression coverage for the wave-15 invariant that the
    // `#[deprecated]` flat `attributes` bag stays empty; the assertion
    // is deliberately reading the deprecated field to guard against
    // silent re-populations.
    #[allow(deprecated)]
    fn linear_produce_then_verify_allow() {
        // producer("token") -> verifier(consumes token).
        let (p_decl, p_bytes) =
            comp_decl("prod-bytes", "prod", ComponentRole::Produce, &["token"], &[]);
        let (v_decl, v_bytes) = comp_decl(
            "verif-bytes",
            "verif",
            ComponentRole::Verify,
            &[],
            &["token"],
        );
        let mut bag = BTreeMap::new();
        bag.insert(p_decl.id, p_bytes);
        bag.insert(v_decl.id, v_bytes);
        let m = manifest(vec![p_decl.clone(), v_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            p_decl.id,
            ComponentBehaviour::Produce(Box::new(|_ctx| {
                attrs_one("token", AttributeValue::String("t42".into()))
            })),
        );
        reg.register(
            v_decl.id,
            ComponentBehaviour::Verify(Box::new(|ctx| {
                match ctx.get("token") {
                    Some(AttributeValue::String(s)) if s == "t42" => Decision::Allow,
                    _ => Decision::Deny(DenyReason {
                        code: "fc.test.bad".into(),
                        message: "missing token".into(),
                    }),
                }
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        assert!(out.grants.is_empty());
        assert!(out.explanation.is_none());
        // Producer outputs land on the produced_attributes surface;
        // the flat `attributes` bag is always empty on both the native
        // and wasmtime executors (framing is only surfaced to guests
        // through `HostCtx`, and the verify closure observed `token`
        // via `ctx.get` which is the only reason it returned Allow).
        assert!(
            out.attributes.entries.is_empty(),
            "flat attributes bag is always empty post wave-13",
        );
        let produced_keys: Vec<&str> = out
            .produced_attributes
            .iter()
            .map(|a| a.key.as_str())
            .collect();
        assert!(produced_keys.contains(&"token"));
    }

    // -----------------------------------------------------------------
    // deny_short_circuits
    // -----------------------------------------------------------------

    #[test]
    fn deny_short_circuits() {
        // producer("x") -> verify1 (deny) -> verify2 (must not be called).
        //
        // We chain verify1 -> verify2 by having verify1 also declare a
        // provides list, which forces them into distinct Kahn batches —
        // the exact "further verify/authorize invocations in subsequent
        // batches are skipped" case the module docs call out.
        let (p_decl, p_bytes) =
            comp_decl("prod", "prod", ComponentRole::Produce, &["x"], &[]);
        // verify1 "provides" y so verify2 has to wait for it — putting
        // them in separate Kahn batches so the short-circuit is
        // observable across a batch boundary.
        let (v1_decl, v1_bytes) = comp_decl(
            "v1",
            "v1",
            // v1 is Verify — the Produce-then-VA rule inside a batch
            // means v1's "provides" declaration influences the graph
            // topology (producing a data-dep edge) without changing v1's
            // role. This is a mild abuse of the schema (Verify normally
            // doesn't provide), but fc-graph accepts it and it makes the
            // test's short-circuit boundary crystal clear.
            ComponentRole::Verify,
            &["y"],
            &["x"],
        );
        let (v2_decl, v2_bytes) = comp_decl(
            "v2",
            "v2",
            ComponentRole::Verify,
            &[],
            &["y"],
        );
        let mut bag = BTreeMap::new();
        bag.insert(p_decl.id, p_bytes);
        bag.insert(v1_decl.id, v1_bytes);
        bag.insert(v2_decl.id, v2_bytes);
        let m = manifest(vec![p_decl.clone(), v1_decl.clone(), v2_decl.clone()]);
        let ver = setup_verification(m, bag);

        let v2_called = Arc::new(AtomicBool::new(false));
        let v2_called_probe = v2_called.clone();

        let mut reg = ComponentRegistry::new();
        reg.register(
            p_decl.id,
            ComponentBehaviour::Produce(Box::new(|_| {
                attrs_one("x", AttributeValue::Boolean(true))
            })),
        );
        reg.register(
            v1_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| {
                Decision::Deny(DenyReason {
                    code: "fc.test.no".into(),
                    message: "no".into(),
                })
            })),
        );
        reg.register(
            v2_decl.id,
            ComponentBehaviour::Verify(Box::new(move |_| {
                v2_called_probe.store(true, Ordering::SeqCst);
                Decision::Allow
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert!(matches!(out.decision, Decision::Deny(_)));
        assert!(
            !v2_called.load(Ordering::SeqCst),
            "verify2's closure must be skipped once verify1 denies",
        );
    }

    // -----------------------------------------------------------------
    // producer_first_writer_wins_no_conflict
    //
    // Under FC-0018 v0.2 § Aggregation semantics the produced-attribute
    // surface — and the underlying bag — are first-writer-wins on
    // duplicate keys. The pre-FC-0018 behaviour that raised
    // [`RuntimeError::ProducerConflict`] here has been replaced with a
    // silent drop; the earlier writer's value survives on both surfaces
    // and the executor returns Ok, not Err.
    // -----------------------------------------------------------------

    #[test]
    // Same rationale as `linear_produce_then_verify_allow` — reads the
    // deprecated flat `attributes` bag to guard the empty invariant.
    #[allow(deprecated)]
    fn producer_first_writer_wins_no_conflict() {
        // Two producers whose provides lists diverge (so the graph
        // build accepts both) but whose runtime closures happen to
        // write the same attribute key. Under FC-0018 v0.2 the
        // executor silently drops the second write instead of raising
        // ProducerConflict.
        let (p1_decl, p1_bytes) =
            comp_decl("p1", "p1", ComponentRole::Produce, &["a"], &[]);
        let (p2_decl, p2_bytes) =
            comp_decl("p2", "p2", ComponentRole::Produce, &["b"], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(p1_decl.id, p1_bytes);
        bag.insert(p2_decl.id, p2_bytes);
        let m = manifest(vec![p1_decl.clone(), p2_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            p1_decl.id,
            ComponentBehaviour::Produce(Box::new(|_| {
                attrs_one("shared", AttributeValue::Integer(1))
            })),
        );
        reg.register(
            p2_decl.id,
            ComponentBehaviour::Produce(Box::new(|_| {
                attrs_one("shared", AttributeValue::Integer(2))
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        // First writer wins on the aggregation surface.
        let shared = out
            .produced_attributes
            .iter()
            .filter(|a| a.key == "shared")
            .collect::<Vec<_>>();
        assert_eq!(shared.len(), 1, "duplicate produced_attribute entry");
        assert_eq!(shared[0].value, AttributeValue::Integer(1));
        // The flat attribute bag is always empty post wave-13 —
        // producer outputs land only on `produced_attributes` now.
        assert!(
            out.attributes.entries.is_empty(),
            "flat attributes bag is always empty post wave-13",
        );
    }

    // -----------------------------------------------------------------
    // missing_component_from_registry
    // -----------------------------------------------------------------

    #[test]
    fn missing_component_from_registry() {
        let (v_decl, v_bytes) =
            comp_decl("v", "v", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(v_decl.id, v_bytes);
        let m = manifest(vec![v_decl.clone()]);
        let ver = setup_verification(m, bag);

        // Empty registry — no behaviour for v.
        let reg = ComponentRegistry::new();
        let err = Executor::new().execute(&ver, &reg).unwrap_err();
        match err {
            RuntimeError::MissingComponent(hex) => {
                assert_eq!(hex, hex_encode(&v_decl.id));
            }
            other => panic!("expected MissingComponent, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // role_mismatch
    // -----------------------------------------------------------------

    #[test]
    fn role_mismatch() {
        // Manifest declares Verify; registry has a Produce.
        let (v_decl, v_bytes) =
            comp_decl("v", "v", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(v_decl.id, v_bytes);
        let m = manifest(vec![v_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            v_decl.id,
            ComponentBehaviour::Produce(Box::new(|_| Attributes::default())),
        );
        let err = Executor::new().execute(&ver, &reg).unwrap_err();
        match err {
            RuntimeError::RoleMismatch {
                name,
                declared,
                registered,
            } => {
                assert_eq!(name, "v");
                assert_eq!(declared, "verify");
                assert_eq!(registered, "produce");
            }
            other => panic!("expected RoleMismatch, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // authorize_deny_projects_to_verify_deny
    // -----------------------------------------------------------------

    #[test]
    fn authorize_deny_projects_to_verify_deny() {
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        let m = manifest(vec![a_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(|_| {
                AuthorizeOutput::Deny(Explanation {
                    summary: "policy forbids".into(),
                    details: vec![],
                })
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        match out.decision {
            Decision::Deny(reason) => {
                assert_eq!(reason.code, AUTHORIZER_DENIED_CODE);
                assert_eq!(reason.message, "policy forbids");
            }
            other => panic!("expected Deny, got {other:?}"),
        }
        assert!(out.grants.is_empty());
    }

    // -----------------------------------------------------------------
    // authorize_ok_grants_flow_through
    // -----------------------------------------------------------------

    #[test]
    fn authorize_ok_grants_flow_through() {
        // Authorize::Ok projects to Decision::Allow, so aggregation
        // yields Allow and grants survive the § Grant integration
        // filter.
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        let m = manifest(vec![a_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(|_| {
                AuthorizeOutput::Ok(vec![
                    requested_grant("filesystem"),
                    requested_grant("http"),
                ])
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        assert_eq!(out.grants.len(), 2);
        assert_eq!(
            out.grants[0].interface.canonical(),
            "wasi:filesystem/types@0.2.3"
        );
        assert_eq!(
            out.grants[1].interface.canonical(),
            "wasi:http/types@0.2.3"
        );
    }

    // -----------------------------------------------------------------
    // explain_runs_after_decision
    // -----------------------------------------------------------------

    #[test]
    fn explain_runs_after_decision() {
        let (v_decl, v_bytes) =
            comp_decl("v", "v", ComponentRole::Verify, &[], &[]);
        let (e_decl, e_bytes) =
            comp_decl("e", "explainer", ComponentRole::Explain, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(v_decl.id, v_bytes);
        bag.insert(e_decl.id, e_bytes);
        let m = manifest(vec![v_decl.clone(), e_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            v_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| Decision::Allow)),
        );
        reg.register(
            e_decl.id,
            ComponentBehaviour::Explain(Box::new(|ctx| Explanation {
                summary: format!("cookie {} explained", &ctx.cookie_id()[0]),
                details: vec![ExplanationDetail {
                    component: ctx.self_name().to_string(),
                    severity: Severity::Info,
                    message: "hello".into(),
                }],
            })),
        );

        let out = Executor::new().with_now(42).execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        let expl = out.explanation.expect("explanation present");
        assert!(expl.summary.contains("explained"));
        assert_eq!(expl.details.len(), 1);
        assert_eq!(expl.details[0].component, "explainer");
    }

    // -----------------------------------------------------------------
    // all_abstain_returns_abstain
    // -----------------------------------------------------------------

    #[test]
    fn all_abstain_returns_abstain() {
        let (v1_decl, v1_bytes) =
            comp_decl("v1", "v1", ComponentRole::Verify, &[], &[]);
        let (v2_decl, v2_bytes) =
            comp_decl("v2", "v2", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(v1_decl.id, v1_bytes);
        bag.insert(v2_decl.id, v2_bytes);
        let m = manifest(vec![v1_decl.clone(), v2_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            v1_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| Decision::Abstain)),
        );
        reg.register(
            v2_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| Decision::Abstain)),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Abstain);
        assert!(out.grants.is_empty());
    }

    // -----------------------------------------------------------------
    // audit_sink_receives_materialised_events
    // -----------------------------------------------------------------

    #[test]
    fn audit_sink_receives_materialised_events() {
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        let m = manifest(vec![a_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(|_| {
                AuthorizeOutput::Ok(vec![
                    requested_grant("filesystem"),
                    requested_grant("http"),
                ])
            })),
        );

        let sink = Arc::new(MemorySink::new());
        let sink_dyn: Arc<dyn AuditSink> = sink.clone();
        let out = Executor::new()
            .with_now(1_800_000_500)
            .with_audit_sink(sink_dyn)
            .execute(&ver, &reg)
            .expect("execute");
        assert_eq!(out.decision, Decision::Allow);

        let events = sink.snapshot();
        assert_eq!(events.len(), 2, "one event per granted RequestedGrant");
        for event in &events {
            assert_eq!(event.kind, fc_audit::EventKind::Materialised);
            assert_eq!(event.at, 1_800_000_500);
            assert_eq!(event.instance, "authz");
            assert_eq!(event.cookie_id, ver.cookie_id);
            assert_eq!(event.details, "authorize output");
            let g = event.grant.as_ref().expect("summary populated");
            assert_eq!(g.provenance_cookie_id, ver.cookie_id);
            assert_eq!(g.issued_at, 1_800_000_500);
            assert_eq!(g.constraint_keys, vec!["fc.fs.read-only"]);
        }
        assert_eq!(
            events[0].interface.canonical(),
            "wasi:filesystem/types@0.2.3"
        );
        assert_eq!(events[1].interface.canonical(), "wasi:http/types@0.2.3");
    }

    #[test]
    fn audit_sink_receives_no_events_on_deny() {
        // Grants are dropped on non-Allow decisions, and audit events
        // follow the grants — so a Deny run emits zero events even
        // though an Authorize::Ok fired.
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let (v_decl, v_bytes) =
            comp_decl("v", "veto", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        bag.insert(v_decl.id, v_bytes);
        // Order matters: authz runs first so it emits its Ok
        // contribution before the veto denies. This exercises the
        // "grants collected but discarded on final Deny" branch.
        let m = manifest(vec![a_decl.clone(), v_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(|_| {
                AuthorizeOutput::Ok(vec![requested_grant("filesystem")])
            })),
        );
        // authz sits in batch 0 and contributes an Ok grant; v is
        // second in verify_order and denies. The final aggregation is
        // Deny (a single Deny wins over Allow), so the grants collected
        // from authz are discarded and the audit sink stays empty.
        reg.register(
            v_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| {
                Decision::Deny(DenyReason {
                    code: "fc.test.veto".into(),
                    message: "no".into(),
                })
            })),
        );

        let sink = Arc::new(MemorySink::new());
        let sink_dyn: Arc<dyn AuditSink> = sink.clone();
        let out = Executor::new()
            .with_audit_sink(sink_dyn)
            .execute(&ver, &reg)
            .expect("execute");
        assert!(matches!(out.decision, Decision::Deny(_)));
        // FC-0018 v0.2 § Aggregation semantics — grants is append-only,
        // so authz's advisory Ok grant survives on the RuntimeResult
        // even though the aggregated Decision is Deny.
        assert_eq!(out.grants.len(), 1, "grants are append-only on Deny");
        // Audit materialisation stays gated on Decision::Allow — a
        // Deny run emits zero events regardless of what advisory
        // grants surfaced on RuntimeResult.grants.
        assert!(
            sink.snapshot().is_empty(),
            "audit materialisation is gated on Decision::Allow",
        );
    }

    // -----------------------------------------------------------------
    // diamond_graph_executes_in_order
    // -----------------------------------------------------------------

    #[test]
    fn diamond_graph_executes_in_order() {
        // A produces x, B produces y (both independent → batch 0),
        // C produces combined (consumes x and y → batch 1),
        // D verifies (consumes combined → batch 2).
        //
        // Assertions:
        //   * Every closure fires exactly once.
        //   * Order of closure invocations is A, B, C, D (deterministic
        //     within a Kahn batch by manifest declaration order).
        let (a_decl, a_bytes) =
            comp_decl("A", "A", ComponentRole::Produce, &["x"], &[]);
        let (b_decl, b_bytes) =
            comp_decl("B", "B", ComponentRole::Produce, &["y"], &[]);
        let (c_decl, c_bytes) = comp_decl(
            "C",
            "C",
            ComponentRole::Produce,
            &["combined"],
            &["x", "y"],
        );
        let (d_decl, d_bytes) = comp_decl(
            "D",
            "D",
            ComponentRole::Verify,
            &[],
            &["combined"],
        );

        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        bag.insert(b_decl.id, b_bytes);
        bag.insert(c_decl.id, c_bytes);
        bag.insert(d_decl.id, d_bytes);
        let m = manifest(vec![
            a_decl.clone(),
            b_decl.clone(),
            c_decl.clone(),
            d_decl.clone(),
        ]);
        let ver = setup_verification(m, bag);

        let call_log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_a = call_log.clone();
        let log_b = call_log.clone();
        let log_c = call_log.clone();
        let log_d = call_log.clone();

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Produce(Box::new(move |_| {
                log_a.lock().unwrap().push("A".into());
                attrs_one("x", AttributeValue::Integer(1))
            })),
        );
        reg.register(
            b_decl.id,
            ComponentBehaviour::Produce(Box::new(move |_| {
                log_b.lock().unwrap().push("B".into());
                attrs_one("y", AttributeValue::Integer(2))
            })),
        );
        reg.register(
            c_decl.id,
            ComponentBehaviour::Produce(Box::new(move |ctx| {
                log_c.lock().unwrap().push("C".into());
                // Combine x + y as a sanity check that the bag really
                // carried the previous batch's writes.
                let x = match ctx.get("x") {
                    Some(AttributeValue::Integer(i)) => *i,
                    _ => panic!("x missing"),
                };
                let y = match ctx.get("y") {
                    Some(AttributeValue::Integer(i)) => *i,
                    _ => panic!("y missing"),
                };
                attrs_one("combined", AttributeValue::Integer(x + y))
            })),
        );
        reg.register(
            d_decl.id,
            ComponentBehaviour::Verify(Box::new(move |ctx| {
                log_d.lock().unwrap().push("D".into());
                match ctx.get("combined") {
                    Some(AttributeValue::Integer(3)) => Decision::Allow,
                    other => Decision::Deny(DenyReason {
                        code: "fc.test.bad".into(),
                        message: format!("combined = {other:?}"),
                    }),
                }
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);

        let log = call_log.lock().unwrap().clone();
        assert_eq!(log, vec!["A", "B", "C", "D"], "batch order must be A B C D");
    }

    // -----------------------------------------------------------------
    // Extra coverage: challenge, batch counts, and delegate-skip
    // -----------------------------------------------------------------

    #[test]
    fn challenge_beats_allow_when_no_deny() {
        // FC-0005 § Decision aggregation: challenge outranks Allow when
        // no Deny is present. This test is the runtime-level analogue of
        // fc-context's aggregate_challenge_beats_allow_and_abstain.
        let (v1_decl, v1_bytes) =
            comp_decl("v1", "v1", ComponentRole::Verify, &[], &[]);
        let (v2_decl, v2_bytes) =
            comp_decl("v2", "v2", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(v1_decl.id, v1_bytes);
        bag.insert(v2_decl.id, v2_bytes);
        let m = manifest(vec![v1_decl.clone(), v2_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            v1_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| Decision::Allow)),
        );
        reg.register(
            v2_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| {
                Decision::Challenge(ChallengeRequest {
                    code: "mfa".into(),
                    message: "please prove it".into(),
                    params: vec![],
                })
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert!(matches!(out.decision, Decision::Challenge(_)));
        assert!(out.grants.is_empty(), "challenge is not Allow → no grants");
    }

    #[test]
    fn produce_runs_even_after_deny_so_explain_can_read_the_bag() {
        // Ordering:
        //   batch 0: verify (denies)
        //   batch 1: produce (must still fire so explain in batch 2 can
        //            observe the attribute; the module docs pin this).
        //   batch 2: explain (reads the produce's attribute).
        //
        // We wire the batches via a produce chain: verify emits "seed",
        // producer2 consumes "seed" and emits "final", explain consumes
        // "final".
        let (v_decl, v_bytes) = comp_decl(
            "v",
            "v",
            ComponentRole::Verify,
            &["seed"],
            &[],
        );
        let (p_decl, p_bytes) = comp_decl(
            "p2",
            "p2",
            ComponentRole::Produce,
            &["final"],
            &["seed"],
        );
        let (e_decl, e_bytes) = comp_decl(
            "e",
            "e",
            ComponentRole::Explain,
            &[],
            &["final"],
        );

        let mut bag = BTreeMap::new();
        bag.insert(v_decl.id, v_bytes);
        bag.insert(p_decl.id, p_bytes);
        bag.insert(e_decl.id, e_bytes);
        let m = manifest(vec![v_decl.clone(), p_decl.clone(), e_decl.clone()]);
        let ver = setup_verification(m, bag);

        let produce_called = Arc::new(AtomicUsize::new(0));
        let explain_called = Arc::new(AtomicUsize::new(0));
        let produce_probe = produce_called.clone();
        let explain_probe = explain_called.clone();

        let mut reg = ComponentRegistry::new();
        reg.register(
            v_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| {
                Decision::Deny(DenyReason {
                    code: "fc.test.no".into(),
                    message: "no".into(),
                })
            })),
        );
        // Verify's role is Verify, but it also declares provides=["seed"].
        // The executor treats it as Verify (its role) — it does NOT read
        // any Produce output from this closure. So we need another
        // wired Produce that emits "seed". Simplest: skip the produce
        // chain entirely and just re-declare the graph.
        //
        // Actually, since Verify has provides=["seed"], fc-graph builds
        // an edge Verify -> Produce(p2). But the executor never invokes
        // Verify as a producer — so "seed" is never actually written,
        // and p2's ctx.get("seed") returns None. That's fine for this
        // test: it just proves p2 fires post-deny (the assertion is on
        // the atomic counter, not the attribute value).
        reg.register(
            p_decl.id,
            ComponentBehaviour::Produce(Box::new(move |_| {
                produce_probe.fetch_add(1, Ordering::SeqCst);
                attrs_one("final", AttributeValue::Boolean(true))
            })),
        );
        reg.register(
            e_decl.id,
            ComponentBehaviour::Explain(Box::new(move |ctx| {
                explain_probe.fetch_add(1, Ordering::SeqCst);
                let saw_final = ctx.get("final").is_some();
                Explanation {
                    summary: format!("saw_final={saw_final}"),
                    details: vec![],
                }
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert!(matches!(out.decision, Decision::Deny(_)));
        // Produce ran even though verify denied.
        assert_eq!(produce_called.load(Ordering::SeqCst), 1);
        // Explain ran and observed the post-deny produce output.
        assert_eq!(explain_called.load(Ordering::SeqCst), 1);
        let expl = out.explanation.expect("explanation");
        assert_eq!(expl.summary, "saw_final=true");
    }

    #[test]
    // Same rationale as `linear_produce_then_verify_allow` — reads the
    // deprecated flat `attributes` bag to guard the empty invariant.
    #[allow(deprecated)]
    fn framing_attributes_are_seeded() {
        // Framing attributes are surfaced to guests through
        // `HostCtx::get`, not through `RuntimeResult.attributes` (the
        // flat bag is always empty post wave-13). Wire a Produce
        // closure that echoes each framing key back through
        // `produced_attributes` so the test can inspect what the guest
        // observed.
        let (p_decl, p_bytes) = comp_decl(
            "framing-probe",
            "probe",
            ComponentRole::Produce,
            &["fc.cookie.id.echo", "fc.cookie.issuer.echo"],
            &[],
        );
        let mut bytes_bag = BTreeMap::new();
        bytes_bag.insert(p_decl.id, p_bytes);
        let m = manifest(vec![p_decl.clone()]);
        let ver = setup_verification(m, bytes_bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            p_decl.id,
            ComponentBehaviour::Produce(Box::new(|ctx| {
                let mut entries = Vec::new();
                if let Some(v) = ctx.get(FRAMING_COOKIE_ID) {
                    entries.push(Attribute {
                        key: "fc.cookie.id.echo".into(),
                        value: v.clone(),
                    });
                }
                if let Some(v) = ctx.get(FRAMING_ISSUER) {
                    entries.push(Attribute {
                        key: "fc.cookie.issuer.echo".into(),
                        value: v.clone(),
                    });
                }
                Attributes { entries }
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Abstain);
        // Wave-13 semantic — the flat attribute bag stays empty even
        // when framing is seeded on the internal bag.
        assert!(
            out.attributes.entries.is_empty(),
            "flat attributes bag is always empty post wave-13",
        );
        // The producer observed both framing keys via `HostCtx::get`,
        // so they surface (echoed) on `produced_attributes`.
        let cookie_hex = out
            .produced_attributes
            .iter()
            .find(|a| a.key == "fc.cookie.id.echo")
            .expect("producer observed framing cookie id");
        match &cookie_hex.value {
            AttributeValue::String(s) => {
                assert_eq!(s.len(), 64, "cookie id hex is 64 chars");
                assert_eq!(s, &hex_encode(&ver.cookie_id));
            }
            other => panic!("unexpected framing type: {other:?}"),
        }
        let issuer = out
            .produced_attributes
            .iter()
            .find(|a| a.key == "fc.cookie.issuer.echo")
            .expect("producer observed framing issuer");
        assert_eq!(
            issuer.value,
            AttributeValue::String("did:web:auth.example.com".into()),
        );
    }

    // -----------------------------------------------------------------
    // Wave 11 grant routing — RequestedGrant.component field.
    //
    // Three cases, matching FC-0002 § Component id invariant plus the
    // FC-0018 v0.2 append-only grants surface:
    //
    // 1. `grant_component_matching_manifest_id_survives` — an authorize
    //    guest that targets a real manifest component by id lands the
    //    grant on RuntimeResult.grants and leaves the advisory
    //    explanations vector empty.
    // 2. `grant_component_unknown_id_is_dropped_with_explanation` — a
    //    grant that names an id absent from the manifest is dropped
    //    and RuntimeResult.explanations grows by exactly one advisory
    //    entry naming the offending authorizer.
    // 3. `grant_component_zero_id_is_wildcard_and_survives` — the
    //    all-zeros sentinel is the pre-widening default and MUST
    //    continue to land on grants unchanged.
    // -----------------------------------------------------------------

    fn requested_grant_targeting(
        iface: &str,
        component: [u8; 32],
    ) -> RequestedGrant {
        RequestedGrant {
            component,
            interface: InterfaceId::new("wasi", iface, "types", "0.2.3"),
            resource: Some("/tmp".into()),
            operations: vec!["read".into()],
            constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
            expires_at: Some(1_800_003_600),
        }
    }

    #[test]
    fn grant_component_matching_manifest_id_survives() {
        // The authorize guest emits a grant whose `component` field
        // names a real component in the manifest (its verify sibling).
        // The grant must land on RuntimeResult.grants verbatim and
        // NOT produce an advisory drop explanation.
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let (v_decl, v_bytes) =
            comp_decl("v", "verify-target", ComponentRole::Verify, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        bag.insert(v_decl.id, v_bytes);
        let m = manifest(vec![a_decl.clone(), v_decl.clone()]);
        let ver = setup_verification(m, bag);

        let target_id = v_decl.id;
        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(move |_| {
                AuthorizeOutput::Ok(vec![requested_grant_targeting(
                    "filesystem",
                    target_id,
                )])
            })),
        );
        reg.register(
            v_decl.id,
            ComponentBehaviour::Verify(Box::new(|_| Decision::Allow)),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        assert_eq!(out.grants.len(), 1, "grant with matching id survives");
        assert_eq!(out.grants[0].component, target_id);
        assert!(
            out.explanations.is_empty(),
            "no advisory drop explanation on match",
        );
    }

    #[test]
    fn grant_component_unknown_id_is_dropped_with_explanation() {
        // The authorize guest names a component id that is not in the
        // manifest. The grant must be dropped and RuntimeResult
        // .explanations must grow by exactly one advisory entry naming
        // the authorizer.
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        let m = manifest(vec![a_decl.clone()]);
        let ver = setup_verification(m, bag);

        // A non-zero id that will not appear in the manifest.
        let unknown_id: [u8; 32] = [0xAB; 32];

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(move |_| {
                AuthorizeOutput::Ok(vec![
                    requested_grant_targeting("filesystem", unknown_id),
                ])
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        // Aggregation is still Allow — the authorize said "yes".
        assert_eq!(out.decision, Decision::Allow);
        // Grant dropped.
        assert!(
            out.grants.is_empty(),
            "grant with unknown component id must be dropped",
        );
        // One advisory explanation appended, naming the offending
        // authorizer and the unknown id in hex.
        assert_eq!(out.explanations.len(), 1, "one drop explanation");
        let exp = &out.explanations[0];
        assert!(
            exp.summary.contains("authz"),
            "advisory summary names the authorizer, got {:?}",
            exp.summary,
        );
        let hex_id = hex_encode(&unknown_id);
        assert!(
            exp.summary.contains(&hex_id),
            "advisory summary carries the unknown id in hex, got {:?}",
            exp.summary,
        );
        assert_eq!(exp.details.len(), 1);
        assert_eq!(exp.details[0].component, "authz");
        assert_eq!(exp.details[0].severity, Severity::Warning);
    }

    #[test]
    fn grant_component_zero_id_is_wildcard_and_survives() {
        // The pre-widening default — an authorize guest that emits a
        // grant with `component = [0; 32]` MUST have that grant land
        // on RuntimeResult.grants unchanged (wildcard / "applies to any
        // component"). This is the backward-compat path every wave-10
        // test relies on.
        let (a_decl, a_bytes) =
            comp_decl("a", "authz", ComponentRole::Authorize, &[], &[]);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        let m = manifest(vec![a_decl.clone()]);
        let ver = setup_verification(m, bag);

        let mut reg = ComponentRegistry::new();
        reg.register(
            a_decl.id,
            ComponentBehaviour::Authorize(Box::new(|_| {
                AuthorizeOutput::Ok(vec![requested_grant_targeting(
                    "filesystem",
                    [0u8; 32],
                )])
            })),
        );

        let out = Executor::new().execute(&ver, &reg).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        assert_eq!(
            out.grants.len(),
            1,
            "zero-id wildcard grant survives verbatim",
        );
        assert_eq!(out.grants[0].component, [0u8; 32]);
        assert!(
            out.explanations.is_empty(),
            "wildcard grant does not surface an advisory drop",
        );
    }
}
