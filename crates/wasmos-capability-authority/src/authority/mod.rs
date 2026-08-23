//! [`CapabilityAuthority`] — the crate's public handle.
//!
//! Owns:
//!
//! - An `Arc<dyn GrantStore>` for durable grant persistence.
//! - An `Arc<dyn Clock>` — the reference clock `check(...)` uses for
//!   expiry filtering. Defaults to [`SystemClock`] via
//!   [`CapabilityAuthority::open`]; tests inject a controllable clock
//!   via [`CapabilityAuthority::open_with_clock`].
//! - A `Mutex<GrantIndex>` — an in-memory mirror of live grants
//!   populated on `open()` (via genesis replay + a `list()` sweep of
//!   any pre-existing store rows) and kept in step by `grant` /
//!   `revoke` calls. The index carries a primary `by_id` map plus a
//!   secondary `by_pk` map keyed by `(principal, capability)` so
//!   `check(...)` is O(1) in the principal+capability lookup and
//!   O(matches) in constraint / expiry / revocation filtering.
//! - A precomputed `Vec<ProcedureDefinition>` — the four §17 CALLs
//!   under the `wasmos.capabilities` schema.
//!
//! # `check(...)` semantics — Slice S3
//!
//! Slice S3 promotes `check(...)` from the S1 always-`Permit` stub to
//! real grant matching. For a request `(principal, capability,
//! constraints)`:
//!
//! 1. The secondary index `by_pk[(principal, capability)]` supplies
//!    every grant id that could satisfy the request.
//! 2. Grants whose `revoked_at` is set are skipped.
//! 3. Grants whose `expires_at` is `<= clock.now_unix()` are skipped.
//! 4. Grants whose stored `constraints` do NOT satisfy every request
//!    constraint (exact `key + value` equality — see
//!    [`constraints_satisfy`]) are skipped.
//!
//! First surviving grant returns [`Decision::Permit`]; an empty
//! survivor set returns [`Decision::Deny`] with a reason string. Reason
//! strings are for operator debugging (INFO-logged at the CALL
//! surface), not for grammar parsing — the S7 central check is
//! contractually bool-only.
//!
//! Typed constraint matching + partial matching (subset / wildcard /
//! typed comparators) are Slice-12+ per ADR-0011 §Non-goals; S3 ships
//! exact `serde_json::Value` equality as the v1 shape.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_capability::CapabilityId;
use wasmos_metrics::{DenialCounter, DenialKey, NullDenialCounter};
use wasmos_sql_types::procedures::{
    ExecutionClass, ParameterDefinition, ProcedureDefinition, ReturnShape,
};

use crate::grant::{Constraint, Grant};
use crate::principal::{Principal, PrincipalKind};
use crate::store::{GrantStore, StoreError};

/// Schema every procedure this provider publishes lives under.
///
/// Fixed by ADR-0011 §The four procedures. Exposed as a constant so
/// tests can reference the canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.capabilities";

/// Central capability the mutating + list procedures gate on. Per
/// ADR-0012 grammar `<ns>:<subsystem>/<action>`; per ADR-0012
/// §Migration, the pre-grammar `wasmos.capability-authority` string
/// rewrites to this form.
pub const CAP_ADMIN: &str = "wasmos:capability-authority/admin";
/// Central capability the `check` procedure gates on (read-only
/// sibling — see ADR-0011 §The four procedures).
pub const CAP_READ: &str = "wasmos:capability-authority/read";

/// ADR-0012 namespace prefix for every `wasmos:capability-authority/*`
/// capability the bootstrap-paradox seed (see
/// [`CapabilityAuthority::check`]) blanket-permits for the
/// well-known genesis principals. Kept as a separate constant so a
/// future `wasmos:capability-authority/subscribe` or similar sub-cap
/// picks up the seed without editing the check path.
pub const CAP_AUTHORITY_PREFIX: &str = "wasmos:capability-authority/";

/// ADR-0025 §Consequences (Capability authority) — capability id
/// grants gate on when a component calls
/// `wasmos:host/network.connect(peer, protocol)`. Matches the
/// ADR-0012 `<namespace>:<subsystem>/<action>` grammar; the
/// constraint set on each grant carries the
/// [`NETWORK_CONNECT_IDENTITY_KEY`] pattern +
/// [`NETWORK_CONNECT_PROTOCOL_KEY`] that scope the grant. Consumers
/// call [`CapabilityAuthority::check_network_connect`] rather than
/// the generic [`CapabilityAuthority::check`] — the specialised path
/// handles the pattern glob and protocol wildcard the generic
/// exact-equality matcher deliberately does not.
pub const CAP_NETWORK_CONNECT: &str = "wasmos:host-network/connect";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.send` calls. Same constraint
/// shape as [`CAP_NETWORK_CONNECT`] (identity-pattern + protocol) so
/// grant authors write a familiar scope; the distinct capability id
/// lets operators grant "may open" without "may write". Consumers
/// call [`CapabilityAuthority::check_network_send`] rather than
/// [`CapabilityAuthority::check`] for the same pattern-matching
/// reasons documented on `check_network_connect`.
pub const CAP_NETWORK_SEND: &str = "wasmos:host-network/send";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.recv` calls. See
/// [`CAP_NETWORK_SEND`] for the shape rationale; separating send
/// from recv lets operators grant read-only or write-only halves of
/// a byte stream, matching the way the WIT surface splits the two.
pub const CAP_NETWORK_RECV: &str = "wasmos:host-network/recv";

/// Constraint key on a `network.connect` grant naming the ADR-0012
/// cap-string pattern the requested `peer` must match. Supports
/// segment-wise glob (`*` matches one `/`-delimited segment) and a
/// bare `*` wildcard that matches any identity — per ADR-0025
/// §Consequences (Capability authority) `wasmos:actor/*/cart`
/// example.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension). A well-formed
/// grant on any of the three capabilities carries this key.
pub const NETWORK_CONNECT_IDENTITY_KEY: &str = "identity-pattern";

/// Constraint key on a `network.connect` grant naming the
/// protocol label the request must match. Literal string OR the
/// bare wildcard `"*"` (matches any protocol) per ADR-0025 §Decision.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension).
pub const NETWORK_CONNECT_PROTOCOL_KEY: &str = "protocol";

