//! [`CapabilityAuthority`] — the crate's main handle. Wire it once at
//! bootstrap, share the resulting `Arc` through
//! [`crate::install`] / [`crate::install_projections`].
//!
//! Extracted from `authority.rs` — see the parent module doc for the
//! `check(...)` semantics and the sibling `decision` / `index` /
//! `helpers` / `definitions` modules for the auxiliary types.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditSink, Outcome};
use wasmos_capability::CapabilityId;
use wasmos_metrics::{DenialCounter, DenialKey, NullDenialCounter};
use wasmos_sql_types::procedures::ProcedureDefinition;

use crate::grant::Constraint;
use crate::principal::{Principal, PrincipalKind};
use crate::store::{GrantStore, StoreError};

use super::helpers::{default_null_audit_sink, display_principal, principal_kind_str};
use super::{
    build_definitions, constraints_satisfy, network_grant_matches, AuthorityError,
    BOOTSTRAP_SERVICE_ID, CAP_AUTHORITY_PREFIX, CAP_NETWORK_CONNECT, CAP_NETWORK_RECV,
    CAP_NETWORK_SEND, Clock, Decision, GenesisPolicy, GrantIndex, SweepReport, SystemClock,
};

/// The authority handle. Wrap in `Arc` before handing to
/// [`crate::install`] / `SqlService::register_procedure_provider`.
pub struct CapabilityAuthority {
    store: Arc<dyn GrantStore>,
    clock: Arc<dyn Clock>,
    /// ADR-0016 audit sink. Every grant / revoke / sweep mutation
    /// emits an [`AuditEvent`] against this handle. Fail-closed per
    /// ADR-0016 §Load-bearing invariants — a real backend that cannot
    /// commit MUST panic and this crate does NOT catch that panic;
    /// see the emission-site notes in [`crate::procedures`].
    audit: Arc<dyn AuditSink>,
    /// ADR-0016 companion — aggregate denial counter bumped on every
    /// [`Decision::Deny`] `check(...)` returns. The audit sink above
    /// does NOT emit per `check` (that's a caller-side concern per the
    /// ADR-0016 decision); this counter is the ops-side complement so
    /// operator dashboards see the deny rate keyed by
    /// `(tenant, capability, principal_kind)`. Fail-open per the
    /// metrics contract — a dropped bump does not fail the check.
    /// Defaults to [`NullDenialCounter`]; runtime bootstrap supplies
    /// the shared [`wasmos_metrics::InMemoryDenialCounter`] via
    /// [`Self::with_metrics`].
    metrics: Arc<dyn DenialCounter>,
    /// Runtime-owned tenant string stamped onto every metric bump.
    /// Matches the value the audit stream-id derivation uses so a
    /// dashboard filtered by `tenant = ?` returns the same identity
    /// audit rows carry.
    tenant: String,
    pub(crate) index: Mutex<GrantIndex>,
    pub(crate) definitions: Vec<ProcedureDefinition>,
    /// ADR-0014 §S4 — in-memory registry of `auth:<uuid>` workflows
    /// minted by the workflow-class CALLs (today: `bulk-grant`;
    /// future: whatever workflow-class ops land next). Read side is
    /// exposed via [`crate::AuthorityWorkflowProvider`], which the
    /// bootstrap installs on the workflow substrate; write side is
    /// per-CALL state-machine transitions in [`crate::procedures`].
    /// `Arc` so the read-side wrapper shares state with the write-
    /// side procedure handler without needing a locked reference
    /// through the authority.
    pub(crate) workflow_state: Arc<crate::workflow_provider::WorkflowState>,
}

impl std::fmt::Debug for CapabilityAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapabilityAuthority")
            .field("store", &"<dyn GrantStore>")
            .field("clock", &"<dyn Clock>")
            .field("audit", &"<dyn AuditSink>")
            .field("metrics", &"<dyn DenialCounter>")
            .field("tenant", &self.tenant)
            .field("definitions_len", &self.definitions.len())
            .finish()
    }
}

