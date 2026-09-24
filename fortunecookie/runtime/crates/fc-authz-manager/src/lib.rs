//! FC-0029 authorization-request manager (Phase 0 MVP).
//!
//! Normative references:
//!
//! * FC-0029 §3.4 — resolvers as peers; the manager routes
//!   requirements to resolvers via
//!   [`fc_resolver::ResolverRegistry`].
//! * FC-0029 §7 — durable request lifecycle the manager
//!   orchestrates.
//! * FC-0029 §10 — [`AuthorizationOutcome`] surface returned from
//!   [`AuthorizationRequestManager::authorize`].
//! * FC-0029 §17 — state machine the manager enforces via the
//!   store.
//! * FC-0029 §62 — the manager is the seam between the store (durable
//!   truth) and any live subscribers (Phase 2+).
//! * FC-0029 §75 — restart-and-recover semantics MVP proves via the
//!   store's serialise/deserialise path.
//!
//! # What this crate provides
//!
//! * [`AuthorizationRequestManager`] — the orchestrator. Wraps a
//!   store handle and a resolver registry. Every state transition
//!   goes through the store; every fact goes through a resolver.
//! * [`AuthorizeInput`] — the caller's request payload. Kept as a
//!   struct so future fields (delegation chain, principal hints, ...)
//!   can be added additively.
//! * [`ManagerError`] — the error taxonomy.
//!
//! # What this crate deliberately does NOT do (MVP scope)
//!
//! * No wake registry / futures / streams — Phase 2.
//! * No CLI / stream ergonomics — Phase 2+.
//! * No Continuity-backed store — Phase 4.
//! * No human resolver plumbing (the manager does not distinguish
//!   resolver kinds; it just dispatches through the registry).
//! * No capability derivation — MVP returns a stub
//!   [`fc_authz_request::CapabilityReference`] whose `id` is the
//!   request id.
//!
//! # The MVP evaluation flow
//!
//! ```text
//!   caller ──authorize(input)──► manager
//!                                   │
//!                    (creates request in store)
//!                                   │
//!                    (for each requirement, resolver.resolve)
//!                                   │
//!                    ├── all Success ──► store.set_state(Allowed) ──► Allowed(cap_ref)
//!                    │
//!                    ├── any Failed ───► store.set_state(Denied)  ──► Denied(reason)
//!                    │
//!                    └── any Pending ──► leave in Waiting; return Waiting(state)
//!                                                                     │
//!   caller ──submit_fact(req_id, requirement_id, value)──► manager
//!                                   │
//!                    (store.submit_value + reevaluate)
//!                                   │
//!                    (as above — Allowed / Denied / Waiting)
//! ```

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use thiserror::Error;

use fc_audit::{AuditEvent, AuditSink, EventKind, InterfaceId};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, Denial, OperationHash, Provenance, RequestBinding,
    RequestId, RequestSnapshot, RequestState, Requirement, RequirementId, SatisfiedValue, Scope,
    UseCount, WaitingState,
};

pub mod wake;

pub use wake::{WakeHandler, WakeRegistry};

/// FC-0029 Phase 3 issuance policy — the invocation-scope shape the
/// caller wants a materialised capability to carry. Passed on
/// [`AuthorizeInput::capability_policy`]; when absent, the manager
/// mints the pre-Phase-3 stub capability (`cap-<request-id>`,
/// `policy_version = 0`, `Scope::OneShot`, `UseCount::OneShot`, no
/// expiry) — the shape earlier callers already depend on.
///
/// FC-0029 §32 ("policy version at issuance") and §33 ("scope +
/// use-count taxonomy") define the semantics of each field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityPolicy {
    /// FC-0029 §32 — policy version at issuance. `0` continues to
    /// be the pre-Phase-3 sentinel; a real policy version starts at
    /// `1`.
    pub policy_version: u32,
    /// FC-0029 §33 — invocation scope. `Scope::OneShot` is the
    /// safe default; `Scope::Repository` / `Scope::Session` /
    /// `Scope::TimeBounded` narrow further.
    pub scope: Scope,
    /// FC-0029 §33 — invocation budget. Pair `UseCount::Unlimited`
    /// with a tight `scope` or `expires_at` (advisory — the
    /// `fc-authz-cap::UseTracker` provides atomic enforcement on
    /// top).
    pub use_count: UseCount,
    /// Optional POSIX-time expiry (seconds). Invocations at or
    /// after this instant MUST fail the `fc-authz-cap::verify_binding`
    /// gate.
    pub expires_at: Option<i64>,
}