/// Well-known service name for the wasmos-runtime process. The
/// bootstrap-paradox seed treats
/// [`PrincipalKind::Service`]`("wasmos-runtime")` as an admin over
/// the authority's own capabilities so genesis replay + enforce=true
/// can bootstrap (see [`CapabilityAuthority::check`]).
pub const BOOTSTRAP_SERVICE_ID: &str = "wasmos-runtime";

// ---------------------------------------------------------------------
// Decision + GenesisPolicy
// ---------------------------------------------------------------------

/// Answer returned by [`CapabilityAuthority::check`].
///
/// Slice S3 grew this from the S1 always-`Permit` stub into real
/// grant matching (see the module doc). The variants are the shape
/// S7's central check will pattern-match against.
///
/// # `Permit.grant_id`
///
/// The permit arm carries `grant_id: Option<Uuid>` — `Some(id)` when
/// the decision came from a real matched grant, `None` when the
/// bootstrap-paradox seed short-circuited (see
/// [`CapabilityAuthority::is_bootstrap_paradox`]). ADR-0018's
/// `capability-id` surface expects a stable identifier for the grant
/// that authorised the invocation; consumers thread this to
/// [`crate::host_invocation::mint_invocation_scope`] via
/// `decision.grant_id().map(|u| u.to_string())` so a scoped grant
/// stamps its own id on every downstream audit record. `None` on the
/// bootstrap path is honest: the runtime authority itself was not
/// authorized by a grant; fabricating one would break the "grant
/// id names a store row" invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The principal is permitted to invoke a procedure that
    /// requires the requested capability under the given
    /// constraints.
    ///
    /// `grant_id` carries the [`crate::grant::Grant::grant_id`] that
    /// satisfied the request when the permit came from a matched
    /// grant; `None` when the bootstrap-paradox seed short-circuited
    /// (see [`CapabilityAuthority::is_bootstrap_paradox`]). See the
    /// enum-level doc for the ADR-0018 threading contract.
    Permit {
        /// Grant that satisfied the check, or `None` for the
        /// bootstrap-paradox seed short-circuit. Consumers thread
        /// this to ADR-0018's `capability-id` surface via
        /// [`Decision::grant_id`].
        grant_id: Option<Uuid>,
    },
    /// The principal is not permitted. The reason string is for
    /// operator debugging (INFO-logged at the CALL surface); it is
    /// deliberately not a machine-parseable enum because the S7
    /// central check contract stays bool-only.
    Deny(String),
}

impl Decision {
    /// Extract the grant id that satisfied a [`Decision::Permit`],
    /// if any. Returns `None` on [`Decision::Deny`] and on the
    /// bootstrap-paradox permit (the runtime authority was not
    /// itself authorised by a grant).
    ///
    /// ADR-0018 consumers pass the returned id through as
    /// `capability_id` when minting an
    /// [`crate::host_invocation::InvocationScope`]:
    ///
    /// ```ignore
    /// let decision = authority.check(&principal, &capability, &[]);
    /// let scope = mint_invocation_scope(
    ///     component_id,
    ///     &tenant,
    ///     decision.grant_id().map(|u| u.to_string()),
    /// );
    /// ```
    #[must_use]
    pub fn grant_id(&self) -> Option<Uuid> {
        match self {
            Decision::Permit { grant_id } => *grant_id,
            Decision::Deny(_) => None,
        }
    }
}

/// Reference clock the authority uses for expiry filtering.
///
/// The whole reason S3 introduces a `Clock` trait is so tests can
/// inject a controllable time source when exercising expiry — see
/// [`CapabilityAuthority::open_with_clock`]. `now_unix` returns
/// wall-clock time in the same unit [`Grant::expires_at`] carries:
/// nanoseconds since the Unix epoch. Production callers use the
/// default [`SystemClock`] via [`CapabilityAuthority::open`].
pub trait Clock: Send + Sync {
    /// Current wall-clock time as nanoseconds since the Unix epoch.
    /// Same unit [`Grant::expires_at`] is stored in, so the check
    /// path can compare directly.
    fn now_unix(&self) -> u64;
}

/// Production [`Clock`] — reads `SystemTime::now()`.
///
/// Nanoseconds since the Unix epoch fit in a `u64` until ~year 2554;
/// the pathological arms (clock before epoch, overflow past 2554)
/// saturate at `0` and `u64::MAX` respectively so `check(...)` never
/// panics on a broken clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// How the authority acquires its very first grants.
///
/// ADR-0011 §Resolution names three variants; S1 ships the two that
/// require no external plumbing:
///
/// - [`GenesisPolicy::None`] — empty seed. Store starts blank; used
///   by tests that populate grants explicitly.
/// - [`GenesisPolicy::Config`] — hand-supplied grant vector. The
///   configuration-provider wiring (S5) supplies the vector at boot;
///   S1 exposes the variant so tests can exercise the replay path
///   without needing the config-provider infra.
///
/// The `Recovery` variant sketched by ADR-0011 is deferred to S5.
#[derive(Debug, Clone, Default)]
pub enum GenesisPolicy {
    /// No seed grants.
    #[default]
    None,
    /// Replay these grants at `open()` time.
    Config(Vec<Grant>),
}

// ---------------------------------------------------------------------
// Index + errors
// ---------------------------------------------------------------------

/// In-memory mirror of the live grant set. Keyed by `grant_id` for
/// O(1) `revoke` + `by_pk` for `check(...)`.
///
/// # `by_pk` shape
///
/// `HashMap<(Principal, CapabilityId), Vec<Uuid>>` — Slice-S3 fills
/// the "room for a secondary map" the S1 report flagged. The value
/// is a `Vec<Uuid>` (not a `HashSet`) because the grant-id list per
/// pair is small by construction (grants are administrative) and
/// insertion order is stable; `check(...)` iterates over the list and
/// dereferences each id through `by_id` to observe the *current*
/// `revoked_at` / `expires_at` / `constraints`.
///
/// Soft-revoked grants stay in `by_pk` on purpose — the primary
/// `by_id` mirror keeps them too (with `revoked_at` stamped), and the
/// `check(...)` filter drops them at read time. Removing them here
/// would require walking `by_pk` on every revoke to find the entry;
/// leaving them is O(1) at revoke time and cheap enough at check
/// time (grant sets per pair are administrative, not per-request).
#[derive(Debug, Default)]
pub(crate) struct GrantIndex {
    /// Every grant the store carries — live or soft-revoked. The
    /// `revoked_at` field on each `Grant` is the source of truth for
    /// liveness; `check(...)` filters on it.
    pub(crate) by_id: HashMap<Uuid, Grant>,
    /// Secondary map keyed by `(principal, capability)`. See the
    /// struct doc for why the value is `Vec<Uuid>` and why revoked
    /// ids stay in the list.
    pub(crate) by_pk: HashMap<(Principal, CapabilityId), Vec<Uuid>>,
}