impl CapabilityAuthority {
    /// Open the authority against `store`, applying `genesis`, using
    /// [`SystemClock`] as the reference clock.
    ///
    /// Genesis grants are inserted with a soft-conflict rule: if
    /// the store already carries a row with the same `grant_id`
    /// (re-open of a durable store) the pre-existing row wins and
    /// the seed is skipped. This keeps `open()` idempotent across
    /// restarts of a file-backed store.
    ///
    /// # Errors
    ///
    /// Wraps [`StoreError`]s from genesis replay / initial index
    /// sweep.
    pub fn open(
        store: Arc<dyn GrantStore>,
        genesis: GenesisPolicy,
    ) -> Result<Self, AuthorityError> {
        Self::open_with_clock_and_audit(
            store,
            genesis,
            Arc::new(SystemClock),
            default_null_audit_sink(),
        )
    }

    /// Same as [`Self::open`] but takes an explicit [`Clock`]. Tests
    /// inject a controllable clock through this constructor to
    /// exercise the expiry-filter branch of [`Self::check`] without
    /// depending on wall-clock time. Production callers should stick
    /// with [`Self::open`] + [`SystemClock`].
    ///
    /// # Errors
    ///
    /// Wraps [`StoreError`]s from genesis replay / initial index
    /// sweep.
    pub fn open_with_clock(
        store: Arc<dyn GrantStore>,
        genesis: GenesisPolicy,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AuthorityError> {
        Self::open_with_clock_and_audit(store, genesis, clock, default_null_audit_sink())
    }

    /// Same as [`Self::open`] but takes an explicit [`AuditSink`] —
    /// bootstrap wiring passes the runtime-installed sink through here
    /// so grant / revoke / sweep mutations emit against the real
    /// backend (secure-log) instead of the [`NullAuditSink`] default.
    ///
    /// Prefer this over [`Self::open`] in any callsite that has an
    /// audit sink handy (i.e. the runtime bootstrap once ADR-0016
    /// wiring lands). Tests that want to observe emitted events use
    /// [`Self::open_with_clock_and_audit`] with a mock sink.
    ///
    /// # Errors
    ///
    /// Wraps [`StoreError`]s from genesis replay / initial index
    /// sweep.
    pub fn open_with_audit(
        store: Arc<dyn GrantStore>,
        genesis: GenesisPolicy,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, AuthorityError> {
        Self::open_with_clock_and_audit(store, genesis, Arc::new(SystemClock), audit)
    }

    /// Full-fidelity constructor — takes both an explicit [`Clock`]
    /// and an explicit [`AuditSink`]. The other three constructors
    /// funnel through this one; tests that want to observe emitted
    /// audit events *and* pin the clock (e.g. sweep-expired coverage)
    /// call this directly.
    ///
    /// # Errors
    ///
    /// Wraps [`StoreError`]s from genesis replay / initial index
    /// sweep.
    pub fn open_with_clock_and_audit(
        store: Arc<dyn GrantStore>,
        genesis: GenesisPolicy,
        clock: Arc<dyn Clock>,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, AuthorityError> {
        // Apply genesis first so the seeded rows land in the store
        // before the index sweep picks them up.
        if let GenesisPolicy::Config(grants) = genesis {
            for g in grants {
                match store.put(&g) {
                    Ok(()) => {}
                    Err(StoreError::IdConflict(_)) => {
                        // idempotent re-open — the durable store
                        // already carries this row.
                    }
                    Err(other) => return Err(AuthorityError::Genesis(other)),
                }
            }
        }
        // Hydrate the in-memory index from whatever the store now
        // holds (genesis rows + any pre-existing rows). The `insert`
        // helper populates both `by_id` and the S3 `by_pk` secondary
        // map in one pass.
        let mut index = GrantIndex::default();
        let rows = store
            .list(crate::store::GrantFilter::any())
            .map_err(AuthorityError::Bootstrap)?;
        for g in rows {
            index.insert(g);
        }
        let definitions = build_definitions();
        Ok(Self {
            store,
            clock,
            audit,
            // Metrics default to no-op — runtime bootstrap replaces
            // via [`Self::with_metrics`] before wrapping in Arc. See
            // that method's docs for the pairing rationale.
            metrics: Arc::new(NullDenialCounter::new()),
            tenant: String::new(),
            index: Mutex::new(index),
            definitions,
            workflow_state: Arc::new(
                crate::workflow_provider::WorkflowState::new(),
            ),
        })
    }

    /// Handle to the in-memory workflow registry
    /// [`crate::procedures`]'s workflow-class CALL handlers write
    /// into. Bootstrap uses this to build a
    /// [`crate::AuthorityWorkflowProvider`] sharing the same
    /// `Arc<WorkflowState>` so the substrate's read surface + the
    /// procedure surface's write side observe the same map.
    #[must_use]
    pub fn workflow_state(&self) -> &Arc<crate::workflow_provider::WorkflowState> {
        &self.workflow_state
    }

    /// Wire an aggregate denial counter + the runtime-owned tenant
    /// string into this authority. Bumps every [`Decision::Deny`]
    /// `check(...)` returns with a key of
    /// `(kind = "wasmos.capabilities.check.denied", tenant,
    /// capability, subject_kind = principal.kind)`. Without this
    /// call the authority bumps a [`NullDenialCounter`] (test/pre-
    /// provision shape).
    ///
    /// Consume + return `Self` so bootstrap can chain the setter into
    /// the `Arc::new` step:
    ///
    /// ```ignore
    /// let auth = Arc::new(
    ///     CapabilityAuthority::open(store, GenesisPolicy::None)?
    ///         .with_metrics(metrics_counter, "acme-prod"),
    /// );
    /// ```
    #[must_use]
    pub fn with_metrics(
        mut self,
        metrics: Arc<dyn DenialCounter>,
        tenant: impl Into<String>,
    ) -> Self {
        self.metrics = metrics;
        self.tenant = tenant.into();
        self
    }

    /// Handle to the backing store — exposed so the [`crate::provider`]
    /// module can persist mutations without a second `Arc` clone.
    pub(crate) fn store(&self) -> &Arc<dyn GrantStore> {
        &self.store
    }

    /// Handle to the reference clock — exposed so the
    /// [`crate::procedures`] module can time-stamp grants /
    /// revocations against the same time source [`Self::check`]
    /// filters expiries against. Keeps a test clock consistent end
    /// to end: the `grant` CALL's `granted_at` / `expires_at` and
    /// the `check` CALL's expiry filter both read the same clock.
    pub(crate) fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// Handle to the audit sink — exposed so [`crate::procedures`]
    /// can emit at grant / revoke boundaries against the same sink
    /// this handle's [`Self::sweep_expired`] uses. Fail-closed per
    /// ADR-0016: consumers MUST NOT wrap `record` in a `catch_unwind`
    /// or a swallowing log; a failed audit is a failed authorization
    /// operation.
    pub(crate) fn audit(&self) -> &Arc<dyn AuditSink> {
        &self.audit
    }

    /// Bootstrap-paradox seed — is `(principal, capability)` one of
    /// the well-known genesis pairs the authority blanket-permits?
    ///
    /// Returns `true` when both hold:
    ///
    /// - `principal` is [`PrincipalKind::Boot`] OR
    ///   [`PrincipalKind::Service`]`("wasmos-runtime")`.
    /// - `capability` sits under [`CAP_AUTHORITY_PREFIX`] (the
    ///   authority's own admin / read / any future sub-capability).
    ///
    /// See the doc-comment on [`Self::check`] for the "why" — the
    /// short version is: without this seed, `grant(...)` itself
    /// needs a grant, so genesis replay under enforce=true can never
    /// bootstrap.
    #[must_use]
    pub fn is_bootstrap_paradox(
        &self,
        principal: &Principal,
        capability: &CapabilityId,
    ) -> bool {
        let principal_ok = match principal.kind {
            PrincipalKind::Boot => true,
            PrincipalKind::Service => principal.id == BOOTSTRAP_SERVICE_ID,
            _ => false,
        };
        principal_ok
            && capability.as_str().starts_with(CAP_AUTHORITY_PREFIX)
    }

    /// Real capability check — Slice S3.
    ///
    /// Walks the secondary index (`by_pk[(principal, capability)]`)
    /// and returns [`Decision::Permit`] on the first grant that
    /// survives all three filters (revocation, expiry, constraint
    /// satisfaction), otherwise [`Decision::Deny`] with a
    /// operator-facing reason string.
    ///
    /// The signature is the shape S7's central check will call
    /// against: `(principal, capability, constraints)`. The `Deny`
    /// reason is deliberately not part of the S7 contract (that call
    /// coerces to bool) — it exists so the CALL surface can INFO-log
    /// *why* a check came back false.
    ///
    /// # Bootstrap-paradox seed
    ///
    /// Before the index lookup runs, [`Self::is_bootstrap_paradox`]
    /// short-circuits the check for the well-known genesis pairs
    /// (`Boot` / `Service("wasmos-runtime")` × `wasmos:capability-
    /// authority/*`). This resolves the chicken-and-egg problem
    /// that `grant()` itself gates on
    /// `wasmos:capability-authority/admin`: without the seed, genesis
    /// replay under enforce=true would need a pre-existing grant to
    /// even record the first grant. The seed is narrow — it does not
    /// help arbitrary users, and it does not authorise any capability
    /// outside the authority's own namespace — so a mis-typed
    /// principal or capability still fails closed. Constraints on
    /// the request are ignored on the seeded path: `wasmos-runtime`
    /// is a trusted root, not a policy target.
    pub fn check(
        &self,
        principal: &Principal,
        capability: &CapabilityId,
        constraints: &[Constraint],
    ) -> Decision {
        let decision = self.check_inner(principal, capability, constraints);
        // ADR-0016 companion — bump on every Deny path (poisoned
        // index, no matching grant, all-revoked, all-expired,
        // constraint miss, mixed). One bump per denied check keeps
        // dashboards proportional to the deny rate. Bootstrap-paradox
        // and matched-grant paths return Permit and are not counted.
        // Fail-open per the metrics contract.
        if matches!(decision, Decision::Deny(_)) {
            self.metrics.bump(DenialKey {
                kind: "wasmos.capabilities.check.denied".to_string(),
                tenant: self.tenant.clone(),
                capability: capability.as_str().to_string(),
                subject_kind: Some(principal_kind_str(&principal.kind).to_string()),
            });
        }
        decision
    }

    /// Actual `check` body — split out so the [`Self::check`] wrapper
    /// can post-process the [`Decision`] (bump the aggregate denial
    /// counter on the Deny path) without duplicating the pattern-
    /// match across every return arm. Body-side behaviour is
    /// unchanged from the pre-metrics landing; move logic here rather
    /// than at each `return` site so a future decision shape (e.g. a
    /// PermitWithConstraint) still routes through one place.
    fn check_inner(
        &self,
        principal: &Principal,
        capability: &CapabilityId,
        constraints: &[Constraint],
    ) -> Decision {
        // Bootstrap-paradox seed — see doc-comment. Runs BEFORE the
        // index lock so a poisoned index does not block genesis.
        // `grant_id` is None: the runtime authority itself is not
        // authorised by a store-backed grant, so fabricating a UUID
        // here would break the "grant id names a store row"
        // invariant ADR-0018 consumers rely on.
        if self.is_bootstrap_paradox(principal, capability) {
            return Decision::Permit { grant_id: None };
        }
        let index = match self.index.lock() {
            Ok(g) => g,
            // Mirror the `procedures::poisoned` posture: a poisoned
            // index means a prior mutator panicked, so we refuse to
            // vend a decision from possibly-partial state.
            Err(_) => {
                return Decision::Deny(
                    "capability-authority: index mutex poisoned".into(),
                );
            }
        };

        let ids = index.ids_for(principal, capability);
        if ids.is_empty() {
            return Decision::Deny(format!(
                "no grants for principal {} on capability {}",
                display_principal(principal),
                capability
            ));
        }

        let now = self.clock.now_unix();
        // Track why each candidate lost so a fully-filtered-out set
        // can report the dominant reason. Cheap counters keep the
        // hot path allocation-free.
        let mut total = 0usize;
        let mut revoked = 0usize;
        let mut expired = 0usize;
        let mut constraint_miss = 0usize;
        for id in ids {
            let Some(grant) = index.by_id.get(id) else {
                // `by_pk` referenced an id `by_id` doesn't carry —
                // should be impossible; treat as "no candidate".
                continue;
            };
            total += 1;
            if grant.revoked_at.is_some() {
                revoked += 1;
                continue;
            }
            if let Some(exp) = grant.expires_at {
                if exp <= now {
                    expired += 1;
                    continue;
                }
            }
            if !constraints_satisfy(constraints, &grant.constraints) {
                constraint_miss += 1;
                continue;
            }
            // Return the id of the grant that satisfied the check
            // so ADR-0018 consumers can stamp `capability-id` on
            // downstream audit records (see [`Decision::grant_id`]).
            return Decision::Permit {
                grant_id: Some(grant.grant_id),
            };
        }

        // Pick the dominant reason so the operator sees the *most
        // informative* explanation rather than a generic "no match".
        // Order: all revoked > all expired > constraint miss > mixed.
        let reason = if total > 0 && revoked == total {
            "all grants revoked".to_string()
        } else if total > 0 && expired == total {
            "all grants expired".to_string()
        } else if constraint_miss > 0 && expired == 0 && revoked == 0 {
            "no grants satisfy constraints".to_string()
        } else {
            format!(
                "no grants satisfy request (candidates={total}, revoked={revoked}, expired={expired}, constraint-miss={constraint_miss})"
            )
        };
        Decision::Deny(reason)
    }

    /// Snapshot of the total grant count (live + soft-revoked).
    /// Test-facing accessor; production consumers read the
    /// projection instead (Slice S4).
    #[must_use]
    pub fn grant_count(&self) -> usize {
        self.index
            .lock()
            .map(|i| i.by_id.len())
            .unwrap_or_default()
    }

    /// TTL sweep — Slice S8.
    ///
    /// Reads `now` once from [`Self::clock`], enumerates the store's
    /// expired-but-live grants via [`GrantStore::list_expired`], and
    /// for each id soft-revokes through the same [`GrantStore::delete`]
    /// path that `wasmos.capabilities.revoke` uses. Also updates the
    /// in-memory [`GrantIndex`] so [`Self::check`] stops permitting
    /// the swept grant on the very next call.
    ///
    /// # Soft-delete vs hard-delete
    ///
    /// The sweep soft-deletes (stamps `revoked_at`) rather than
    /// physically removing the row — keeps the audit trail intact,
    /// matches revoke's SQL surface, and makes the swept grant
    /// visible in the `wasmos.grants` projection with a `revoked_at`
    /// column an operator can pivot on. ADR-0011 §Consequences names
    /// the sweep as the mechanism that "prunes expired rows and
    /// emits `audit.capability_expired`" — pruning here means
    /// pruning from the live-check path, not physical row removal.
    /// The store's grow-only footprint is bounded by the total
    /// number of grants ever issued (administrative, not
    /// per-request); when a hard-delete pass becomes desirable it
    /// lands as a separate maintenance CALL, not a change to this
    /// method's soft-delete contract.
    ///
    /// # Concurrency
    ///
    /// The pass is not transactional — each `delete()` + index
    /// stamp is independent. A concurrent `grant()` that races is
    /// harmless (a fresh grant's `expires_at` cannot already be in
    /// the past). A concurrent `revoke()` on the same id is also
    /// harmless because both writers stamp `revoked_at` to a
    /// wall-clock nanosecond; whichever wins produces a
    /// non-null `revoked_at` and subsequent `check()` calls deny.
    ///
    /// # Errors
    ///
    /// [`AuthorityError::Sweep`] wraps any store failure surfacing
    /// from `list_expired` or the per-id `delete`; a poisoned index
    /// mutex surfaces as [`AuthorityError::SweepPoisoned`].
    pub fn sweep_expired(&self) -> Result<SweepReport, AuthorityError> {
        let at_unix = self.clock.now_unix();
        // One event per pass (not per swept grant): the sweep runs on
        // a schedule with potentially thousands of expired rows to
        // action per invocation; per-grant emission would swamp the
        // secure-log with rows an operator cannot practically browse.
        // Individual grant lifecycle is already covered by the
        // `grant.create` event a grant carries + its `expires_at`
        // field (the sweep is the mechanical extension of check-time
        // expiry, not a fresh policy decision).
        let expired = match self.store.list_expired(at_unix) {
            Ok(v) => v,
            Err(e) => {
                let err_str = format!("{e:?}");
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.capabilities.grant.sweep",
                        "sweep-expired",
                        Outcome::Failure,
                    )
                    .with_subject("wasmos.capability-authority.sweep")
                    .with_field("swept-count", "0")
                    .with_field("now-ns", at_unix.to_string())
                    .with_field("error", err_str),
                );
                return Err(AuthorityError::Sweep(e));
            }
        };
        let mut swept: u32 = 0;
        for id in expired {
            // Soft-delete via the same code path revoke() uses.
            match self.store.delete(id, at_unix) {
                Ok(()) => {}
                Err(StoreError::NotFound(_)) => {
                    // Racing revoke() dropped it between list_expired
                    // and here — treat as already-swept (semantically
                    // equivalent: the grant is no longer live).
                    continue;
                }
                Err(other) => {
                    let err_str = format!("{other:?}");
                    self.audit.record(
                        AuditEvent::new(
                            "wasmos.capabilities.grant.sweep",
                            "sweep-expired",
                            Outcome::Failure,
                        )
                        .with_subject("wasmos.capability-authority.sweep")
                        .with_field("swept-count", swept.to_string())
                        .with_field("now-ns", at_unix.to_string())
                        .with_field("error", err_str),
                    );
                    return Err(AuthorityError::Sweep(other));
                }
            }
            // Mirror into the in-memory index so check() stops
            // permitting immediately (index is the fast path).
            let mut idx = match self.index.lock() {
                Ok(g) => g,
                Err(_) => {
                    self.audit.record(
                        AuditEvent::new(
                            "wasmos.capabilities.grant.sweep",
                            "sweep-expired",
                            Outcome::Failure,
                        )
                        .with_subject("wasmos.capability-authority.sweep")
                        .with_field("swept-count", swept.to_string())
                        .with_field("now-ns", at_unix.to_string())
                        .with_field("error", "index-mutex-poisoned"),
                    );
                    return Err(AuthorityError::SweepPoisoned);
                }
            };
            idx.revoke(id, at_unix);
            // Saturate at u32::MAX rather than panic on an unusually
            // large sweep — the counter is observational, not
            // load-bearing for the sweep's correctness.
            swept = swept.saturating_add(1);
        }
        self.audit.record(
            AuditEvent::new(
                "wasmos.capabilities.grant.sweep",
                "sweep-expired",
                Outcome::Success,
            )
            .with_subject("wasmos.capability-authority.sweep")
            .with_field("swept-count", swept.to_string())
            .with_field("now-ns", at_unix.to_string()),
        );
        Ok(SweepReport { swept, at_unix })
    }

    /// ADR-0025 §Consequences (Capability authority) + §Rollout S3 —
    /// check whether `principal` holds a grant on
    /// [`CAP_NETWORK_CONNECT`] whose
    /// [`NETWORK_CONNECT_IDENTITY_KEY`] pattern matches `peer` and
    /// whose [`NETWORK_CONNECT_PROTOCOL_KEY`] literal matches
    /// `protocol`. Returns [`Decision::Permit`] with the matched
    /// grant id on the first surviving grant; [`Decision::Deny`] with
    /// an operator-facing reason on any of the standard filter
    /// arms (missing grant / revoked / expired / non-matching
    /// pattern).
    ///
    /// # Not routed through [`Self::check`]
    ///
    /// The generic `check(...)` path uses byte-exact JSON equality on
    /// constraints (Slice-S3 semantics — see the module doc). ADR-0025
    /// grant scopes are inherently pattern-shaped
    /// (`wasmos:actor/*/cart`), so we short-circuit onto a
    /// specialised matcher here rather than growing the generic path
    /// with a wildcard mode that would change existing behaviour.
    ///
    /// # Bootstrap-paradox seed does not apply
    ///
    /// [`Self::is_bootstrap_paradox`] scopes its blanket-permit to
    /// [`CAP_AUTHORITY_PREFIX`]. `wasmos:host-network/connect` sits
    /// outside that prefix, so even the `wasmos-runtime` service
    /// principal must have an explicit grant. This is deliberate —
    /// the runtime's transport dials should not silently escalate.
    pub fn check_network_connect(
        &self,
        principal: &Principal,
        peer: &str,
        protocol: &str,
    ) -> Decision {
        self.check_network_op(CAP_NETWORK_CONNECT, "connect", principal, peer, protocol)
    }

    /// ADR-0025 §Consequences (S3 extension) — per-op grant check for
    /// `wasmos:host/network.connection.send`. Shares the pattern-glob
    /// matcher, filter arms, and deny-reason shape with
    /// [`Self::check_network_connect`]; the only axis that differs is
    /// the capability id ([`CAP_NETWORK_SEND`]).
    ///
    /// Callers should short-circuit repeated checks on the same
    /// connection resource — the host wiring in
    /// `wasmos-runtime::host_network` caches the decision per
    /// connection so a chatty exchange does not multiply authority
    /// round-trips into the hot path. See ADR-0025 §Consequences
    /// (S3 extension) for the mid-connection revocation semantics
    /// that fall out of that cache.
    pub fn check_network_send(
        &self,
        principal: &Principal,
        peer: &str,
        protocol: &str,
    ) -> Decision {
        self.check_network_op(CAP_NETWORK_SEND, "send", principal, peer, protocol)
    }

    /// ADR-0025 §Consequences (S3 extension) — per-op grant check for
    /// `wasmos:host/network.connection.recv`. See
    /// [`Self::check_network_send`] for the shape and caching
    /// contract; the two mirror each other over a distinct
    /// capability id ([`CAP_NETWORK_RECV`]).
    pub fn check_network_recv(
        &self,
        principal: &Principal,
        peer: &str,
        protocol: &str,
    ) -> Decision {
        self.check_network_op(CAP_NETWORK_RECV, "recv", principal, peer, protocol)
    }

    /// Shared inner walker used by
    /// [`Self::check_network_connect`] / `_send` / `_recv`. Keeps the
    /// deny-reason strings pointed at the op the caller asked about
    /// (`op_label` — `"connect"` / `"send"` / `"recv"`) so operator
    /// debugging still names the right verb.
    fn check_network_op(
        &self,
        cap: &str,
        op_label: &str,
        principal: &Principal,
        peer: &str,
        protocol: &str,
    ) -> Decision {
        let capability = match CapabilityId::new(cap) {
            Ok(c) => c,
            Err(_) => {
                // Unreachable in practice — the const is grammar-
                // compliant. Deny defensively rather than panic in a
                // hot path.
                return Decision::Deny(format!(
                    "network.{op_label}: internal capability id malformed"
                ));
            }
        };
        let index = match self.index.lock() {
            Ok(g) => g,
            Err(_) => {
                return Decision::Deny(
                    "capability-authority: index mutex poisoned".into(),
                );
            }
        };
        let ids = index.ids_for(principal, &capability);
        if ids.is_empty() {
            return Decision::Deny(format!(
                "no network.{op_label} grants for principal {p}",
                p = display_principal(principal)
            ));
        }
        let now = self.clock.now_unix();
        let mut total = 0usize;
        let mut revoked = 0usize;
        let mut expired = 0usize;
        let mut pattern_miss = 0usize;
        for id in ids {
            let Some(grant) = index.by_id.get(id) else {
                continue;
            };
            total += 1;
            if grant.revoked_at.is_some() {
                revoked += 1;
                continue;
            }
            if let Some(exp) = grant.expires_at {
                if exp <= now {
                    expired += 1;
                    continue;
                }
            }
            if !network_grant_matches(&grant.constraints, peer, protocol) {
                pattern_miss += 1;
                continue;
            }
            return Decision::Permit {
                grant_id: Some(grant.grant_id),
            };
        }
        let reason = if total > 0 && revoked == total {
            format!("all network.{op_label} grants revoked")
        } else if total > 0 && expired == total {
            format!("all network.{op_label} grants expired")
        } else {
            format!(
                "no network.{op_label} grant matches peer={peer} protocol={protocol} \
                 (candidates={total}, revoked={revoked}, expired={expired}, \
                 pattern-miss={pattern_miss})"
            )
        };
        Decision::Deny(reason)
    }
}