impl Default for CapabilityPolicy {
    fn default() -> Self {
        Self {
            policy_version: 0,
            scope: Scope::OneShot,
            use_count: UseCount::OneShot,
            expires_at: None,
        }
    }
}
use fc_authz_store::{AuthorizationStore, StoreError};
use fc_resolver::{RegistryError, ResolutionStatus, ResolverRegistry};

/// FC-0029 §58 → FC-0010 § Audit bridge context.
///
/// The FC-0029 authorization-request event stream is keyed by
/// `request_id` + `sequence`, whereas the FC-0010 [`AuditEvent`] is
/// keyed by `cookie_id` + WIT interface. The two vocabularies are
/// deliberately separate — pre-materialization request events have no
/// cookie yet — so bridging into a single audit sink requires the
/// caller to supply a stable `cookie_id` (an authorization-request
/// synthetic id, or all-zero sentinel), the target WIT interface, and
/// a runtime instance label. The bridge stamps every emitted
/// [`AuditEvent`] with this triple.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditContext {
    /// Stable 32-byte id for this authorization-request thread. The
    /// FortuneCookie broker path uses the issued cookie's SHA-256 as
    /// `cookie_id`; the authz-request bridge accepts any 32-byte
    /// value — an operator can hash the request id, use an all-zero
    /// sentinel for pre-materialization, or reuse the eventual
    /// capability id if it is known ahead of time.
    pub cookie_id: [u8; 32],
    /// The WIT interface the authorization request pertains to.
    pub interface: InterfaceId,
    /// Free-form runtime instance label (component identity +
    /// instantiation counter). Mirrors [`AuditEvent::instance`].
    pub instance: String,
}

/// State the manager carries per outstanding request to keep the
/// audit bridge stateless from the caller's perspective. Populated
/// on [`AuthorizationRequestManager::authorize`], cleared when the
/// request reaches a terminal state.
#[derive(Default)]
struct AuditBridgeState {
    contexts: Mutex<BTreeMap<RequestId, AuditContext>>,
}

impl AuditBridgeState {
    fn remember(&self, id: RequestId, ctx: AuditContext) {
        if let Ok(mut guard) = self.contexts.lock() {
            guard.insert(id, ctx);
        }
    }

    fn get(&self, id: &RequestId) -> Option<AuditContext> {
        self.contexts.lock().ok().and_then(|g| g.get(id).cloned())
    }

    fn forget(&self, id: &RequestId) {
        if let Ok(mut guard) = self.contexts.lock() {
            guard.remove(id);
        }
    }
}

/// Per-request capability-issuance policy, kept alongside the audit
/// context so `submit_fact` can drive the same policy the original
/// `authorize` call chose. Cleared on terminal transition.
#[derive(Default)]
struct CapabilityPolicyState {
    policies: Mutex<BTreeMap<RequestId, CapabilityPolicy>>,
}

impl CapabilityPolicyState {
    fn remember(&self, id: RequestId, policy: CapabilityPolicy) {
        if let Ok(mut guard) = self.policies.lock() {
            guard.insert(id, policy);
        }
    }

    fn get(&self, id: &RequestId) -> Option<CapabilityPolicy> {
        self.policies.lock().ok().and_then(|g| g.get(id).cloned())
    }

    fn forget(&self, id: &RequestId) {
        if let Ok(mut guard) = self.policies.lock() {
            guard.remove(id);
        }
    }
}