impl GrantIndex {
    pub(crate) fn insert(&mut self, g: Grant) {
        let key = (g.principal.clone(), g.capability.clone());
        let id = g.grant_id;
        self.by_id.insert(id, g);
        let ids = self.by_pk.entry(key).or_default();
        // Guard against double-inserts on genesis / index-bootstrap
        // paths so `check(...)` never sees the same grant id twice.
        if !ids.contains(&id) {
            ids.push(id);
        }
    }

    /// Stamp `revoked_at` on the in-memory copy. If the grant is
    /// absent, no-ops (the store will error separately). The `by_pk`
    /// entry is left in place — see the struct doc.
    pub(crate) fn revoke(&mut self, id: Uuid, when: u64) {
        if let Some(g) = self.by_id.get_mut(&id) {
            g.revoked_at = Some(when);
        }
    }

    /// Every grant id currently associated with `(principal,
    /// capability)`, in insertion order. Returns an empty slice if
    /// the pair has never been granted. `check(...)` reads through
    /// this to enumerate candidates.
    pub(crate) fn ids_for(
        &self,
        principal: &Principal,
        capability: &CapabilityId,
    ) -> &[Uuid] {
        // HashMap::get keyed on a tuple requires an owned tuple —
        // clones here are cheap (Principal + CapabilityId are both
        // shallow structs over `String`) and confined to the S3
        // check path.
        let key = (principal.clone(), capability.clone());
        self.by_pk
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Errors [`CapabilityAuthority::open`] can raise.
#[derive(Debug, thiserror::Error)]
pub enum AuthorityError {
    /// The genesis policy referenced grants that could not be
    /// persisted (id conflict, codec, sqlite failure).
    #[error("genesis replay: {0}")]
    Genesis(StoreError),
    /// The store's initial `list()` sweep failed.
    #[error("index bootstrap: {0}")]
    Bootstrap(StoreError),
    /// The Slice-S8 [`CapabilityAuthority::sweep_expired`] pass ran
    /// into a store failure while enumerating candidates or
    /// soft-deleting a specific row. Ships as its own variant (not
    /// folded into `Bootstrap`) so callers can distinguish a startup
    /// index-hydration failure from a runtime sweep failure — the
    /// sweep is invoked repeatedly by operators / a future scheduler
    /// job, whereas `Bootstrap` is a one-shot at `open()` time.
    #[error("sweep expired: {0}")]
    Sweep(StoreError),
    /// The Slice-S8 sweep tried to touch the in-memory index while
    /// its `Mutex` was poisoned by a prior panicking mutator.
    /// Mirrors the `procedures::poisoned` posture: refuse to
    /// continue rather than observe partial state.
    #[error("sweep expired: in-memory index mutex poisoned")]
    SweepPoisoned,
}

/// Observability payload returned by
/// [`CapabilityAuthority::sweep_expired`].
///
/// - `swept` — the count of grants soft-revoked during the pass
///   (`u32` matches the wire shape the future
///   `wasmos.capabilities.sweep-expired` CALL returns to operators).
/// - `at_unix` — the wall-clock nanoseconds since the Unix epoch
///   that the sweep read from [`Clock::now_unix`] and stamped into
///   each swept grant's `revoked_at`. Same unit
///   [`crate::grant::Grant::expires_at`] carries so an operator can
///   pivot on it directly against the projection surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepReport {
    /// Number of grants soft-revoked during this pass.
    pub swept: u32,
    /// The wall-clock nanoseconds since Unix epoch the sweep read
    /// from the reference clock and used as each swept grant's
    /// `revoked_at`.
    pub at_unix: u64,
}

// ---------------------------------------------------------------------
// CapabilityAuthority
// ---------------------------------------------------------------------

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

/// Whether a [`Grant`]'s constraint set permits `network.connect(peer,
/// protocol)` per ADR-0025 §Consequences (Capability authority).
///
/// Both the identity pattern and the protocol constraints must be
/// present AND match. A grant missing either constraint denies
/// (well-formed grants issued by [`CAP_NETWORK_CONNECT`]-shaped
/// tooling always carry both — a missing key is treated as an
/// operator-authored mistake, not an implicit wildcard). At most one
/// of each key is honored; a well-formed grant carries one identity
/// and one protocol.
#[must_use]
pub fn network_grant_matches(
    constraints: &[Constraint],
    peer: &str,
    protocol: &str,
) -> bool {
    let mut peer_ok = false;
    let mut proto_ok = false;
    for c in constraints {
        if c.key == NETWORK_CONNECT_IDENTITY_KEY {
            if let Some(pat) = c.value.as_str() {
                if identity_pattern_matches(pat, peer) {
                    peer_ok = true;
                }
            }
        } else if c.key == NETWORK_CONNECT_PROTOCOL_KEY {
            if let Some(pat) = c.value.as_str() {
                if protocol == pat || pat == "*" {
                    proto_ok = true;
                }
            }
        }
    }
    peer_ok && proto_ok
}

/// Segment-glob matcher for ADR-0025 identity-pattern constraints.
///
/// - A bare `"*"` pattern matches any identity.
/// - Otherwise the pattern and the identity are split on `/` and
///   each segment must match: literal segments compare byte-exact;
///   a `*` segment matches any single non-empty segment. Segment
///   counts MUST match — `wasmos:actor/*` does NOT match
///   `wasmos:actor/customer-123/cart`.
///
/// The split axis is `/` only (not `:`) — ADR-0012's grammar puts
/// `:` between namespace and subsystem as one identity-carrying
/// segment (`wasmos:actor`), whereas `/` separates the identity's
/// path components (see the `wasmos:actor/*/cart` example). Callers
/// wanting a subsystem-side wildcard write `*` for the whole first
/// segment (`*/customer-123/cart`).
#[must_use]
pub fn identity_pattern_matches(pattern: &str, identity: &str) -> bool {
    if pattern == "*" {
        return !identity.is_empty();
    }
    let pat_parts: Vec<&str> = pattern.split('/').collect();
    let id_parts: Vec<&str> = identity.split('/').collect();
    if pat_parts.len() != id_parts.len() {
        return false;
    }
    pat_parts
        .iter()
        .zip(id_parts.iter())
        .all(|(p, i)| {
            if *p == "*" {
                !i.is_empty()
            } else {
                p == i
            }
        })
}

/// Construct a [`NullAuditSink`]-backed handle for the default
/// constructor path, emitting a WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so the operator sees the default even on
/// authorities that never emit a single event; the record-time warn
/// on `NullAuditSink` fires when something is actually being dropped
/// on the floor. Both are gated on the log crate being initialized;
/// unit tests without env_logger init see neither.
fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos::capability_authority",
        "no AuditSink configured — defaulting to NullAuditSink. \
         grant/revoke/sweep-expired mutations will not be recorded. \
         Wire a real backend via CapabilityAuthority::open_with_audit \
         (see ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// Compact `kind:id` renderer for [`Decision::Deny`] messages.
///
/// The wire form matches the [`crate::procedures::decode_principal`]
/// parse shape, so an operator can copy-paste a denial reason
/// directly into a follow-up `CALL wasmos.capabilities.list(...)`.
fn display_principal(p: &Principal) -> String {
    format!("{kind}:{id}", kind = principal_kind_str(&p.kind), id = p.id)
}

/// Kebab-case name for a [`PrincipalKind`]. Same wire form the serde
/// tag uses; shared between the `Decision::Deny` message renderer and
/// the metrics `subject_kind` field on `DenialKey` so audit and
/// metrics rows carry one identity string.
fn principal_kind_str(kind: &crate::principal::PrincipalKind) -> &'static str {
    match kind {
        crate::principal::PrincipalKind::Boot => "boot",
        crate::principal::PrincipalKind::Component => "component",
        crate::principal::PrincipalKind::Session => "session",
        crate::principal::PrincipalKind::Service => "service",
        crate::principal::PrincipalKind::User => "user",
    }
}