/// FC-0029 §59 — the seam a downstream observation crate
/// implements to receive the elapsed time between `authorize` and
/// each terminal transition (Allowed / Denied / Expired /
/// Cancelled). Kept deliberately narrow — one method, one scalar —
/// so a Prometheus / OTel / log-based observer wires in without
/// pulling any specific metrics crate into `fc-authz-manager`.
///
/// The `fc-authz-metrics::AuthzMetrics` counter implements this
/// trait; its Prometheus reporter surfaces the observation as the
/// `fortunecookie_authorization_wait_duration_seconds` histogram
/// per FC-0029 §59.
pub trait WaitDurationObserver: Send + Sync {
    /// Record one observation of the elapsed request lifetime.
    /// Called at MOST once per request — on the terminal
    /// transition.
    fn observe_wait_duration_ms(&self, duration_ms: u64);
}

/// State the manager carries so terminal transitions can compute
/// the elapsed request lifetime for
/// [`WaitDurationObserver::observe_wait_duration_ms`]. Populated
/// on [`AuthorizationRequestManager::authorize`], drained on
/// terminal transitions. Shared via `Arc` so manager clones see
/// the same table.
#[derive(Default)]
struct CreatedAtState {
    entries: Mutex<BTreeMap<RequestId, i64>>,
}

impl CreatedAtState {
    fn remember(&self, id: RequestId, at: i64) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert(id, at);
        }
    }

    fn take(&self, id: &RequestId) -> Option<i64> {
        self.entries.lock().ok().and_then(|mut g| g.remove(id))
    }
}

/// FC-0029 §62 orchestrator.
///
/// Cloneable — the underlying store handle is an `Arc` and the
/// resolver registry is a `Clone`-cheap `BTreeMap`. Multiple manager
/// instances backed by the same store observe the same durable
/// state, which is the property Phase 4 (Continuity) needs.
#[derive(Clone)]
pub struct AuthorizationRequestManager {
    store: Arc<dyn AuthorizationStore>,
    resolvers: ResolverRegistry,
    /// Injectable clock — tests pin `now` for determinism.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Optional FC-0010 audit sink. When present, the manager
    /// cross-posts FC-0029 §58 lifecycle events into the audit
    /// stream. The bridge is fire-and-forget — a failing sink is
    /// tracked on `AuditSink::dropped` but never blocks the
    /// authorization path.
    audit_sink: Option<Arc<dyn AuditSink>>,
    /// Per-request context needed by the bridge. Populated on
    /// `authorize`, drained on terminal transitions. Shared via
    /// `Arc` so clones of the manager see the same table.
    audit_state: Arc<AuditBridgeState>,
    /// Per-request capability-issuance policy, remembered so
    /// `submit_fact`-driven terminal transitions mint the shape
    /// the original `authorize` call requested.
    policy_state: Arc<CapabilityPolicyState>,
    /// Optional FC-0029 §63 wake registry. When present, every
    /// terminal transition (Allowed / Denied / Expired /
    /// Cancelled) calls [`WakeRegistry::notify`] for the
    /// request id, waking any live subscribers. Absent by
    /// default so pre-Phase-1 callers see no behavioural
    /// change.
    wake_registry: Option<Arc<WakeRegistry>>,
    /// FC-0029 §59 wait-duration observer. When present, every
    /// terminal transition (Allowed / Denied / Expired /
    /// Cancelled) computes `duration_ms = (now - created_at) *
    /// 1000` and hands it to the observer. Absent by default —
    /// pre-Phase-8 callers see no behavioural change.
    wait_duration_observer: Option<Arc<dyn WaitDurationObserver>>,
    /// Per-request created_at stamps for the wait-duration
    /// observation path. Populated on `authorize`, drained on
    /// terminal transitions (regardless of whether the observer
    /// is wired — the map does not grow unbounded).
    created_at_state: Arc<CreatedAtState>,
}