/// Exact constraint match — v1 semantics per S3.
///
/// For every constraint the request cites, at least one grant
/// constraint must match on both `key` and `value` (byte-exact JSON
/// equality). A request with no constraints imposes no filter — the
/// grant matches on principal + capability alone.
///
/// Typed comparators, subset semantics, wildcard values, and other
/// richer matchers are Slice-12+ per ADR-0011 §Non-goals.
#[must_use]
pub fn constraints_satisfy(
    request: &[Constraint],
    grant: &[Constraint],
) -> bool {
    request.iter().all(|req_c| {
        grant
            .iter()
            .any(|g_c| g_c.key == req_c.key && g_c.value == req_c.value)
    })
}

// ---------------------------------------------------------------------
// Procedure definitions.
// ---------------------------------------------------------------------

/// Build the four §17 procedure definitions.
///
/// Capabilities follow ADR-0012 grammar (see [`CAP_ADMIN`] /
/// [`CAP_READ`]). `list` is admin-gated per ADR-0011 §The four
/// procedures — the read-cap `check` is deliberately the only
/// broader-audience entry point.
pub(crate) fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // grant(principal, capability, constraints_json, ttl_secs?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "grant".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "ttl_secs".into(),
                    parameter_type: "u32".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // revoke(grant_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "revoke".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "grant_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // list(principal?, capability?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: false,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // check(principal, capability, constraints_json)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "check".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_READ.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // sweep-expired() — Slice-S8 TTL sweep. No parameters:
        // reads `now` from the authority's own clock so operators
        // (and a future scheduler job) cannot fabricate a
        // future-dated sweep that also revokes still-live grants.
        // Returns the number of grants soft-revoked during the pass
        // as a scalar — the shape mirrors `grant` (opaque handle-
        // shaped return) so the CALL surface stays a single row.
        // Atomic per ADR-0011 §S8: the sweep mutates authority
        // state; retries on transient failures are correct only
        // if the caller understands the semantic (which is why
        // it is not marked Idempotent).
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "sweep-expired".into(),
            parameters: Vec::new(),
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // ADR-0014 §S4 — bulk-grant(grants_json). Workflow-class
        // (returns `auth:{uuid}` immediately, work happens against
        // the substrate's per-grant step history). The authority's
        // first workflow-class CALL. Same admin cap as single-grant
        // — bulk-grant is a batching optimisation, not a distinct
        // authorization surface.
        //
        // Input: JSON array of grant records, each with the same
        // shape as `grant`'s parameter tuple:
        //   [{"principal":"...", "capability":"...",
        //     "constraints":"...", "ttl_secs": 3600}]
        //
        // Return: workflow-id string (`auth:<uuidv7>`). Callers poll
        // via `wasmos.workflow.status(id)` for aggregate outcome
        // and `wasmos.workflow.describe(id)` for per-grant success
        // / failure detail.
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "bulk-grant".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "grants".into(),
                parameter_type: "policy-json".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "workflow-id".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Workflow,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grant::Constraint;
    use crate::principal::Principal;
    use crate::store::SqliteGrantStore;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Deterministic [`Clock`] for the expiry / index tests. Reads
    /// the atomic on each `now_unix` so a single instance can be
    /// advanced from the test body between operations.
    #[derive(Debug, Default)]
    struct TestClock(AtomicU64);
    impl TestClock {
        fn at(t: u64) -> Arc<Self> {
            Arc::new(Self(AtomicU64::new(t)))
        }
        fn set(&self, t: u64) {
            self.0.store(t, Ordering::SeqCst);
        }
    }
    impl Clock for TestClock {
        fn now_unix(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn open_empty() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None).unwrap())
    }

    /// Manufacture a grant with the given knobs and put it through
    /// the store + index of `auth`. Used by the check-semantics
    /// tests so a specific `expires_at` / `revoked_at` / constraint
    /// set can be observed by the index without going through the
    /// CALL surface.
    fn seed_grant(
        auth: &CapabilityAuthority,
        principal: Principal,
        capability: &str,
        constraints: Vec<Constraint>,
        expires_at: Option<u64>,
    ) -> Grant {
        let g = Grant {
            grant_id: Uuid::now_v7(),
            principal,
            capability: CapabilityId::new(capability).unwrap(),
            constraints,
            expires_at,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        auth.store().put(&g).expect("put seed");
        auth.index.lock().unwrap().insert(g.clone());
        g
    }

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a `wasmos.capabilities.*` `required_capability` string is
    /// caught at authorship in this crate's own test suite, before
    /// it ever reaches the SqlService central `CapabilityId::new`
    /// sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this authority publishes as its
    /// `ProcedureProvider` surface:
    ///
    /// 1. `wasmos_capability::CapabilityId::new(&s)` accepts the
    ///    string (the parser is intentionally loose — rejects only
    ///    empty / whitespace — so this is the weakest half).
    /// 2. The string matches the ADR-0012 grammar regex
    ///    `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`
    ///    — the strong half that would have caught H-1
    ///    (`wasmos.system.admin`) the moment it was authored.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_sql_types::procedures::ProcedureProvider;

        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let clock: Arc<dyn Clock> = TestClock::at(0);
        let auth = CapabilityAuthority::open_with_clock(
            store,
            GenesisPolicy::Config(vec![]),
            clock,
        )
        .expect("authority opens with empty genesis");

        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in auth.procedures() {
            assert!(
                CapabilityId::new(&def.required_capability).is_ok(),
                "{}.{}: required_capability {:?} failed CapabilityId::new parse",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
            assert!(
                re.is_match(&def.required_capability),
                "{}.{}: required_capability {:?} does not match ADR-0012 \
                 grammar `<namespace>:<subsystem>/<action>[@<version>]`",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
        }
    }

    #[test]
    fn open_with_empty_policy_bootstraps_clean() {
        let auth = open_empty();
        assert_eq!(auth.grant_count(), 0);
        // S1 shipped 4 procedures; S8 added `sweep-expired`;
        // ADR-0014 §S4 added `bulk-grant`.
        assert_eq!(auth.definitions.len(), 6);
    }

    #[test]
    fn open_with_config_replays_grants() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: Some("configuration://sha256:test".into()),
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(auth.grant_count(), 1);
    }

    #[test]
    fn open_is_idempotent_across_reopen() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        // First open seeds the row.
        let _first = CapabilityAuthority::open(
            store.clone(),
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        // Second open with the same seed must not error; the
        // pre-existing row wins on id conflict.
        let second = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(second.grant_count(), 1);
    }

    #[test]
    fn open_rehydrates_secondary_index_from_store() {
        // Grants exist in the store from a prior boot. `open` must
        // rebuild `by_pk` on the sweep so `check(...)` reaches them
        // on the very first call.
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::user("alice"),
            capability: CapabilityId::new("wasmos:component-manager/load").unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        store.put(&seed).unwrap();
        let auth = CapabilityAuthority::open(store, GenesisPolicy::None).unwrap();
        // by_pk must be populated even though no grant() call ran
        // against this authority instance.
        let idx = auth.index.lock().unwrap();
        let ids = idx.ids_for(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
        );
        assert_eq!(ids, &[seed.grant_id]);
    }

    // ---- Slice-S3 real check semantics ---------------------------------

    #[test]
    fn check_permits_when_matching_live_grant_exists() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_permit_carries_matched_grant_id() {
        // ADR-0018 threading — the permit arm must carry the id of
        // the grant that satisfied the check so downstream consumers
        // can stamp `capability-id` on audit records.
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::user("adr18"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("adr18"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert_eq!(
            d.grant_id(),
            Some(g.grant_id),
            "Permit.grant_id must name the grant that satisfied the check",
        );
    }

    #[test]
    fn bootstrap_paradox_permit_carries_none_grant_id() {
        // The bootstrap-paradox seed is not backed by a store row —
        // Permit.grant_id must be None so consumers do not fabricate
        // a placeholder id that names nothing.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { grant_id: None }));
        assert_eq!(d.grant_id(), None);
    }

    #[test]
    fn deny_grant_id_is_always_none() {
        // Symmetry: Deny.grant_id() returns None so consumers can
        // call the helper unconditionally without a match arm.
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("nobody-at-all"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));
        assert_eq!(d.grant_id(), None);
    }

    #[test]
    fn check_denies_when_no_grant_for_pair() {
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("nobody"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("no grants for principal"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_denies_after_revoke() {
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::user("bob"),
            "wasmos:capability-authority/read",
            vec![],
            None,
        );
        // Soft-revoke via the index (mirrors what handle_revoke does).
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check(
            &Principal::user("bob"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("all grants revoked"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_denies_when_expired_via_injected_clock() {
        let clock = TestClock::at(50);
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = Arc::new(
            CapabilityAuthority::open_with_clock(store, GenesisPolicy::None, clock.clone())
                .unwrap(),
        );
        // Grant expires at t=100. Clock at 50 → permit.
        let _g = seed_grant(
            &auth,
            Principal::user("carol"),
            "wasmos:scheduler/read",
            vec![],
            Some(100),
        );
        let cap = CapabilityId::new("wasmos:scheduler/read").unwrap();
        let d = auth.check(&Principal::user("carol"), &cap, &[]);
        assert!(matches!(d, Decision::Permit { .. }), "at t=50 grant is still live, got {d:?}");

        // Advance the clock past expiry.
        clock.set(200);
        let d = auth.check(&Principal::user("carol"), &cap, &[]);
        let Decision::Deny(reason) = d else {
            panic!("expected Deny after expiry, got {d:?}");
        };
        assert!(
            reason.contains("all grants expired"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_matches_constraints_by_exact_equality() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::user("dave"),
            "wasmos:component-manager/instantiate",
            vec![Constraint::new("env", serde_json::json!("prod"))],
            None,
        );
        let cap = CapabilityId::new("wasmos:component-manager/instantiate").unwrap();

        // Empty request constraints → any grant with matching
        // principal+capability satisfies (v1 semantics per module doc).
        let d = auth.check(&Principal::user("dave"), &cap, &[]);
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");

        // Matching request constraint → permit.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("env", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");

        // Non-matching request constraint (different value) → deny.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("env", serde_json::json!("staging"))],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("no grants satisfy constraints"),
            "unexpected reason: {reason}"
        );

        // Non-matching request constraint (different key) → deny.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("region", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Deny(_)));
    }

    #[test]
    fn constraints_satisfy_v1_semantics() {
        let grant = vec![
            Constraint::new("env", serde_json::json!("prod")),
            Constraint::new("region", serde_json::json!("us-east")),
        ];
        // Empty request always satisfies.
        assert!(constraints_satisfy(&[], &grant));
        // Single matching request constraint.
        assert!(constraints_satisfy(
            &[Constraint::new("env", serde_json::json!("prod"))],
            &grant
        ));
        // Multiple matching request constraints — all must match.
        assert!(constraints_satisfy(
            &[
                Constraint::new("env", serde_json::json!("prod")),
                Constraint::new("region", serde_json::json!("us-east"))
            ],
            &grant
        ));
        // One matching + one missing → fail.
        assert!(!constraints_satisfy(
            &[
                Constraint::new("env", serde_json::json!("prod")),
                Constraint::new("scope", serde_json::json!("workspace-1"))
            ],
            &grant
        ));
        // JSON-value inequality → fail (exact `serde_json::Value`
        // comparison; strings vs numbers do not coerce).
        assert!(!constraints_satisfy(
            &[Constraint::new("env", serde_json::json!(1))],
            &grant
        ));
    }

    #[test]
    fn check_falls_through_multiple_grants_and_permits_first_match() {
        let auth = open_empty();
        let principal = Principal::user("eve");
        let cap_str = "wasmos:component-manager/load";
        // First grant is revoked; second is expired; third matches
        // constraints → permit.
        let g1 = seed_grant(&auth, principal.clone(), cap_str, vec![], None);
        auth.index.lock().unwrap().revoke(g1.grant_id, 1);
        let _g2 = seed_grant(&auth, principal.clone(), cap_str, vec![], Some(1));
        let _g3 = seed_grant(
            &auth,
            principal.clone(),
            cap_str,
            vec![Constraint::new("env", serde_json::json!("prod"))],
            None,
        );
        // clock defaults to SystemClock, which is far past 1 → g2 expired.
        let d = auth.check(
            &principal,
            &CapabilityId::new(cap_str).unwrap(),
            &[Constraint::new("env", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    // ---- Bootstrap-paradox seed (Slice-S7 follow-on) -----------------

    #[test]
    fn bootstrap_paradox_service_wasmos_runtime_permits_admin() {
        // The genesis case: an authority with ZERO grants must still
        // permit Service("wasmos-runtime") to invoke the authority's
        // own admin capability, otherwise grant() itself is
        // un-bootstrappable under enforce=true.
        let auth = open_empty();
        assert_eq!(auth.grant_count(), 0, "sanity: no grants pre-seed");
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_boot_principal_permits_read() {
        // Boot is the OTHER genesis root — GenesisPolicy::Config
        // uses it as the granted_by principal. Same paradox applies:
        // Boot must be able to check() the authority's read cap even
        // with no grants in the store.
        let auth = open_empty();
        let d = auth.check(
            &Principal::boot("configuration://sha256:test"),
            &CapabilityId::new(CAP_READ).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_does_not_apply_to_user_principal() {
        // Seed is narrow — an arbitrary User principal has NO
        // implicit admin over the authority. This is the safety
        // property: mis-typing "wasmos-runtime" as a user does not
        // silently escalate.
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("wasmos-runtime"),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "user principal must be denied, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_does_not_apply_to_unrelated_capability() {
        // Seed is scoped to `wasmos:capability-authority/*`. The
        // component-manager capability is outside that namespace so
        // even wasmos-runtime does not get an implicit grant on it —
        // it must be granted explicitly like every other capability.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "unrelated cap must be denied, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_other_service_principal_is_not_seeded() {
        // Only the literal `wasmos-runtime` service id is seeded;
        // other services (scheduler etc.) go through normal grants.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service("wasmos-scheduler"),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "sibling service must be denied, got {d:?}");
    }

    #[test]
    fn definitions_use_adr_0012_grammar() {
        let defs = build_definitions();
        let by_name: HashMap<&str, &ProcedureDefinition> =
            defs.iter().map(|d| (d.procedure_name.as_str(), d)).collect();
        assert_eq!(by_name["grant"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["revoke"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["list"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["check"].required_capability, CAP_READ);
        // S8: sweep-expired is admin-gated (same as revoke — it is
        // a store mutation that erases live-check permission for a
        // grant).
        assert_eq!(by_name["sweep-expired"].required_capability, CAP_ADMIN);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
    }

    #[test]
    fn execution_classes_match_adr_0011() {
        let defs = build_definitions();
        let by_name: HashMap<&str, ExecutionClass> = defs
            .iter()
            .map(|d| (d.procedure_name.as_str(), d.execution_class))
            .collect();
        assert_eq!(by_name["grant"], ExecutionClass::Atomic);
        assert_eq!(by_name["revoke"], ExecutionClass::Atomic);
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["check"], ExecutionClass::Idempotent);
        // S8: TTL sweep is Atomic — each pass mutates authority
        // state; safe retry semantics require the caller to
        // understand a re-invocation revokes any grants that
        // expired between passes.
        assert_eq!(by_name["sweep-expired"], ExecutionClass::Atomic);
    }

    // ---- Slice-S8 TTL sweep -------------------------------------------

    fn open_with_test_clock(t: u64) -> (Arc<CapabilityAuthority>, Arc<TestClock>) {
        let clock = TestClock::at(t);
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = Arc::new(
            CapabilityAuthority::open_with_clock(store, GenesisPolicy::None, clock.clone())
                .unwrap(),
        );
        (auth, clock)
    }

    #[test]
    fn sweep_expired_marks_expired_grants_revoked() {
        // Grant a 60-second-TTL cap at t=0; jump the clock past the
        // TTL; sweep; assert the grant carries revoked_at both in
        // the store and via the check() liveness contract.
        let (auth, clock) = open_with_test_clock(0);
        // 60s in the nanosecond unit expires_at uses.
        let ttl_ns: u64 = 60 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("hank"),
            "wasmos:component-manager/load",
            vec![],
            Some(ttl_ns),
        );

        // Pre-sweep: check() must permit while the clock sits at 0.
        let cap = CapabilityId::new("wasmos:component-manager/load").unwrap();
        assert!(
            matches!(
                auth.check(&Principal::user("hank"), &cap, &[]),
                Decision::Permit { .. },
            ),
            "expected Permit",
        );

        // Advance past the TTL and sweep.
        let now = ttl_ns + 1;
        clock.set(now);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 1);
        assert_eq!(report.at_unix, now);

        // Post-sweep the grant must be soft-revoked in the store …
        let stored = auth.store().load(g.grant_id).expect("load post-sweep");
        assert_eq!(
            stored.revoked_at,
            Some(now),
            "revoked_at should match sweep clock"
        );
        // … and check() must now deny (was expired anyway, but the
        // deny reason should reflect the freshly-stamped revocation
        // taking priority over expiry).
        let d = auth.check(&Principal::user("hank"), &cap, &[]);
        let Decision::Deny(reason) = d else {
            panic!("expected Deny, got {d:?}");
        };
        assert!(
            reason.contains("revoked") || reason.contains("expired"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn sweep_expired_ignores_unexpired_grants() {
        // 3600s TTL, advance only 60s → grant is well within its
        // window; a sweep must not touch it.
        let (auth, clock) = open_with_test_clock(0);
        let ttl_ns: u64 = 3600 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("ivy"),
            "wasmos:component-manager/load",
            vec![],
            Some(ttl_ns),
        );

        clock.set(60 * 1_000_000_000);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 0, "unexpired grant must not be swept");
        assert_eq!(report.at_unix, 60 * 1_000_000_000);

        // Grant untouched — revoked_at stays None; check() still permits.
        let stored = auth.store().load(g.grant_id).unwrap();
        assert_eq!(stored.revoked_at, None);
        let cap = CapabilityId::new("wasmos:component-manager/load").unwrap();
        assert!(
            matches!(
                auth.check(&Principal::user("ivy"), &cap, &[]),
                Decision::Permit { .. },
            ),
            "expected Permit",
        );
    }

    #[test]
    fn sweep_expired_ignores_already_revoked_grants() {
        // Grant → operator-revoke → advance clock → sweep. The
        // sweep MUST NOT double-stamp revoked_at (the store's
        // `revoked_at IS NULL` filter excludes already-revoked
        // rows, matching the check() semantics).
        let (auth, clock) = open_with_test_clock(0);
        let ttl_ns: u64 = 60 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("jane"),
            "wasmos:capability-authority/read",
            vec![],
            Some(ttl_ns),
        );
        // Operator-revoke at t=10 (via the store + index directly,
        // mirroring handle_revoke's action).
        clock.set(10);
        auth.store().delete(g.grant_id, 10).unwrap();
        auth.index.lock().unwrap().revoke(g.grant_id, 10);

        // Advance past the TTL and sweep.
        clock.set(ttl_ns + 1);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(
            report.swept, 0,
            "already-revoked grant must not be re-swept"
        );

        // revoked_at must still be 10 (the operator's timestamp),
        // NOT overwritten by the sweep clock.
        let stored = auth.store().load(g.grant_id).unwrap();
        assert_eq!(stored.revoked_at, Some(10));
    }

    #[test]
    fn sweep_report_at_unix_matches_clock() {
        // The SweepReport carries the exact clock value the sweep
        // read from Clock::now_unix at the start of the pass —
        // regardless of whether anything was actually swept. Same
        // invariant an observer needs to correlate a sweep pass with
        // downstream audit / projection state.
        let (auth, clock) = open_with_test_clock(42);
        let empty = auth.sweep_expired().expect("empty sweep");
        assert_eq!(empty.at_unix, 42, "at_unix must match clock exactly");
        assert_eq!(empty.swept, 0);

        // Advance and re-run — new clock value must be reflected.
        clock.set(1_000_000);
        let nonempty = auth.sweep_expired().expect("second sweep");
        assert_eq!(nonempty.at_unix, 1_000_000);
        assert_eq!(nonempty.swept, 0);
    }

    #[test]
    fn sweep_expired_walks_multiple_grants_in_one_pass() {
        // Two grants past expiry + one still live → sweep reports 2
        // and touches only the two expired ones.
        let (auth, clock) = open_with_test_clock(0);
        let expired1 = seed_grant(
            &auth,
            Principal::user("k1"),
            "wasmos:component-manager/load",
            vec![],
            Some(100),
        );
        let expired2 = seed_grant(
            &auth,
            Principal::user("k2"),
            "wasmos:component-manager/load",
            vec![],
            Some(200),
        );
        let live = seed_grant(
            &auth,
            Principal::user("k3"),
            "wasmos:component-manager/load",
            vec![],
            Some(10_000_000_000),
        );

        clock.set(300);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 2);
        assert_eq!(report.at_unix, 300);

        assert!(auth.store().load(expired1.grant_id).unwrap().revoked_at.is_some());
        assert!(auth.store().load(expired2.grant_id).unwrap().revoked_at.is_some());
        assert!(
            auth.store().load(live.grant_id).unwrap().revoked_at.is_none(),
            "live grant must not be swept"
        );
    }

    // ---- Metrics emission — ADR-0016 companion --------------------------

    /// In-memory [`DenialCounter`] recorder for the metrics tests.
    /// Kept module-local so the crate does not grow a test-only
    /// public API — mirrors the `RecorderSink` pattern in
    /// wasmos-chronos::dispatcher::tests.
    #[derive(Debug, Default)]
    struct RecorderCounter(std::sync::Mutex<Vec<wasmos_metrics::DenialKey>>);

    impl wasmos_metrics::DenialCounter for RecorderCounter {
        fn bump(&self, key: wasmos_metrics::DenialKey) {
            self.0.lock().unwrap().push(key);
        }
    }

    impl RecorderCounter {
        fn keys(&self) -> Vec<wasmos_metrics::DenialKey> {
            self.0.lock().unwrap().clone()
        }
    }

    fn open_empty_with_metrics(
        counter: Arc<RecorderCounter>,
        tenant: &str,
    ) -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(
            CapabilityAuthority::open(store, GenesisPolicy::None)
                .unwrap()
                .with_metrics(
                    counter as Arc<dyn wasmos_metrics::DenialCounter>,
                    tenant,
                ),
        )
    }

    #[test]
    fn check_deny_bumps_denial_counter_with_expected_key() {
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "acme-prod");
        // No grants seeded → Deny on the "no grants for principal" arm.
        let d = auth.check(
            &Principal::user("nobody"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));

        let keys = counter.keys();
        assert_eq!(keys.len(), 1, "one bump per denied check");
        assert_eq!(keys[0].kind, "wasmos.capabilities.check.denied");
        assert_eq!(keys[0].tenant, "acme-prod");
        assert_eq!(keys[0].capability, "wasmos:capability-authority/read");
        assert_eq!(keys[0].subject_kind.as_deref(), Some("user"));
    }

    #[test]
    fn check_permit_does_not_bump_denial_counter() {
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "default");
        // Seed a live grant so check() permits.
        let _g = seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }));
        assert!(
            counter.keys().is_empty(),
            "permit path must not bump denial counter; got {:?}",
            counter.keys(),
        );
    }

    #[test]
    fn check_bootstrap_paradox_permit_does_not_bump_denial_counter() {
        // The bootstrap-paradox seed returns Permit — no bump.
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "default");
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { grant_id: None }));
        assert!(counter.keys().is_empty());
    }

    // ---- ADR-0025 S3 — network.connect grant scope ----------------------

    fn seed_network_grant(
        auth: &CapabilityAuthority,
        principal: Principal,
        identity_pattern: &str,
        protocol: &str,
    ) -> Grant {
        seed_grant(
            auth,
            principal,
            CAP_NETWORK_CONNECT,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!(identity_pattern),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!(protocol),
                ),
            ],
            None,
        )
    }

    #[test]
    fn identity_pattern_star_matches_everything_non_empty() {
        assert!(identity_pattern_matches("*", "wasmos:actor/customer-123/cart"));
        assert!(identity_pattern_matches("*", "anything"));
        assert!(!identity_pattern_matches("*", ""));
    }

    #[test]
    fn identity_pattern_literal_requires_exact_equality() {
        assert!(identity_pattern_matches(
            "wasmos:actor/customer-123/cart",
            "wasmos:actor/customer-123/cart"
        ));
        assert!(!identity_pattern_matches(
            "wasmos:actor/customer-123/cart",
            "wasmos:actor/customer-999/cart"
        ));
    }

    #[test]
    fn identity_pattern_segment_wildcard_matches_one_segment() {
        assert!(identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor/customer-123/cart"
        ));
        assert!(!identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor/customer-123/checkout"
        ));
        // Segment counts differ — no match.
        assert!(!identity_pattern_matches(
            "wasmos:actor/*",
            "wasmos:actor/customer-123/cart"
        ));
        // Empty middle segment — refuse to match `*`.
        assert!(!identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor//cart"
        ));
    }

    #[test]
    fn check_network_connect_permits_exact_identity_and_protocol_match() {
        let auth = open_empty();
        let g = seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
        assert_eq!(d.grant_id(), Some(g.grant_id));
    }

    #[test]
    fn check_network_connect_denies_when_no_grant_exists() {
        let auth = open_empty();
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny, got {d:?}");
        };
        assert!(
            reason.contains("no network.connect grants"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_network_connect_permits_wildcard_identity_pattern_on_specific_peer() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/*/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_connect_permits_wildcard_protocol_on_specific_protocol() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "*",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "kv.stream/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_pattern_does_not_match() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Deny(_)), "expected Deny, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_protocol_does_not_match() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "kv.stream/1",
        );
        assert!(matches!(d, Decision::Deny(_)), "expected Deny, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_grant_is_revoked() {
        let auth = open_empty();
        let g = seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny after revoke, got {d:?}");
        };
        assert!(
            reason.contains("revoked"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_network_connect_denies_bootstrap_service_without_explicit_grant() {
        // The bootstrap-paradox seed is scoped to
        // wasmos:capability-authority/* — even wasmos-runtime must
        // hold an explicit grant on wasmos:host-network/connect.
        let auth = open_empty();
        let d = auth.check_network_connect(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        assert!(
            matches!(d, Decision::Deny(_)),
            "bootstrap service must NOT be seeded onto network.connect, got {d:?}"
        );
    }

    // ---- ADR-0025 §Consequences S3 extension — send/recv gates -----

    #[test]
    fn check_network_send_permits_when_send_grant_matches() {
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_SEND,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/customer-123/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("echo/1"),
                ),
            ],
            None,
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
        assert_eq!(d.grant_id(), Some(g.grant_id));
    }

    #[test]
    fn check_network_send_denies_when_only_connect_grant_present() {
        // Distinct capability id — connect and send are separately
        // grantable per ADR-0025 §Consequences (S3 extension).
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (no send grant), got {d:?}");
        };
        assert!(
            reason.contains("network.send"),
            "reason should name the send verb, got: {reason}"
        );
    }

    #[test]
    fn check_network_recv_permits_when_recv_grant_matches() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_RECV,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/*/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("*"),
                ),
            ],
            None,
        );
        let d = auth.check_network_recv(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "any/proto",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_recv_denies_when_no_grant_exists() {
        let auth = open_empty();
        let d = auth.check_network_recv(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (no recv grant), got {d:?}");
        };
        assert!(
            reason.contains("network.recv"),
            "reason should name the recv verb, got: {reason}"
        );
    }

    #[test]
    fn check_network_send_deny_names_send_op_in_reason() {
        // Verifies the op_label plumbing on the shared walker names
        // the caller's op in operator-facing deny reasons.
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_SEND,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/other/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("echo/1"),
                ),
            ],
            None,
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/mine/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (pattern miss), got {d:?}");
        };
        assert!(
            reason.contains("network.send"),
            "reason must name send, got: {reason}"
        );
    }

    #[test]
    fn network_grant_matches_requires_both_constraints_present() {
        // Missing protocol constraint → no match (safety default).
        let only_identity = vec![Constraint::new(
            NETWORK_CONNECT_IDENTITY_KEY,
            serde_json::json!("wasmos:actor/*/cart"),
        )];
        assert!(!network_grant_matches(
            &only_identity,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1"
        ));
        // Missing identity constraint → no match.
        let only_protocol = vec![Constraint::new(
            NETWORK_CONNECT_PROTOCOL_KEY,
            serde_json::json!("chronos.replay/1"),
        )];
        assert!(!network_grant_matches(
            &only_protocol,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1"
        ));
    }

    #[test]
    fn check_deny_after_revoke_bumps_with_service_principal_kind() {
        // Coverage on a distinct Deny arm — revoked grants — and a
        // distinct principal_kind so the subject_kind field flexes.
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "acme");
        let g = seed_grant(
            &auth,
            Principal::service("wasmos-scheduler"),
            "wasmos:chronos/read",
            vec![],
            None,
        );
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check(
            &Principal::service("wasmos-scheduler"),
            &CapabilityId::new("wasmos:chronos/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));
        let keys = counter.keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].subject_kind.as_deref(), Some("service"));
        assert_eq!(keys[0].capability, "wasmos:chronos/read");
    }
}