impl AuthorizationRequestManager {
    /// Construct a manager backed by `store` with `resolvers`.
    ///
    /// The `now` closure lets tests inject a monotonic clock and
    /// production callers wire in a real one. FC-0029 §60 leaves
    /// the clock source to the runtime — `SystemTime::now()` is
    /// the obvious default but keeping it injectable makes the
    /// acceptance test deterministic.
    pub fn new(
        store: Arc<dyn AuthorizationStore>,
        resolvers: ResolverRegistry,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            store,
            resolvers,
            now,
            audit_sink: None,
            audit_state: Arc::new(AuditBridgeState::default()),
            policy_state: Arc::new(CapabilityPolicyState::default()),
            wake_registry: None,
            wait_duration_observer: None,
            created_at_state: Arc::new(CreatedAtState::default()),
        }
    }

    /// Attach an FC-0010 audit sink so the manager cross-posts
    /// FC-0029 §58 request-lifecycle events into it. Returns the
    /// manager for chaining. Callers who also want events emitted
    /// must supply an [`AuditContext`] on the corresponding
    /// [`AuthorizeInput`].
    pub fn with_audit_sink(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = Some(sink);
        self
    }

    /// Attach a FC-0029 §63 [`WakeRegistry`] so every terminal
    /// transition wakes live subscribers on the request's id.
    /// The registry is `Arc`-shared: the caller keeps its own
    /// clone to add subscribers.
    ///
    /// Absent by default — pre-Phase-1 callers see no
    /// behavioural change. FC-0033 Slice 5's `RetryHint`
    /// callers can layer a wake subscription on top so a
    /// `PollUntilFresh` loop wakes when the underlying request
    /// transitions.
    pub fn with_wake_registry(mut self, registry: Arc<WakeRegistry>) -> Self {
        self.wake_registry = Some(registry);
        self
    }

    /// FC-0029 §59 — attach a [`WaitDurationObserver`]. When
    /// present, every terminal transition computes `duration_ms =
    /// (terminal_at - created_at) * 1000` and hands it to the
    /// observer. Absent by default so pre-Phase-8 callers see no
    /// behavioural change.
    ///
    /// The `fc-authz-metrics::AuthzMetrics` counter implements
    /// [`WaitDurationObserver`]; wire the same handle here that
    /// downstream reporters (Prometheus, OTel, statsd) read
    /// snapshots from.
    pub fn with_wait_duration_observer(
        mut self,
        observer: Arc<dyn WaitDurationObserver>,
    ) -> Self {
        self.wait_duration_observer = Some(observer);
        self
    }

    /// Compute the wait duration for `request_id` and hand it to
    /// the observer, if wired. Also drains the created_at
    /// side-table regardless of observer presence so the map does
    /// not grow unbounded.
    ///
    /// Called on every terminal transition (Allowed / Denied /
    /// Expired / Cancelled). No-op when the created_at entry is
    /// missing (a request that entered a terminal state without
    /// going through `authorize` on this manager instance — e.g.
    /// after a restart from a Continuity snapshot).
    fn observe_terminal_duration(&self, request_id: &RequestId, terminal_at: i64) {
        if let Some(created_at) = self.created_at_state.take(request_id) {
            if let Some(observer) = &self.wait_duration_observer {
                let elapsed = terminal_at.saturating_sub(created_at).max(0) as u64;
                // Convert seconds → milliseconds. FC-0029 §60 keeps
                // the clock at seconds resolution so millisecond
                // precision beyond `elapsed * 1000` isn't
                // available at this layer — the histogram buckets
                // (0.1s → 24h) are the operating scale anyway.
                observer.observe_wait_duration_ms(elapsed.saturating_mul(1_000));
            }
        }
    }

    /// Fire the wake registry (if any) for `request_id`. Called
    /// on every terminal transition — Allowed / Denied /
    /// Expired / Cancelled. Silently returns zero when the
    /// registry is absent, so the wire-up is truly opt-in.
    fn notify_wake(&self, request_id: &RequestId) -> usize {
        match &self.wake_registry {
            Some(reg) => reg.notify(request_id),
            None => 0,
        }
    }

    fn emit_audit(&self, ctx: &AuditContext, kind: EventKind, details: String, at: i64) {
        if let Some(sink) = &self.audit_sink {
            let event = AuditEvent {
                kind,
                at,
                cookie_id: ctx.cookie_id,
                instance: ctx.instance.clone(),
                interface: ctx.interface.clone(),
                grant: None,
                details,
            };
            sink.emit(&event);
        }
    }

    /// Attempt to authorize `input`. Creates a durable request in
    /// the store, dispatches requirements to resolvers, and
    /// returns the terminal or waiting outcome.
    pub fn authorize(
        &self,
        input: AuthorizeInput,
    ) -> Result<(RequestId, AuthorizationOutcome), ManagerError> {
        let now = (self.now)();
        let id = self.store.create(
            input.operation_hash.clone(),
            input.requirements.clone(),
            now,
        )?;
        // FC-0029 §59 — stamp the created_at side-table so a
        // terminal transition can compute the elapsed wait
        // duration for the observer.
        self.created_at_state.remember(id.clone(), now);
        // Bridge the FC-0029 §58 `Created` event to the audit sink
        // before evaluation runs, so operators see the request even
        // if a resolver panics.
        if let Some(ctx) = input.audit_context.clone() {
            self.emit_audit(
                &ctx,
                EventKind::RequestCreated,
                format!("request-id={id} sequence=0"),
                now,
            );
            self.audit_state.remember(id.clone(), ctx);
        }
        // Remember the caller's capability policy so a
        // `submit_fact`-driven Allowed transition mints the same
        // shape the original request asked for.
        if let Some(policy) = input.capability_policy.clone() {
            self.policy_state.remember(id.clone(), policy);
        }
        // FC-0029 §58 `evaluation-started` — emitted after
        // Created so downstream consumers see the pair in order.
        if let Some(ctx) = self.audit_state.get(&id) {
            self.emit_audit(
                &ctx,
                EventKind::EvaluationStarted,
                format!("request-id={id}"),
                now,
            );
        }
        let outcome = self.evaluate(&id, &input.operation_hash)?;
        Ok((id, outcome))
    }

    /// FC-0029 §17 transition — the caller cancels a request. The
    /// store moves the request into `RequestState::Cancelled` and
    /// the manager cross-posts a [`EventKind::RequestCancelled`]
    /// audit event when an audit sink + context are wired.
    ///
    /// Idempotent by design: cancelling an already-terminal request
    /// returns [`StoreError`] and does not emit a duplicate event.
    pub fn cancel(&self, request_id: &RequestId) -> Result<(), ManagerError> {
        let now = (self.now)();
        self.store
            .set_state(request_id, RequestState::Cancelled, None, now)?;
        if let Some(ctx) = self.audit_state.get(request_id) {
            self.emit_audit(
                &ctx,
                EventKind::RequestCancelled,
                format!("request-id={request_id}"),
                now,
            );
            self.audit_state.forget(request_id);
        }
        self.policy_state.forget(request_id);
        // FC-0029 §59 — hand the elapsed wait to the observer.
        self.observe_terminal_duration(request_id, now);
        // FC-0029 §63 wake registry — a request that moves out
        // of Waiting is one every live subscriber wants to hear
        // about immediately.
        self.notify_wake(request_id);
        Ok(())
    }

    /// FC-0029 §17 transition — the request's deadline has passed.
    /// The store moves the request into `RequestState::Expired`
    /// and the manager cross-posts a
    /// [`EventKind::RequestExpired`] audit event when wired.
    ///
    /// A future async manager (Phase 2+) will schedule this off
    /// [`AuthorizationRequest.deadline`]; the current MVP exposes
    /// it as a caller-driven poke so operators can drive expiry
    /// from an external timer without waiting for that phase.
    pub fn expire(&self, request_id: &RequestId) -> Result<(), ManagerError> {
        let now = (self.now)();
        self.store
            .set_state(request_id, RequestState::Expired, None, now)?;
        if let Some(ctx) = self.audit_state.get(request_id) {
            self.emit_audit(
                &ctx,
                EventKind::RequestExpired,
                format!("request-id={request_id}"),
                now,
            );
            self.audit_state.forget(request_id);
        }
        self.policy_state.forget(request_id);
        // FC-0029 §59 — Expired is terminal; observe the wait.
        self.observe_terminal_duration(request_id, now);
        // FC-0029 §63 wake registry — Expired is terminal.
        self.notify_wake(request_id);
        Ok(())
    }

    /// Read the current snapshot for `request_id`. Thin passthrough
    /// to the store — kept on the manager so callers do not need a
    /// store handle.
    pub fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, ManagerError> {
        Ok(self.store.get(request_id)?)
    }

    /// Manually submit a satisfied value for a specific requirement
    /// and reevaluate. Used by the acceptance test to model the
    /// "resolver satisfies out-of-band" path; the resolver itself
    /// calls this in production when a Pending resolution
    /// completes.
    pub fn submit_fact(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        resolver_kind: &str,
    ) -> Result<AuthorizationOutcome, ManagerError> {
        let now = (self.now)();
        let provenance = Provenance {
            resolver_kind: resolver_kind.to_owned(),
            authenticated_principal: None,
            at: now,
            // FC-0029 §26 — the MVP submit_fact entry does not
            // stamp a response-id today; resolvers that need
            // idempotent redelivery will thread one through
            // once the resolver-side API gains a delivery-id
            // slot (Phase 2 §26 follow-up).
            response_id: None,
        };
        self.store
            .submit_value(request_id, requirement_id, value, provenance, now)?;
        if let Some(ctx) = self.audit_state.get(request_id) {
            self.emit_audit(
                &ctx,
                EventKind::RequirementSatisfied,
                format!(
                    "request-id={request_id} requirement-id={requirement_id} resolver={resolver_kind}"
                ),
                now,
            );
            // FC-0029 §58 `reevaluation-started` — distinguishes
            // the fresh evaluation from the initial one so audit
            // consumers can correlate a state-flip with its
            // triggering fact.
            self.emit_audit(
                &ctx,
                EventKind::ReevaluationStarted,
                format!("request-id={request_id}"),
                now,
            );
        }
        // Look up the operation_hash from the snapshot — the manager
        // does not carry per-request state, only what the store
        // persists.
        let snapshot = self.store.get(request_id)?;
        self.evaluate(request_id, &snapshot.operation_hash)
    }

    /// Internal: dispatch requirements to resolvers, apply
    /// synchronous Success results, and transition the request
    /// terminal-ward when possible.
    fn evaluate(
        &self,
        request_id: &RequestId,
        operation_hash: &OperationHash,
    ) -> Result<AuthorizationOutcome, ManagerError> {
        let now = (self.now)();
        let snapshot = self.store.get(request_id)?;

        // Dispatch unresolved requirements to their resolvers.
        // Failed resolvers short-circuit to a definitive Deny;
        // Success resolvers apply their value into the store.
        // Pending resolvers leave the requirement unsatisfied.
        for req in &snapshot.requirements {
            if req.satisfied.is_some() {
                continue;
            }
            let resolver = self.resolvers.get(&req.resolver_kind).map_err(|e| {
                // A missing resolver kind is a configuration bug,
                // not a waitable condition — surface it as a
                // definitive Deny (FC-0029 §35).
                ManagerError::MissingResolver(e)
            })?;
            match resolver.resolve(request_id, req) {
                ResolutionStatus::Success(value) => {
                    let provenance = Provenance {
                        resolver_kind: req.resolver_kind.clone(),
                        authenticated_principal: None,
                        at: now,
                        // §26 stub — see the submit_fact site above.
                        response_id: None,
                    };
                    self.store
                        .submit_value(request_id, &req.id, value, provenance, now)?;
                    if let Some(ctx) = self.audit_state.get(request_id) {
                        self.emit_audit(
                            &ctx,
                            EventKind::RequirementSatisfied,
                            format!(
                                "request-id={} requirement-id={} resolver={}",
                                request_id, req.id, req.resolver_kind
                            ),
                            now,
                        );
                    }
                }
                ResolutionStatus::Pending => {
                    // Leave the requirement unsatisfied; the
                    // manager will wait for
                    // `AuthorizationRequestManager::submit_fact`.
                }
                ResolutionStatus::Failed { reason } => {
                    let denial = Denial {
                        code: "fc.authz.resolver-failed".into(),
                        message: format!(
                            "resolver {} refused requirement {}: {}",
                            req.resolver_kind, req.id, reason
                        ),
                    };
                    let denial_code = denial.code.clone();
                    self.store.set_state(
                        request_id,
                        RequestState::Denied,
                        Some(AuthorizationOutcome::Denied(denial.clone())),
                        now,
                    )?;
                    if let Some(ctx) = self.audit_state.get(request_id) {
                        self.emit_audit(
                            &ctx,
                            EventKind::DecisionDenied,
                            format!("request-id={request_id} code={denial_code}"),
                            now,
                        );
                        self.audit_state.forget(request_id);
                    }
                    self.policy_state.forget(request_id);
                    // FC-0029 §59 — Denied is terminal; observe.
                    self.observe_terminal_duration(request_id, now);
                    // FC-0029 §63 wake registry — Denied is terminal.
                    self.notify_wake(request_id);
                    return Ok(AuthorizationOutcome::Denied(denial));
                }
            }
        }

        // Re-read: the loop above may have mutated satisfaction
        // state via submit_value. `all_satisfied` decides the
        // transition.
        let snapshot = self.store.get(request_id)?;
        let all_satisfied = snapshot.requirements.iter().all(|r| r.satisfied.is_some());
        if all_satisfied {
            // Phase 3 capability derivation. When the caller passed
            // a `CapabilityPolicy` on `AuthorizeInput`, mint a
            // hash-bound envelope through `fc-authz-cap` — the
            // resulting `CapabilityReference` carries
            // `operation_hash`, `policy_version`, `scope`,
            // `use_count`, and `expires_at`, and can be verified at
            // invocation time via `fc_authz_cap::verify_binding`.
            //
            // Without a policy the manager falls back to the
            // pre-Phase-3 stub (`cap-<request-id>`, policy_version
            // = 0, one-shot scope + use, no expiry) so existing
            // callers see no shape change.
            let cap_id = format!("cap-{}", snapshot.id);
            let cap = match self.policy_state.get(request_id) {
                Some(policy) => {
                    let binding = RequestBinding {
                        request_id: snapshot.id.clone(),
                        operation_hash: operation_hash.clone(),
                        policy_version: policy.policy_version,
                    };
                    fc_authz_cap::issue_from_binding(
                        &binding,
                        cap_id,
                        policy.scope,
                        policy.expires_at,
                        policy.use_count,
                    )
                }
                None => CapabilityReference {
                    id: cap_id,
                    operation_hash: operation_hash.clone(),
                    ..Default::default()
                },
            };
            let outcome = AuthorizationOutcome::Allowed(cap.clone());
            self.store
                .set_state(request_id, RequestState::Allowed, Some(outcome.clone()), now)?;
            if let Some(ctx) = self.audit_state.get(request_id) {
                // FC-0029 §58 pair: `capability-issued` (the
                // envelope was minted) immediately followed by
                // `decision-allowed` (the request is now in the
                // Allowed terminal state). Split so a future
                // Phase 5 policy that defers issuance can emit
                // one without the other.
                self.emit_audit(
                    &ctx,
                    EventKind::CapabilityIssued,
                    format!(
                        "request-id={request_id} cap-id={} policy-version={}",
                        cap.id, cap.policy_version
                    ),
                    now,
                );
                self.emit_audit(
                    &ctx,
                    EventKind::DecisionAllowed,
                    format!(
                        "request-id={request_id} cap-id={} policy-version={}",
                        cap.id, cap.policy_version
                    ),
                    now,
                );
                self.audit_state.forget(request_id);
            }
            self.policy_state.forget(request_id);
            // FC-0029 §59 — Allowed is terminal; observe.
            self.observe_terminal_duration(request_id, now);
            // FC-0029 §63 wake registry — Allowed is terminal.
            self.notify_wake(request_id);
            Ok(outcome)
        } else {
            Ok(AuthorizationOutcome::Waiting(WaitingState {
                request_id: snapshot.id.clone(),
                requirements: snapshot.requirements.clone(),
            }))
        }
    }

    /// FC-0029 §23/§24 — append a fresh [`Requirement`] to an
    /// in-flight (still-`Waiting`) authorization request. The store
    /// records the addition and its journal grows a
    /// [`fc_authz_request::AuthorizationEventKind::RequirementAdded`]
    /// entry; when an audit sink + context are wired the manager
    /// cross-posts a [`EventKind::RequirementAdded`] event too.
    ///
    /// This is a Wait-hold — a manually-added requirement extends
    /// the pending set but does NOT trigger reevaluation.
    pub fn add_requirement(
        &self,
        request_id: &RequestId,
        requirement: Requirement,
    ) -> Result<(), ManagerError> {
        let now = (self.now)();
        let requirement_id = requirement.id.clone();
        self.store.add_requirement(request_id, requirement, now)?;
        if let Some(ctx) = self.audit_state.get(request_id) {
            self.emit_audit(
                &ctx,
                EventKind::RequirementAdded,
                format!("request-id={request_id} requirement-id={requirement_id}"),
                now,
            );
        }
        Ok(())
    }

    /// Test-oriented accessor: the store handle behind this manager.
    /// Lets a caller (e.g. the restart test) serialise the store
    /// directly without a bespoke persistence hook.
    pub fn store(&self) -> Arc<dyn AuthorizationStore> {
        Arc::clone(&self.store)
    }

    /// Optional FC-0010 audit sink handle. Returns `None` when the
    /// manager was constructed without
    /// [`AuthorizationRequestManager::with_audit_sink`].
    pub fn audit_sink(&self) -> Option<Arc<dyn AuditSink>> {
        self.audit_sink.clone()
    }

    /// Accessor for the per-request [`AuditContext`] captured on
    /// [`AuthorizationRequestManager::authorize`].
    pub fn audit_context(&self, request_id: &RequestId) -> Option<AuditContext> {
        self.audit_state.get(request_id)
    }
}

/// The caller's authorization request. Grows additively — Phase 1+
/// will add `delegation_chain`, `principal`, `policy_version_pin`,
/// etc. MVP is the two-field minimum the acceptance test needs.
#[derive(Clone, Debug)]
pub struct AuthorizeInput {
    /// The operation being authorized. Bound to any derived
    /// capability per FC-0029 §30.
    pub operation_hash: OperationHash,
    /// Requirements the policy determined must be satisfied. In
    /// production these come from a `verify` component's `Wait`
    /// output; the MVP acceptance test supplies them directly.
    pub requirements: Vec<Requirement>,
    /// Optional FC-0029 §58 → FC-0010 audit bridge context. When
    /// present, and the manager was built with
    /// [`AuthorizationRequestManager::with_audit_sink`], the manager
    /// cross-posts lifecycle events into the configured sink using
    /// this context for `cookie_id`, `interface`, and `instance`. A
    /// present context on a manager without a sink is a no-op; a
    /// sink without a context is a no-op. Both must be wired for
    /// events to flow.
    #[allow(clippy::missing_docs_in_private_items)]
    pub audit_context: Option<AuditContext>,
    /// Optional FC-0029 Phase 3 capability-issuance policy. When
    /// present, a successful terminal transition mints a hash-bound
    /// [`CapabilityReference`] carrying `policy_version`, `scope`,
    /// `use_count`, and `expires_at` — the shape
    /// `fc_authz_cap::verify_binding` gates at invocation time.
    /// When absent, the manager falls back to the pre-Phase-3 stub
    /// (`Scope::OneShot`, `UseCount::OneShot`, `policy_version =
    /// 0`, no expiry) so pre-existing callers see no behavioural
    /// change.
    #[allow(clippy::missing_docs_in_private_items)]
    pub capability_policy: Option<CapabilityPolicy>,
}

/// Errors the manager surfaces. Wraps the store + registry errors
/// so callers can pattern-match without three imports.
#[derive(Debug, Error)]
pub enum ManagerError {
    /// A store operation failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A requirement referenced a resolver kind not in the manager's
    /// registry. Treated as a runtime-configuration bug (not a
    /// waitable condition) per FC-0029 §35.
    #[error("policy asked for a resolver kind the runtime does not serve: {0}")]
    MissingResolver(RegistryError),
}

// Sanity check: ManagerError implements PartialEq where feasible.
// StoreError is PartialEq; RegistryError is PartialEq; we can add
// this manually when a test needs it — the acceptance test compares
// via `matches!` for now.
