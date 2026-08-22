//! Dispatcher — invokes targets for eligible occurrences and
//! retry-ready executions.
//!
//! S1 keeps the dispatcher **synchronous**. `ProcedureDispatcher`
//! from `wasmos-sql-types` is itself sync (its own sync↔async
//! bridge lives inside the SqlService impl, mirroring
//! wasmos-scheduler §Sync-invoke → async-tokio). The async driver
//! that periodically calls [`Dispatcher::tick`] lands in S1g
//! alongside the `ProcedureProvider` wiring.
//!
//! # Per-tick flow
//!
//! 1. Scan eligible occurrences (`state = Pending`, `eligible_at <=
//!    now`). For each: fetch the owning job, create the first
//!    [`Execution`], transition the occurrence to `Running`, invoke
//!    the target, record the terminal state.
//! 2. Scan ready executions (`state = Pending`, `next_attempt_at
//!    <= now`) — these are retries created in a prior tick. Same
//!    invoke path; the occurrence is already in `RetryWait` and
//!    transitions back through `Running` here.
//!
//! # Retry classification
//!
//! Structured errors returned by targets carry `retryable: bool`.
//! Chronos honors that flag, then consults
//! [`crate::types::RetryPolicy::maximum_attempts`] via
//! [`crate::core::retry_delay`]. Retryable failures within budget
//! create a fresh [`Execution`] with `next_attempt_at = now +
//! delay`; retryable-but-exhausted or non-retryable failures
//! terminate the occurrence.
//!
//! # Argument encoding (S1)
//!
//! Service-target invocation is stub-simple: Chronos passes an
//! **empty** argument list to `ProcedureDispatcher::dispatch`
//! regardless of the target's `argument_encoding`. S2 wires proper
//! argument decoding (JSON → `Vec<Value>` conversion, WIT value
//! marshalling, etc.). S1 tests exercise no-arg service targets,
//! which are sufficient for the S1 exit criterion.
//!
//! # Capability enforcement
//!
//! S2b wires the dispatch-time check via a [`CapabilityChecker`]
//! trait. Dispatcher accepts an optional
//! `Arc<dyn CapabilityChecker>` on construction; when set, the
//! dispatcher calls `check_dispatch(&principal, &capability)` before
//! invoking each target. Deny transitions the Occurrence to
//! `Blocked` (spec §18); Permit proceeds.
//!
//! The trait is deliberately local to Chronos rather than depending
//! on `wasmos-capability-authority` directly — keeps this crate's
//! dep tree light. A production adapter that wraps
//! `wasmos_capability_authority::CapabilityAuthority` lives outside
//! this crate (e.g. in `wasmos-chronos-e2e` or wherever the boot
//! wiring assembles the dispatcher).
//!
//! Per-attempt re-checking (spec §Capability enforcement D7) is
//! implicit: each retry creates a new Execution and flows through
//! `run_execution` again, which re-invokes the checker. A running
//! execution cannot detect a mid-flight revocation without push
//! notifications from the authority (a filed follow-up).
//!
//! # Jitter
//!
//! Retry backoff jitter uses a per-dispatcher SplitMix64 PRNG
//! seeded once at construction. Deterministic per-dispatcher-instance
//! (good for tests), non-deterministic across instances (adequate
//! avoidance of retry-storm thundering herd — real system-random is
//! a follow-up when the workspace picks a `rand` dep).
//!
//! # Timeout enforcement
//!
//! Spec §15 defines three timeout fields on
//! [`crate::types::TimeoutPolicy`]:
//!
//! - `start_timeout` — max wait between dispatch and start-report.
//!   **No-op in S1.** [`Dispatcher::run_execution`] calls
//!   `mark_execution_running` synchronously right before invoking
//!   the target, so the gap between dispatch and "started" is
//!   effectively zero. Wiring returns once the dispatcher grows a
//!   separate claim → run pipeline (worker fleet, S3+).
//! - `execution_timeout` — max wall-clock runtime for a single
//!   attempt. **Enforced here on native targets.** When `Some(d)`
//!   and a multi-thread tokio runtime is present,
//!   [`Dispatcher::invoke_target`] wraps the sync
//!   `ProcedureDispatcher::dispatch` call in
//!   [`tokio::task::block_in_place`] + [`tokio::time::timeout`]
//!   over a [`tokio::task::spawn_blocking`] closure. On elapse the
//!   execution transitions to `Expired` and the occurrence to
//!   `Expired` — retries are **not** scheduled (the target could
//!   still be running server-side; a fresh attempt racing that is
//!   not what "timed out" semantics wants). Sync-only test paths
//!   without an ambient runtime fall through to a direct call and
//!   log a warning — the timeout is effectively disabled there.
//!   On `wasm32-*` targets the fallback is *always* taken: tokio's
//!   `rt-multi-thread` feature is unavailable there (no OS threads,
//!   no `block_in_place`, no `spawn_blocking`), and there is no way
//!   to preempt a synchronous dispatch on a single-threaded guest
//!   world regardless. See `docs/design/chronos-wasm32-status.md`.
//! - `cancellation_grace_period` — grace after cancellation before
//!   forcible stop. **Not enforced directly.** Chronos's synchronous
//!   invocation cannot forcibly stop an in-flight target; only
//!   cooperative cancellation via revocation notifications from the
//!   capability authority can, and that lands with the push-based
//!   revocation follow-up documented above.
//!
//! # Cooperative cancellation (spec §15.3)
//!
//! The dispatcher consults a [`ChronosCancellationRegistry`] at two
//! points around each invocation:
//!
//! 1. **Pre-invoke** — if the flag is already set (because
//!    `cancel-execution` raced ahead of `run_execution`), the
//!    dispatcher records `Cancelled` immediately and does not invoke
//!    the target.
//! 2. **Post-invoke** — if the flag was raised during the invocation,
//!    the dispatcher overrides a `Success` outcome with `Cancelled`.
//!    The target's side effects may have committed, but Chronos's
//!    bookkeeping reflects the caller's intent.
//!
//! Targets that opt into cooperation can poll the registry directly
//! (via a Chronos-side handle keyed off `execution-id`) and bail
//! early. Targets that ignore the flag still finish their current
//! call — the dispatcher's post-invoke check is the safety net.
//!
//! The registry entry is cleared at end-of-execution to prevent
//! unbounded HashSet growth. See [`crate::cancel`] for the store.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_metrics::{DenialCounter, DenialKey, NullDenialCounter};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
use wasmos_sql_types::CancelToken;

use wasmos_time::Clock;

use crate::cancel::ChronosCancellationRegistry;
use crate::core::{retry_delay, RetryDecision};
use crate::store::{ChronosStore, InsertResult};
use crate::types::{
    ActorTarget, ComponentTarget, ConcurrencyPolicy, Datetime, Execution, ExecutionError,
    ExecutionId, ExecutionResult, ExecutionState, InvocationTarget, Job, JobId, KeyValue,
    Occurrence, OccurrenceId, OccurrenceState, PageRequest, PlacementPolicy, PrincipalKind,
    PrincipalRef, QueueOverflowPolicy, QueuePolicy, SchedulerError,
};

/// Capability-authority gate consulted before each dispatch.
///
/// Chronos supplies the delegated principal from `execution-identity`
/// and a capability derived from the job's target (typically
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`). The
/// implementor returns `Ok(())` on permit or `Err(reason)` on deny.
///
/// The trait is intentionally minimal — Chronos owns everything
/// above `check_dispatch` (deriving the capability string, mapping
/// PrincipalRef, transitioning state on deny). Production wraps
/// `wasmos_capability_authority::CapabilityAuthority` in an adapter
/// that lives outside this crate to keep the dep tree light.
pub trait CapabilityChecker: Send + Sync {
    /// Check whether `principal` may dispatch `capability`. On deny
    /// the returned reason is stapled onto the Occurrence's
    /// `blocked_reason` and logged.
    fn check_dispatch(
        &self,
        principal: &PrincipalRef,
        capability: &str,
    ) -> Result<(), String>;
}

/// Dispatcher configuration.
#[derive(Debug, Clone, Copy)]
pub struct DispatcherConfig {
    /// Max eligible occurrences to process per tick.
    pub occurrence_batch: u32,
    /// Max ready executions (retries) to process per tick.
    pub execution_batch: u32,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            occurrence_batch: 100,
            execution_batch: 100,
        }
    }
}

/// Internal outcome of one [`Dispatcher::invoke_target`] call.
///
/// Distinguishes a `TimedOut` failure from a plain `Failed` failure so
/// [`Dispatcher::run_execution`] can route the two down different
/// terminal transitions (spec §15: timeouts route to `Expired`, not
/// `Failed`, and never retry).
enum DispatchOutcome {
    /// Target returned a successful [`ProcedureResult`].
    Success(ProcedureResult),
    /// Target returned an error (or the target kind was
    /// unsupported); classified per the retry policy by
    /// [`Dispatcher::handle_failure`].
    Failed(ExecutionError),
    /// `execution_timeout` elapsed before the target returned.
    /// Terminal — no retry, occurrence → `Expired`.
    ///
    /// Only constructed on native targets — wasm32 cannot enforce
    /// the timeout (no OS threads to bound a sync dispatch) so the
    /// variant is unreachable there, and `#[allow(dead_code)]` is
    /// applied conditionally to silence the resulting dead-code
    /// warning without hiding it on native where the variant is
    /// meaningfully live.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    TimedOut(ExecutionError),
}

/// Portable payload the destination-side [`Dispatcher::resume_from_migration`]
/// accepts to materialise a migrated [`Execution`] without minting a
/// fresh row.
///
/// Mirrors the field set that
/// `wasmos_chronos_continuity::ChronosExecutionMigration` carries across
/// the substrate boundary — that crate's `ChronosExecutionMigration::
/// to_resume_request` and `ChronosContinuityBridge::restore_and_resume`
/// translate their own record into this type before handing it in here.
/// Kept native to `wasmos-chronos` so the dispatcher's accept path does
/// not pull the `wasm-continuity` dep tree into this crate (the same
/// isolation reason `wasmos-chronos-continuity` lives in its own
/// workspace).
///
/// Every field here is preserved verbatim onto the destination's
/// [`Execution`] row:
///
/// - `execution_id` — the SAME UUID the source assigned; the load-
///   bearing invariant of the migration protocol.
/// - `attempt_number` — 1-based; **not** reset on migration.
/// - `state` — must **not** be terminal. A terminal-state migration is
///   a bug on the source side (nothing to resume) and is rejected with
///   [`SchedulerError::InvalidPolicy`].
/// - `next_attempt_at` — retry-backoff cursor; the destination gates
///   dispatch on it just as it would for a locally-scheduled retry.
/// - `cancel_requested` — the live cancel flag; seeded into the
///   destination's [`ChronosCancellationRegistry`] before dispatch so
///   an in-flight cancel is not lost across the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResumeRequest {
    /// Chronos-side execution identifier — same UUID on both sides of
    /// the boundary.
    pub execution_id: ExecutionId,
    /// Parent occurrence — the destination must already have this
    /// occurrence (materialised by the same job on both replicas).
    pub occurrence_id: OccurrenceId,
    /// Parent job — the destination must already have this job.
    pub job_id: JobId,
    /// 1-based Chronos attempt count — preserved verbatim.
    pub attempt_number: u32,
    /// Chronos [`ExecutionState`] at source freeze time. Typically
    /// [`ExecutionState::Running`] (mid-flight migration) or
    /// [`ExecutionState::Pending`] (planned move of a retry-waiting
    /// execution). Terminal states are rejected.
    pub state: ExecutionState,
    /// Retry-backoff cursor. `None` = ready immediately; `Some(t)` =
    /// the destination leaves the execution `Pending` and the next
    /// regular dispatcher tick picks it up when `t` elapses.
    pub next_attempt_at: Option<Datetime>,
    /// Whether a cancel was in flight at freeze time.
    pub cancel_requested: bool,
}

/// Summary of one dispatcher tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DispatcherReport {
    /// Occurrences transitioned from Pending → dispatch.
    pub occurrences_dispatched: usize,
    /// New executions started (first attempts + retries).
    pub executions_started: usize,
    /// Executions completed successfully.
    pub executions_succeeded: usize,
    /// Executions completed with a non-retryable or budget-exhausted
    /// failure.
    pub executions_failed: usize,
    /// New retry executions created because a prior attempt failed
    /// retryably within budget.
    pub retries_scheduled: usize,
    /// Per-item errors captured without stopping the tick.
    pub errors: Vec<(uuid::Uuid, SchedulerError)>,
}

/// Shared, late-swappable slot for the reach-back
/// [`ProcedureDispatcher`].
///
/// The Chronos boot ordering has a chicken-and-egg: the dispatcher
/// needs a `ProcedureDispatcher` to invoke `service` targets, but
/// the SqlService that IS the dispatcher doesn't exist until
/// `wasmos-runtime` has registered every provider — including the
/// Chronos provider. Solution: [`Dispatcher`] holds the underlying
/// `Arc<dyn ProcedureDispatcher>` behind a shared [`Mutex`] wrapped
/// in an [`Arc`]. Boot code passes a stub at construction, then
/// swaps in the real `SqlServiceDispatcher` via
/// [`Dispatcher::set_procedure_dispatcher`] once the SqlService is
/// up. Every subsequent tick reads the current dispatcher via a
/// short-lived lock + Arc clone.
pub type ProcedureDispatcherSlot = Arc<Mutex<Arc<dyn ProcedureDispatcher>>>;

/// Construct a fresh [`ProcedureDispatcherSlot`] wrapping the given
/// dispatcher.
#[must_use]
pub fn new_procedure_dispatcher_slot(
    initial: Arc<dyn ProcedureDispatcher>,
) -> ProcedureDispatcherSlot {
    Arc::new(Mutex::new(initial))
}

/// Boot-time stub dispatcher. Every `dispatch` call returns
/// [`ProcedureError::Internal`] with a hint telling operators the
/// real dispatcher hasn't landed yet — matches the shape
/// wasmos-scheduler's stub emits.
///
/// Chronos wires this in when no explicit dispatcher is passed to
/// [`Dispatcher::new`]; wasmos-runtime bootstrap replaces it via
/// [`Dispatcher::set_procedure_dispatcher`] once the SqlService is
/// live.
#[derive(Debug, Default)]
pub struct BootStubDispatcher;

impl ProcedureDispatcher for BootStubDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        _arguments: &[wasmos_sql_types::Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Err(ProcedureError::Internal(format!(
            "chronos: procedure dispatcher not yet attached (attempted CALL {schema}.{procedure})"
        )))
    }
}

// ---------------------------------------------------------------------
// Actor + Component target dispatch seams (ADR-0015 §Rollout S5)
// ---------------------------------------------------------------------

/// Dispatch surface for `InvocationTarget::Actor` targets.
///
/// **Trait seam — no in-workspace default implementation ships wired.**
/// Chronos owns the retry/audit/timeout accounting around each dispatch
/// but delegates the actual "send a message to an actor and get a
/// reply" call to an embedder-supplied backend. Production wiring
/// (once girder's actor runtime is composed into a wasmos deployment)
/// installs a girder-backed impl of this trait; the workspace's
/// `wasmos-girder-provider` crate remains capability-catalogue-only per
/// its own crate docs (`~/git/wasmos-wt-chronos-s5-actor/crates/
/// wasmos-girder-provider/src/lib.rs:1-45` — "provider catalogue, not
/// an actor runtime").
///
/// Absent an installed impl the [`NullActorTargetDispatcher`] returns
/// a stable `actor-runtime-unavailable` [`ExecutionError`], which
/// replaces the pre-S5 `unsupported-target` shape — the target is
/// supported at the WIT/type level; the runtime that services it is
/// simply not attached to this Chronos deployment.
///
/// # Errors
///
/// Errors returned are handed to
/// [`Dispatcher::handle_failure`] verbatim — the impl owns
/// classification (`retryable`, `retry_after`, `domain`, `code`) so
/// that runtime-specific failure modes (e.g. girder's `CallError`
/// variants) map onto Chronos's retry policy without a shared
/// vocabulary crate.
pub trait ActorTargetDispatcher: Send + Sync {
    /// Dispatch an actor target and return its reply.
    ///
    /// `policy` is the per-invocation
    /// [`crate::types::PlacementPolicy`] resolved from the owning
    /// job's `placement` field. Backends that route across nodes
    /// (e.g. the Zenoh-based worker-selection wrapper in
    /// `crates/wasmos-chronos-zenoh-workers/`) consult it to pick a
    /// worker; single-node backends (e.g. the in-process girder
    /// bridge) ignore it. Passing `&PlacementPolicy::default()` is
    /// the "no preferences" case a routing wrapper may substitute a
    /// construction-time default for.
    ///
    /// # Errors
    ///
    /// See trait docs — the impl owns error classification for
    /// Chronos's retry pipeline.
    fn dispatch(
        &self,
        target: &ActorTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError>;
}

/// Dispatch surface for `InvocationTarget::Component` targets.
///
/// Parallel to [`ActorTargetDispatcher`] — an embedder-supplied
/// backend that owns the "invoke this component's exported function
/// by name" call. Absent an installed impl the
/// [`NullComponentTargetDispatcher`] returns a stable
/// `component-runtime-unavailable` error.
///
/// The split from [`ActorTargetDispatcher`] is deliberate: the
/// substrates differ (component-manager vs. girder), the argument
/// encodings differ (WIT value marshalling vs. actor message
/// framing), and each will be wired independently as its substrate
/// lands.
///
/// # Errors
///
/// Same classification contract as [`ActorTargetDispatcher::dispatch`].
pub trait ComponentTargetDispatcher: Send + Sync {
    /// Dispatch a component target and return the exported
    /// function's return value.
    ///
    /// `policy` mirrors [`ActorTargetDispatcher::dispatch`]'s
    /// per-invocation placement argument — see that trait's docstring.
    ///
    /// # Errors
    ///
    /// See trait docs.
    fn dispatch(
        &self,
        target: &ComponentTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError>;
}

/// Stable "no actor runtime attached" [`ExecutionError`] returned by
/// [`NullActorTargetDispatcher`] and consumed by tests / operator
/// tooling that grep on the domain + code pair.
///
/// - `domain = "chronos.actor"`
/// - `code = "actor-runtime-unavailable"`
/// - `retryable = false` (waiting won't help; wiring the runtime does)
pub const ACTOR_RUNTIME_UNAVAILABLE_CODE: &str = "actor-runtime-unavailable";

/// Stable "no component runtime attached" [`ExecutionError`] returned
/// by [`NullComponentTargetDispatcher`]. Symmetric with
/// [`ACTOR_RUNTIME_UNAVAILABLE_CODE`].
pub const COMPONENT_RUNTIME_UNAVAILABLE_CODE: &str = "component-runtime-unavailable";

/// Default [`ActorTargetDispatcher`]. Returns a stable
/// `chronos.actor / actor-runtime-unavailable` [`ExecutionError`] on
/// every call.
///
/// This is deliberately **not** the pre-S5 `unsupported-target` shape
/// — the target *is* supported (typed in WIT, accepted at
/// `create-job`, dispatched through the trait seam here); the
/// deployment simply hasn't wired a runtime that can service it. The
/// error's `details[]` names the actor + message-type so operator
/// tooling can distinguish "wrong target" from "no runtime" without
/// re-parsing the message.
#[derive(Debug, Default)]
pub struct NullActorTargetDispatcher;

impl ActorTargetDispatcher for NullActorTargetDispatcher {
    fn dispatch(
        &self,
        target: &ActorTarget,
        _context: &InvocationContext,
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        Err(ExecutionError {
            domain: "chronos.actor".into(),
            code: ACTOR_RUNTIME_UNAVAILABLE_CODE.into(),
            message: format!(
                "chronos: no actor-target dispatcher attached (attempted actor={} message-type={})",
                target.actor, target.message_type
            ),
            retryable: false,
            retry_after: None,
            details: vec![
                KeyValue { key: "actor".into(), value: target.actor.clone() },
                KeyValue {
                    key: "message-type".into(),
                    value: target.message_type.clone(),
                },
            ],
        })
    }
}

/// Default [`ComponentTargetDispatcher`]. Symmetric with
/// [`NullActorTargetDispatcher`].
#[derive(Debug, Default)]
pub struct NullComponentTargetDispatcher;

impl ComponentTargetDispatcher for NullComponentTargetDispatcher {
    fn dispatch(
        &self,
        target: &ComponentTarget,
        _context: &InvocationContext,
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        Err(ExecutionError {
            domain: "chronos.component".into(),
            code: COMPONENT_RUNTIME_UNAVAILABLE_CODE.into(),
            message: format!(
                "chronos: no component-target dispatcher attached (attempted \
                 interface={} function={})",
                target.interface_name, target.function_name
            ),
            retryable: false,
            retry_after: None,
            details: vec![
                KeyValue {
                    key: "interface".into(),
                    value: target.interface_name.clone(),
                },
                KeyValue {
                    key: "function".into(),
                    value: target.function_name.clone(),
                },
            ],
        })
    }
}

/// Shared, late-swappable slot for the [`ActorTargetDispatcher`].
/// Same shape as [`ProcedureDispatcherSlot`] — the boot-time init has
/// the same chicken-and-egg (Chronos comes up before any girder
/// runtime is composed). Callers hold the [`Arc<Mutex<...>>`] and
/// swap the inner `Arc<dyn ActorTargetDispatcher>` when the real
/// runtime attaches.
pub type ActorTargetDispatcherSlot = Arc<Mutex<Arc<dyn ActorTargetDispatcher>>>;

/// Shared, late-swappable slot for the [`ComponentTargetDispatcher`].
/// Symmetric with [`ActorTargetDispatcherSlot`].
pub type ComponentTargetDispatcherSlot = Arc<Mutex<Arc<dyn ComponentTargetDispatcher>>>;

/// Construct a fresh [`ActorTargetDispatcherSlot`] wrapping the given
/// dispatcher.
#[must_use]
pub fn new_actor_target_dispatcher_slot(
    initial: Arc<dyn ActorTargetDispatcher>,
) -> ActorTargetDispatcherSlot {
    Arc::new(Mutex::new(initial))
}

/// Construct a fresh [`ComponentTargetDispatcherSlot`] wrapping the
/// given dispatcher.
#[must_use]
pub fn new_component_target_dispatcher_slot(
    initial: Arc<dyn ComponentTargetDispatcher>,
) -> ComponentTargetDispatcherSlot {
    Arc::new(Mutex::new(initial))
}

/// The dispatcher.
pub struct Dispatcher {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    procedure_dispatcher: ProcedureDispatcherSlot,
    config: DispatcherConfig,
    jitter: Mutex<SplitMix64>,
    checker: Option<Arc<dyn CapabilityChecker>>,
    /// Cooperative-cancellation signal store. Consulted before and
    /// after each invocation; see the module docs' "Cooperative
    /// cancellation" section.
    cancellation: Arc<ChronosCancellationRegistry>,
    /// Evidentiary audit sink. Emits
    /// `wasmos.chronos.execution.blocked` when a dispatch-time
    /// capability check denies — the revocation-triggered-blocking
    /// event committed by ADR-0015 §Consequences. Defaults to
    /// [`NullAuditSink`]; production wiring installs a real backend
    /// via [`Dispatcher::with_audit_sink`] or through
    /// [`crate::install::install_all`].
    audit: Arc<dyn AuditSink>,
    /// ADR-0016 companion — aggregate denial counter. Bumped
    /// alongside the audit emission above, keyed by
    /// `(kind = "wasmos.chronos.execution.blocked", tenant,
    /// capability = derived-dispatch-cap,
    /// subject_kind = job.identity.principal.kind)`. Defaults to
    /// [`NullDenialCounter`]; production wiring installs the shared
    /// [`wasmos_metrics::InMemoryDenialCounter`] via
    /// [`Dispatcher::with_metrics`] or through
    /// [`crate::install::install_all`] +
    /// [`crate::install::InstallOptions::metrics`].
    metrics: Arc<dyn DenialCounter>,
    /// Runtime-owned tenant string stamped onto every metric bump. The
    /// runtime bootstrap resolves this from `audit.tenant` +
    /// env-var fallbacks (see `wasmos-runtime`'s `audit_boot`) so
    /// the same tenant identity flows through audit and metrics.
    /// Empty string on the default-constructor path; production
    /// wiring sets a real value via [`Dispatcher::with_metrics`].
    tenant: String,
    /// Slot for the `actor`-target dispatcher (ADR-0015 §Rollout S5).
    /// Defaults to [`NullActorTargetDispatcher`]; production wiring
    /// installs an embedder-supplied backend (e.g. a girder-backed
    /// impl once girder's runtime is composed into the deployment)
    /// via [`Dispatcher::with_actor_dispatcher`] or through
    /// [`crate::install::install_all`] +
    /// [`crate::install::InstallOptions::actor_dispatcher`].
    actor_dispatcher: ActorTargetDispatcherSlot,
    /// Slot for the `component`-target dispatcher (ADR-0015 §Rollout
    /// S5). Symmetric with [`Self::actor_dispatcher`]. Defaults to
    /// [`NullComponentTargetDispatcher`].
    component_dispatcher: ComponentTargetDispatcherSlot,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// Construct a dispatcher.
    ///
    /// The dispatcher gets a fresh, standalone
    /// [`ChronosCancellationRegistry`]. Callers that also wire a
    /// procedure provider — where `cancel-execution` needs to signal
    /// into the *same* registry — should construct one explicitly and
    /// pass it via [`Dispatcher::with_cancellation_registry`].
    pub fn new(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
        config: DispatcherConfig,
    ) -> Self {
        Self::new_with_slot(
            store,
            clock,
            new_procedure_dispatcher_slot(procedure_dispatcher),
            config,
        )
    }

    /// Construct a dispatcher over an already-shared procedure-
    /// dispatcher slot. Used by [`crate::install::install_all`] so
    /// wasmos-runtime bootstrap can late-swap the reach-back
    /// dispatcher after the SqlService is built. Direct callers
    /// typically prefer [`Dispatcher::new`].
    pub fn new_with_slot(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: ProcedureDispatcherSlot,
        config: DispatcherConfig,
    ) -> Self {
        // Seed from monotonic clock — deterministic-per-instance but
        // varied across instances / restarts.
        let seed = clock.monotonic_ns() ^ 0xDEADBEEFCAFEBABE_u64;
        Self {
            store,
            clock,
            procedure_dispatcher,
            config,
            jitter: Mutex::new(SplitMix64::new(seed)),
            checker: None,
            cancellation: Arc::new(ChronosCancellationRegistry::new()),
            audit: Arc::new(NullAuditSink::new()),
            metrics: Arc::new(NullDenialCounter::new()),
            tenant: String::new(),
            actor_dispatcher: new_actor_target_dispatcher_slot(Arc::new(
                NullActorTargetDispatcher,
            )),
            component_dispatcher: new_component_target_dispatcher_slot(Arc::new(
                NullComponentTargetDispatcher,
            )),
        }
    }

    /// Replace the reach-back [`ProcedureDispatcher`]. Called by boot
    /// code once the SqlService (or equivalent) is up and can serve
    /// as the reach-back target. Cheap — a single mutex swap.
    pub fn set_procedure_dispatcher(&self, new: Arc<dyn ProcedureDispatcher>) {
        let mut slot = self
            .procedure_dispatcher
            .lock()
            .expect("procedure dispatcher slot poisoned");
        *slot = new;
    }

    /// Handle to this dispatcher's late-swap slot. Boot code that
    /// wants to swap externally (rather than through
    /// [`Self::set_procedure_dispatcher`]) can hold the returned
    /// `Arc` and mutate it directly.
    #[must_use]
    pub fn procedure_dispatcher_slot(&self) -> ProcedureDispatcherSlot {
        Arc::clone(&self.procedure_dispatcher)
    }

    /// Install an [`ActorTargetDispatcher`] backend, overriding the
    /// default [`NullActorTargetDispatcher`]. Chainable builder.
    ///
    /// Called by embedders that have a real actor runtime available
    /// at Chronos construction time. When the runtime is only
    /// available *after* Chronos has booted (the same chicken-and-egg
    /// as [`ProcedureDispatcherSlot`]), use
    /// [`Self::set_actor_dispatcher`] or hold the returned
    /// [`Self::actor_dispatcher_slot`] handle and swap directly.
    #[must_use]
    pub fn with_actor_dispatcher(self, actor: Arc<dyn ActorTargetDispatcher>) -> Self {
        Self {
            actor_dispatcher: new_actor_target_dispatcher_slot(actor),
            ..self
        }
    }

    /// Install a [`ComponentTargetDispatcher`] backend, overriding
    /// the default [`NullComponentTargetDispatcher`]. Chainable
    /// builder. Symmetric with [`Self::with_actor_dispatcher`].
    #[must_use]
    pub fn with_component_dispatcher(
        self,
        component: Arc<dyn ComponentTargetDispatcher>,
    ) -> Self {
        Self {
            component_dispatcher: new_component_target_dispatcher_slot(component),
            ..self
        }
    }

    /// Late-swap the actor-target dispatcher. Boot code calls this
    /// once the girder runtime (or equivalent) is up. Cheap — a
    /// single mutex swap.
    pub fn set_actor_dispatcher(&self, new: Arc<dyn ActorTargetDispatcher>) {
        let mut slot = self
            .actor_dispatcher
            .lock()
            .expect("actor-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Late-swap the component-target dispatcher. Symmetric with
    /// [`Self::set_actor_dispatcher`].
    pub fn set_component_dispatcher(&self, new: Arc<dyn ComponentTargetDispatcher>) {
        let mut slot = self
            .component_dispatcher
            .lock()
            .expect("component-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Handle to the actor-target dispatcher's late-swap slot.
    /// Symmetric with [`Self::procedure_dispatcher_slot`].
    #[must_use]
    pub fn actor_dispatcher_slot(&self) -> ActorTargetDispatcherSlot {
        Arc::clone(&self.actor_dispatcher)
    }

    /// Handle to the component-target dispatcher's late-swap slot.
    /// Symmetric with [`Self::procedure_dispatcher_slot`].
    #[must_use]
    pub fn component_dispatcher_slot(&self) -> ComponentTargetDispatcherSlot {
        Arc::clone(&self.component_dispatcher)
    }

    /// Construct with [`DispatcherConfig::default`].
    pub fn with_default_config(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
    ) -> Self {
        Self::new(store, clock, procedure_dispatcher, DispatcherConfig::default())
    }

    /// Enable dispatch-time capability enforcement. Without this
    /// call the dispatcher runs without a checker — every dispatch
    /// succeeds the (missing) gate.
    #[must_use]
    pub fn with_checker(mut self, checker: Arc<dyn CapabilityChecker>) -> Self {
        self.checker = Some(checker);
        self
    }

    /// Share an externally-owned [`ChronosCancellationRegistry`] with
    /// the dispatcher. Wire the same `Arc` into
    /// [`crate::procedures::ChronosProcedureProvider::new_with_registry`]
    /// so `cancel-execution` and this dispatcher observe the same
    /// signals. Without this call the dispatcher owns a standalone
    /// registry — sufficient for tests that drive both sides directly.
    #[must_use]
    pub fn with_cancellation_registry(
        mut self,
        registry: Arc<ChronosCancellationRegistry>,
    ) -> Self {
        self.cancellation = registry;
        self
    }

    /// Handle onto this dispatcher's cancellation registry. Callers
    /// that constructed the dispatcher with
    /// [`Dispatcher::new`] / [`Dispatcher::with_default_config`] (i.e.
    /// with the auto-generated registry) use this to hand the same
    /// registry to a matching procedure provider without re-wiring.
    #[must_use]
    pub fn cancellation_registry(&self) -> Arc<ChronosCancellationRegistry> {
        Arc::clone(&self.cancellation)
    }

    /// Wire an evidentiary audit sink into this dispatcher. Emits
    /// `wasmos.chronos.execution.blocked` with `Outcome::Denied` when
    /// [`CapabilityChecker::check_dispatch`] denies — the
    /// revocation-triggered-blocking event committed by ADR-0015
    /// §Consequences. Without this call the dispatcher records into
    /// a [`NullAuditSink`] (test/pre-provision shape).
    #[must_use]
    pub fn with_audit_sink(mut self, audit: Arc<dyn AuditSink>) -> Self {
        self.audit = audit;
        self
    }

    /// Wire an aggregate denial counter + the runtime-owned tenant
    /// string into this dispatcher. Bumps
    /// `wasmos.chronos.execution.blocked` on the same denial path
    /// [`Dispatcher::with_audit_sink`] emits the audit event on; the
    /// two are complementary (audit for per-event evidence, metrics
    /// for per-tenant/per-capability aggregates operators alert on).
    /// Without this call the dispatcher bumps a
    /// [`NullDenialCounter`] (test/pre-provision shape).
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

    /// Accept a migrated [`Execution`] on the destination side
    /// (ADR-0015 §Rollout S7 continuity-migration accept path).
    ///
    /// Reconciles the destination store with the migration payload:
    ///
    /// 1. If no execution with the payload's `execution_id` exists
    ///    locally, insert one carrying the migrated `attempt_number`,
    ///    `next_attempt_at`, and (Pending) state via
    ///    [`ChronosStore::insert_execution`]. The store MUST honour
    ///    the supplied `id` — that is the entire point of the
    ///    migration protocol.
    /// 2. If an execution with that id already exists and its
    ///    `attempt_count` matches the payload, treat this as a
    ///    duplicate delivery: emit the resume audit event with
    ///    `duplicate = true` and return without a second dispatch.
    ///    Mismatched attempts return [`SchedulerError::Conflict`]
    ///    rather than overwrite silently.
    /// 3. Seed the [`ChronosCancellationRegistry`] with
    ///    `cancel_requested` so an in-flight cancel is not lost across
    ///    the boundary. The dispatcher's usual `bind_token` fold-in
    ///    then propagates the flag onto the fresh token the run loop
    ///    mints.
    /// 4. Emit an evidentiary `wasmos.chronos.execution.resumed` audit
    ///    event distinguishing this from a fresh dispatch — operators
    ///    can pivot dashboards on the event kind to see cross-node
    ///    ownership movement without diffing store rows.
    /// 5. If `next_attempt_at` is in the future, stop here: the
    ///    execution is inserted in Pending state and the regular
    ///    dispatcher tick will pick it up via
    ///    [`ChronosStore::scan_ready_executions`] once the retry
    ///    backoff elapses. Otherwise fall through to the shared
    ///    [`Self::run_execution`] pipeline that fresh-first-attempts
    ///    also traverse: capability gate → pre-invoke cancel check →
    ///    `mark_execution_running` → invoke target → complete +
    ///    occurrence terminal.
    ///
    /// # Fresh-vs-resume distinction
    ///
    /// The fresh-first-attempt path
    /// ([`Self::dispatch_new_occurrence`]) calls
    /// [`ChronosStore::create_execution`] which mints a new UUID; the
    /// resume path here calls [`ChronosStore::insert_execution`] which
    /// honours the supplied UUID. That is the ONLY divergence up to
    /// the dispatch pipeline — from `mark_execution_running` onward
    /// both paths share [`Self::run_execution`]. The audit event kind
    /// (`.resumed` vs. silent — fresh dispatch emits none), the
    /// idempotency shield (dup-detection on `execution_id`), and the
    /// cancel-flag seeding are the accept-path-specific arms.
    ///
    /// # Errors
    ///
    /// - [`SchedulerError::InvalidPolicy`] if the migration carries a
    ///   terminal `state` (there is nothing to resume).
    /// - [`SchedulerError::Conflict`] if the destination already has a
    ///   row for `execution_id` at a different `attempt_number`.
    /// - [`SchedulerError::NotFound`] surfaced through the returned
    ///   [`DispatcherReport::errors`] slot if the parent occurrence or
    ///   job are missing on the destination (source + destination
    ///   stores out of sync).
    /// - Any [`SchedulerError`] the underlying store returns from
    ///   `insert_execution`, `mark_execution_running`, or terminal
    ///   transitions.
    pub fn resume_from_migration(
        &self,
        request: ExecutionResumeRequest,
    ) -> Result<DispatcherReport, SchedulerError> {
        let mut report = DispatcherReport::default();
        let now = self.now_datetime();

        // Reject terminal-state migrations up front — the source
        // should never freeze a terminal execution (there's nothing
        // to resume). Kept as InvalidPolicy so callers can distinguish
        // this from a store / network failure.
        if matches!(
            request.state,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "resume_from_migration: refusing terminal-state migration \
                 (execution {}, state {:?}) — the source should not have frozen this",
                request.execution_id, request.state,
            )));
        }

        // Look up parent occurrence + job on the destination. Missing
        // either means source + destination stores are out of sync;
        // record on report.errors and return without dispatching.
        let Some(occ) = self.store.get_occurrence(request.occurrence_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: occurrence {} missing on destination \
                     (source + destination stores out of sync for execution {})",
                    request.occurrence_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };
        let Some(job) = self.store.get_job(request.job_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: job {} missing on destination \
                     (needed to dispatch execution {})",
                    request.job_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };

        // Idempotency shield — a duplicate delivery of the same
        // migration is not an error. Compare attempt_number on the
        // existing row; mismatch is a genuine conflict (something
        // else took ownership).
        let existing = self.store.get_execution(request.execution_id)?;
        let (exec, is_duplicate) = match existing {
            Some(existing) => {
                if existing.attempt_count != request.attempt_number {
                    return Err(SchedulerError::Conflict(format!(
                        "resume_from_migration: destination has execution {} at attempt {}, \
                         migration carries attempt {} — refusing to overwrite",
                        request.execution_id,
                        existing.attempt_count,
                        request.attempt_number,
                    )));
                }
                (existing, true)
            }
            None => {
                // Fresh insert — build the row from the request. Seed
                // state = Pending; `run_execution` transitions to
                // Running immediately if we dispatch below. Preserving
                // the source's Running state directly would leave the
                // destination believing it had already started when the
                // dispatch loop had not yet claimed it.
                let exec = Execution {
                    id: request.execution_id,
                    occurrence_id: request.occurrence_id,
                    job_id: request.job_id,
                    state: ExecutionState::Pending,
                    attempt_count: request.attempt_number,
                    assigned_worker: None,
                    claim_id: None,
                    started_at: None,
                    completed_at: None,
                    next_attempt_at: request.next_attempt_at,
                    result: None,
                };
                match self.store.insert_execution(exec.clone())? {
                    InsertResult::Inserted => (exec, false),
                    // Raced with a peer accept path — treat as
                    // duplicate. Re-fetch so we return the row the
                    // store actually holds.
                    InsertResult::AlreadyExists => {
                        let existing = self
                            .store
                            .get_execution(request.execution_id)?
                            .ok_or_else(|| {
                                SchedulerError::InternalError(format!(
                                    "resume_from_migration: insert reported AlreadyExists \
                                     but the row is now missing (execution {})",
                                    request.execution_id,
                                ))
                            })?;
                        (existing, true)
                    }
                }
            }
        };

        // Seed the cancellation registry BEFORE `run_execution` calls
        // `bind_token`. `mark_cancel` on a fresh id pre-inserts a
        // cancelled placeholder token; the subsequent `bind_token`
        // detects the placeholder and folds the cancelled state onto
        // the dispatcher's fresh token — so the callee's context reads
        // cancelled from its very first poll. Only bump on a first
        // resume; a duplicate delivery would double-cancel harmlessly
        // but the audit trail cleaner without the extra bump.
        if request.cancel_requested && !is_duplicate {
            self.cancellation.mark_cancel(request.execution_id);
        }

        // Emit the resume audit event. Kind is
        // `wasmos.chronos.execution.resumed`, distinct from the fresh
        // dispatch path which emits no lifecycle event today (fresh
        // dispatches surface via the execution row + occurrence state
        // transitions only). Operators grepping the audit chain for
        // `resumed` see exactly the cross-node ownership handoffs.
        self.audit.record(
            AuditEvent::new(
                "wasmos.chronos.execution.resumed",
                "resume-execution-from-migration",
                Outcome::Success,
            )
            .with_subject(principal_subject(&job.identity.principal))
            .with_resource(format!("job:{}/{}", job.namespace, job.name))
            .with_field("execution-id", exec.id.to_string())
            .with_field("occurrence-id", exec.occurrence_id.to_string())
            .with_field("attempt-number", exec.attempt_count.to_string())
            .with_field("duplicate", is_duplicate.to_string())
            .with_field("cancel-requested", request.cancel_requested.to_string()),
        );

        // Duplicate-delivery no-op: the earlier resume already
        // dispatched (or scheduled the retry). Return the report
        // showing zero fresh dispatches; the caller can still see the
        // audit event to confirm the duplicate was recognised.
        if is_duplicate {
            return Ok(report);
        }

        // Retry-waiting migration: leave the execution Pending and let
        // the normal dispatcher tick pick it up when `next_attempt_at`
        // elapses. The accept path is an ingestion path — it does not
        // force early-fire.
        if let Some(next_at) = request.next_attempt_at {
            let ready = next_at.seconds < now.seconds
                || (next_at.seconds == now.seconds && next_at.nanoseconds <= now.nanoseconds);
            if !ready {
                return Ok(report);
            }
        }

        // Ready-now migration → shared dispatch pipeline. Mirror the
        // occurrence-state transition the fresh-first-attempt path
        // does before invoking `run_execution`.
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        report.executions_started += 1;
        self.run_execution(&exec, &occ, &job, now, &mut report)?;
        Ok(report)
    }

    /// Run one dispatcher tick.
    pub fn tick(&self) -> Result<DispatcherReport, SchedulerError> {
        let now = self.now_datetime();
        let mut report = DispatcherReport::default();

        // Phase 1: eligible occurrences — first-attempt path.
        let eligible = self
            .store
            .scan_eligible_occurrences(now, self.config.occurrence_batch)?;
        for occ in eligible {
            match self.dispatch_new_occurrence(&occ, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((occ.id, e)),
            }
        }

        // Phase 2: retry-ready executions.
        let ready = self
            .store
            .scan_ready_executions(now, self.config.execution_batch)?;
        for exec in ready {
            match self.dispatch_ready_execution(&exec, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((exec.id, e)),
            }
        }

        Ok(report)
    }

    fn dispatch_new_occurrence(
        &self,
        occ: &Occurrence,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        let Some(job) = self.store.get_job(occ.job_id)? else {
            // Job deleted between planner and dispatcher — skip the
            // occurrence rather than pretending to run.
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
            return Ok(());
        };
        // Concurrency policy gate — spec §13.
        //
        // - `AllowOverlap` proceeds unconditionally.
        // - `ForbidOverlap` skips when the job has an active execution.
        // - `Replace` cancels the current active execution(s) and then
        //   dispatches the new occurrence.
        // - `Queue` compares active-execution count against
        //   `maximum_depth`, dispatching if there's room and applying
        //   the overflow policy (RejectNewest / DropOldest / Coalesce)
        //   if not.
        match &job.policies.concurrency {
            ConcurrencyPolicy::AllowOverlap => {}
            ConcurrencyPolicy::ForbidOverlap => {
                if self.store.has_active_execution_for_job(job.id)? {
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                    return Ok(());
                }
            }
            ConcurrencyPolicy::Replace => {
                self.apply_replace_policy(&job, now)?;
            }
            ConcurrencyPolicy::Queue(qp) => {
                let dispatched =
                    self.apply_queue_policy(&job, occ, qp, now)?;
                if !dispatched {
                    // Overflow policy handled the occurrence (marked
                    // Skipped or otherwise); nothing more to do here.
                    return Ok(());
                }
            }
        }
        // Create the first execution.
        let exec = self
            .store
            .create_execution(occ.id, job.id, 1, None, now)?;
        report.executions_started += 1;
        report.occurrences_dispatched += 1;
        self.store.set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(&exec, occ, &job, now, report)
    }

    /// Implement the `Replace` concurrency policy: cancel every
    /// currently active execution for this job (Pending / Claimed /
    /// Running) and set the corresponding occurrence to `Cancelled`,
    /// so the caller can then dispatch the incoming occurrence
    /// normally.
    ///
    /// Cancellation is **best-effort**, matching the rest of
    /// Chronos's cancellation semantics: a synchronously-invoked
    /// Running execution finishes its current in-flight invocation
    /// regardless — only future retries are prevented (the terminal
    /// transition to `Cancelled` here inhibits `dispatch_ready_execution`
    /// from picking that execution up on a later tick, and the
    /// synchronous invocation itself has already committed any target
    /// side-effects it was going to). Real cooperative cancellation
    /// waits for push-based revocation notifications from the
    /// capability authority — a filed follow-up.
    fn apply_replace_policy(
        &self,
        job: &Job,
        now: Datetime,
    ) -> Result<(), SchedulerError> {
        let active = self.store.list_active_executions_for_job(job.id)?;
        for exec in active {
            // Best-effort: an execution that raced to terminal state
            // between the list scan and the complete call returns a
            // NotFound or InvalidPolicy; swallow those and continue —
            // the newer state is already what Replace wants.
            let cancel_result = self.store.complete_execution(
                exec.id,
                ExecutionState::Cancelled,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.concurrency".into(),
                    code: "replaced".into(),
                    message: "execution cancelled by Replace concurrency policy".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                now,
            );
            match cancel_result {
                Ok(_) => {
                    // Also transition the underlying occurrence to
                    // Cancelled so status views reflect the replacement.
                    // Ignore NotFound in case retention has already
                    // pruned it.
                    if let Err(SchedulerError::NotFound(_)) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        // fall through
                    } else if let Err(e) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        return Err(e);
                    }
                }
                Err(SchedulerError::NotFound(_))
                | Err(SchedulerError::InvalidPolicy(_)) => {
                    // Raced to terminal — nothing to do.
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Implement the `Queue` concurrency policy: check the active
    /// execution count against `maximum_depth`. Returns `Ok(true)` if
    /// the caller should proceed with dispatch, `Ok(false)` if the
    /// overflow branch handled the occurrence (skipping / coalescing).
    ///
    /// Overflow handling:
    /// - `RejectNewest` — mark the new occurrence `Skipped`.
    /// - `DropOldest` — cancel the earliest still-pending occurrence
    ///   (walking `list_occurrences` — sorted DESC — from the tail
    ///   back to the oldest Pending row), then dispatch the new one.
    /// - `Coalesce` — fold the incoming occurrence into the oldest
    ///   still-Pending occurrence in the queue by bumping that row's
    ///   `coalesced_count`, then mark the incoming occurrence
    ///   `Skipped` (it was absorbed — the queued row will fire on
    ///   schedule carrying the merged count). If no Pending peer
    ///   exists (e.g. the queue is full of already-Running executions
    ///   only), falls back to the RejectNewest shape and skips the
    ///   incoming occurrence. Spec §13 defines Coalesce as "create
    ///   one occurrence representing multiple missed firings".
    fn apply_queue_policy(
        &self,
        job: &Job,
        occ: &Occurrence,
        qp: &QueuePolicy,
        _now: Datetime,
    ) -> Result<bool, SchedulerError> {
        let active = self.store.count_active_executions_for_job(job.id)?;
        let max = usize::try_from(qp.maximum_depth).unwrap_or(usize::MAX);
        if active < max {
            return Ok(true);
        }
        match qp.overflow {
            QueueOverflowPolicy::RejectNewest => {
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                Ok(false)
            }
            QueueOverflowPolicy::DropOldest => {
                // list_occurrences returns rows sorted by scheduled_at
                // DESC — walk back through the page to find the
                // earliest Pending occurrence (other than the incoming
                // one). We fetch a generous page — Queue depths are
                // small in practice, and any occurrence beyond the
                // active window is stale enough to skip cleanly.
                let page = self.store.list_occurrences(
                    job.id,
                    PageRequest {
                        cursor: None,
                        limit: 256,
                    },
                )?;
                let oldest_pending = page
                    .occurrences
                    .iter()
                    .rev()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = oldest_pending {
                    self.store
                        .set_occurrence_state(target.id, OccurrenceState::Cancelled)?;
                }
                // Regardless of whether we found something to drop,
                // proceed with the new dispatch — DropOldest's intent
                // is "make room for the newest".
                Ok(true)
            }
            QueueOverflowPolicy::Coalesce => {
                // Real Coalesce (spec §13): fold the incoming
                // occurrence into the oldest queued Pending occurrence
                // by bumping that row's `coalesced_count`, then mark
                // the incoming occurrence Skipped ("absorbed"). The
                // queued row will fire on its own schedule carrying
                // the merged count, and the caller sees exactly one
                // firing that represents both missed firings.
                //
                // `list_occurrences` sorts DESC by scheduled_at, so
                // re-sort ASC to hunt from the earliest scheduled row
                // forward. Excluding `occ.id` matters: the incoming
                // occurrence has already been materialized into the
                // store (that's how it reached this dispatcher path),
                // so it may itself appear in the list.
                let mut list = self
                    .store
                    .list_occurrences(
                        job.id,
                        PageRequest {
                            cursor: None,
                            limit: 100,
                        },
                    )?
                    .occurrences;
                list.sort_by(|a, b| a.scheduled_at.cmp(&b.scheduled_at));
                let target = list
                    .iter()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = target {
                    // `coalesced_count` from a freshly-materialized
                    // planner occurrence is usually 1; use max(1) so a
                    // pathological zero-count row still contributes at
                    // least one missed firing.
                    let delta = occ.coalesced_count.max(1);
                    let updated = self.store.coalesce_occurrence(target.id, delta)?;
                    log::info!(
                        "chronos dispatcher: coalesced occurrence {} into {} \
                         (queue overflow, coalesced_count now {})",
                        occ.id, target.id, updated.coalesced_count,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                } else {
                    // No Pending peer to absorb into — shouldn't
                    // happen in the normal "queue full of Pending
                    // waiters" shape, but the queue can be full of
                    // Running executions with no queued Pending
                    // sibling (all executions are already active).
                    // Fall back to the RejectNewest behaviour: drop
                    // the newest and let the running executions
                    // finish.
                    log::info!(
                        "chronos dispatcher: coalesce overflow found no Pending peer for job {}; \
                         skipping occurrence {}",
                        job.id, occ.id,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                }
                Ok(false)
            }
        }
    }

    fn dispatch_ready_execution(
        &self,
        exec: &crate::types::Execution,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Re-fetch the execution — it may have been cancelled between
        // scan and dispatch. cancel-execution transitions state
        // synchronously, so seeing anything but Pending here means
        // the pickup is stale and we skip.
        let current = self.store.get_execution(exec.id)?;
        if !matches!(current, Some(ref e) if e.state == ExecutionState::Pending) {
            return Ok(());
        }
        let Some(job) = self.store.get_job(exec.job_id)? else {
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "job-missing".into(),
                        message: "job deleted while execution was pending".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        let Some(occ) = self.store.get_occurrence(exec.occurrence_id)? else {
            // Should not happen — occurrences are retained until
            // retention compaction. Log and give up.
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "occurrence-missing".into(),
                        message: "occurrence missing for pending execution".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        report.executions_started += 1;
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(exec, &occ, &job, now, report)
    }

    fn run_execution(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        job: &Job,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Mint a fresh cancellation token and bind it into the
        // registry BEFORE any pre-invoke check. Binding folds in any
        // pre-cancelled placeholder the operator inserted (cancel-
        // then-register race), so the local `token` accurately
        // reflects intent from the very first read below. An RAII
        // guard unbinds the entry on drop, so panics inside dispatch
        // (or any early-return path) do not leak entries.
        let token = CancelToken::new();
        self.cancellation.bind_token(exec.id, token.clone());
        let _unbind_guard = UnbindOnDrop {
            registry: Arc::clone(&self.cancellation),
            id: exec.id,
        };

        // Capability gate — dispatch-time check per ADR-0015
        // §Capability enforcement step 5. Deny transitions the
        // occurrence to Blocked and terminates the execution.
        if let Err(reason) = self.check_capability(job) {
            // ADR-0015 §Consequences event 4:
            // revocation-triggered-blocking. Emit BEFORE the store
            // writes so a fail-closed audit backend (ADR-0016
            // §Load-bearing invariants) traps the invocation and
            // Chronos does not silently proceed to write terminal
            // state with no evidentiary record of why. Kind is
            // `wasmos.chronos.execution.blocked` per ADR-0015 event
            // catalogue; outcome is `Denied` per ADR-0016 §Field
            // conventions ("policy said no" — distinct from a
            // system Failure).
            let required_cap = derive_dispatch_capability(&job.target);
            self.audit.record(
                AuditEvent::new(
                    "wasmos.chronos.execution.blocked",
                    "block-execution",
                    Outcome::Denied,
                )
                .with_subject(principal_subject(&job.identity.principal))
                .with_resource(format!("job:{}/{}", job.namespace, job.name))
                .with_field("execution-id", exec.id.to_string())
                .with_field("required-capability", required_cap.clone())
                .with_field("reason", "grant-revoked-or-missing")
                .with_field("checker-message", reason.clone()),
            );
            // ADR-0016 companion — bump the aggregate denial counter
            // with the same identity the audit event carries. Keyed by
            // (kind, tenant, capability, subject_kind) so operators can
            // pivot dashboards without walking the audit chain.
            // Fail-open per the metrics contract: a poisoned counter
            // logs and continues; the store transitions + audit record
            // above are the load-bearing arms.
            self.metrics.bump(DenialKey {
                kind: "wasmos.chronos.execution.blocked".to_string(),
                tenant: self.tenant.clone(),
                capability: required_cap,
                subject_kind: Some(
                    principal_kind_str(&job.identity.principal.kind).to_string(),
                ),
            });
            self.store.complete_execution(
                exec.id,
                ExecutionState::Failed,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.capability".into(),
                    code: "denied".into(),
                    message: reason,
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                now,
            )?;
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Blocked)?;
            report.executions_failed += 1;
            // Unbind handled by `_unbind_guard` on scope exit.
            return Ok(());
        }
        // Cooperative cancellation — pre-invoke check. If
        // cancel-execution raced ahead of us (flag set + state
        // possibly already Cancelled), skip the invocation entirely
        // and record the Cancelled terminal ourselves. Reading the
        // locally-held token beats a registry round-trip: we know the
        // token reflects any pre-cancel because `bind_token` folded
        // the placeholder state in above.
        if token.is_cancelled() {
            self.record_cancelled(exec, occ, now, report)?;
            return Ok(());
        }
        // Transition to Running + stamp started_at. Note: this is
        // effectively synchronous with dispatch, which is why
        // `start_timeout` is a documented no-op in S1 (see module
        // docs). A real claim → run pipeline would surface a
        // meaningful gap here for start-timeout to police.
        let exec = self.store.mark_execution_running(exec.id, now)?;
        // Invoke the target — bounded by `execution_timeout` when set.
        // Hand the cancel token in so the callee's
        // `InvocationContext.cancel` observes the same flag the
        // registry raises on `cancel-execution`.
        let dispatch_outcome =
            self.invoke_target(&job.target, job, &exec, occ, token.clone());
        let attempt = exec.attempt_count;

        // Post-invoke cancellation check. If the flag was raised
        // during the invocation, override a Success with Cancelled
        // (bookkeeping-only — side effects may have committed). A
        // failure outcome still routes to its normal terminal so the
        // recorded reason reflects the actual target error rather
        // than obscuring it behind Cancelled.
        let cancelled_during_invoke =
            matches!(dispatch_outcome, DispatchOutcome::Success(_)) && token.is_cancelled();
        if cancelled_during_invoke {
            self.record_cancelled(&exec, occ, now, report)
        } else {
            match dispatch_outcome {
                DispatchOutcome::Success(_procedure_result) => {
                    self.store.complete_execution(
                        exec.id,
                        ExecutionState::Succeeded,
                        ExecutionResult::Success(vec![]),
                        now,
                    )?;
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Succeeded)?;
                    report.executions_succeeded += 1;
                    Ok(())
                }
                DispatchOutcome::TimedOut(err) => {
                    // Execution-timeout hit. Terminal — no retry: the
                    // target could still be running server-side and a
                    // racing retry would multiply side effects. Spec §15
                    // routes timeouts to `Expired`, not `Failed`.
                    self.store.complete_execution(
                        exec.id,
                        ExecutionState::Expired,
                        ExecutionResult::Failure(err),
                        now,
                    )?;
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Expired)?;
                    report.executions_failed += 1;
                    Ok(())
                }
                DispatchOutcome::Failed(err) => {
                    self.handle_failure(&exec, occ, job, attempt, err, now, report)
                }
            }
        }
        // `_unbind_guard` drops here → registry.unbind(exec.id).
    }

    /// Record a `Cancelled` terminal on both execution and
    /// occurrence. Idempotent-ish: the store's terminal-transition
    /// guard rejects a second complete_execution against an
    /// already-terminal row (cancel-execution may have already set it),
    /// which we swallow — the row is already in the state we wanted.
    fn record_cancelled(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        let err = ExecutionError {
            domain: "chronos.cancel".into(),
            code: "cancelled-cooperative".into(),
            message: "execution cancelled cooperatively via cancellation registry".into(),
            retryable: false,
            retry_after: None,
            details: vec![],
        };
        // The store may have already stamped this terminal (from
        // cancel-execution setting it synchronously before we ran);
        // NotFound / InvalidPolicy on the write are absorbed for that
        // reason. Any other error is surfaced.
        match self.store.complete_execution(
            exec.id,
            ExecutionState::Cancelled,
            ExecutionResult::Failure(err),
            now,
        ) {
            Ok(_)
            | Err(SchedulerError::InvalidPolicy(_) | SchedulerError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        match self
            .store
            .set_occurrence_state(occ.id, OccurrenceState::Cancelled)
        {
            Ok(()) | Err(SchedulerError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        // Count in executions_failed so the tick-report caller sees
        // a non-Succeeded terminal reflected in the summary numbers.
        report.executions_failed += 1;
        Ok(())
    }

    fn handle_failure(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        job: &Job,
        attempt: u32,
        err: ExecutionError,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Record the failure on this execution.
        self.store.complete_execution(
            exec.id,
            ExecutionState::Failed,
            ExecutionResult::Failure(err.clone()),
            now,
        )?;
        if !err.retryable {
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
            report.executions_failed += 1;
            return Ok(());
        }
        // At-most-once delivery does not retry — the failure may
        // have committed the target's side effect ambiguously, and
        // AtMostOnce callers preferred losing execution to
        // duplicating side effects (spec §16.1).
        if matches!(
            job.policies.delivery,
            crate::types::DeliveryPolicy::AtMostOnce
        ) {
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
            report.executions_failed += 1;
            return Ok(());
        }
        let roll = self.next_jitter_roll();
        match retry_delay(&job.policies.retry, attempt, roll) {
            RetryDecision::GiveUp => {
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
                report.executions_failed += 1;
                Ok(())
            }
            RetryDecision::RetryAfter(delay) => {
                let next_at = add_duration(now, delay);
                self.store
                    .create_execution(occ.id, job.id, attempt + 1, Some(next_at), now)?;
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::RetryWait)?;
                report.retries_scheduled += 1;
                Ok(())
            }
        }
    }

    fn invoke_target(
        &self,
        target: &InvocationTarget,
        job: &Job,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        cancel: CancelToken,
    ) -> DispatchOutcome {
        // Actor + component targets route through their own dispatch
        // slots (ADR-0015 §Rollout S5). Chronos's timeout / retry /
        // audit accounting wraps every target the same way; the slot
        // trait owns just the "reach the runtime and return a
        // reply" call. Absent an installed backend the default
        // `Null*TargetDispatcher` returns a stable
        // `<domain>-runtime-unavailable` `ExecutionError` — no
        // retry, no misclassification as `unsupported-target` (the
        // target IS supported; the runtime just isn't attached).
        //
        // Timeout enforcement for these two paths is intentionally
        // not wired here — the service-target path's `block_in_place`
        // + `spawn_blocking` bridge is service-specific (it exists
        // because `ProcedureDispatcher::dispatch` is sync-only inside
        // a Tokio world). Actor + component backends own their own
        // timeout discipline; when a girder-backed actor dispatcher
        // lands it will honor `job.policies.timeout.execution_timeout`
        // internally via girder's `Actor::call_with_timeout`. Filed
        // as a follow-up in `docs/design/chronos-actor-targets.md`.
        let service = match target {
            InvocationTarget::Service(s) => s,
            InvocationTarget::Actor(a) => {
                let context = build_context(exec.id, occ.id, cancel);
                let dispatcher = self
                    .actor_dispatcher
                    .lock()
                    .expect("actor-target dispatcher slot poisoned")
                    .clone();
                // ADR-0015 §S5 follow-up: per-invocation
                // `PlacementPolicy` threads through the trait
                // signature. Backends that don't route (e.g. the
                // in-process girder bridge) ignore it; routing
                // backends (Zenoh worker selection) consult it.
                return match dispatcher.dispatch(a, &context, &job.placement) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(e),
                };
            }
            InvocationTarget::Component(c) => {
                let context = build_context(exec.id, occ.id, cancel);
                let dispatcher = self
                    .component_dispatcher
                    .lock()
                    .expect("component-target dispatcher slot poisoned")
                    .clone();
                return match dispatcher.dispatch(c, &context, &job.placement) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(e),
                };
            }
        };
        // S1: pass empty arguments. Argument decoding lands in S2.
        // The dispatched procedure sees no args regardless of the
        // target's argument_encoding.
        let context = build_context(exec.id, occ.id, cancel);
        let schema = service.service.clone();
        let procedure = service.operation.clone();
        let dispatcher = self
            .procedure_dispatcher
            .lock()
            .expect("procedure dispatcher slot poisoned")
            .clone();

        let Some(execution_timeout) = job.policies.timeout.execution_timeout else {
            // No timeout configured — direct sync call, preserving
            // the pre-timeout behavior for callers that don't want
            // (or can't schedule) enforcement.
            return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                Ok(r) => DispatchOutcome::Success(r),
                Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
            };
        };

        let std_timeout = execution_timeout.to_std();

        // wasm32-wasip2 has no OS threads: `block_in_place` and
        // `spawn_blocking` are absent (and `rt-multi-thread` cannot
        // even compile there — see the tokio feature split in this
        // crate's Cargo.toml). There is no way to bound a synchronous
        // dispatch on a single-threaded guest world regardless, so
        // wasm32 always falls through to a direct sync call and logs
        // that the timeout is observed but unenforced — the same
        // shape as the native "no runtime present" branch below.
        // See `docs/design/chronos-wasm32-status.md`.
        #[cfg(target_arch = "wasm32")]
        {
            log::warn!(
                "chronos dispatcher: execution_timeout={std_timeout:?} configured but \
                 wasm32 has no OS threads to bound a sync dispatch; invoking without \
                 timeout enforcement",
            );
            return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                Ok(r) => DispatchOutcome::Success(r),
                Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
            };
        }

        // Native path: async runtime required to enforce the timeout
        // — bridge the sync call through `block_in_place` +
        // `spawn_blocking` + `tokio::time::timeout`. Sync-only test
        // paths without a runtime fall back to a direct call
        // (best-effort — the timeout is not enforced, and we log a
        // warning so any prod path missing its runtime is visible).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                log::warn!(
                    "chronos dispatcher: execution_timeout={std_timeout:?} configured but no \
                     tokio runtime present; invoking without timeout enforcement",
                );
                return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
                };
            };

            // Clone what the blocking closure captures — `InvocationContext`
            // is `Clone`, `Arc<dyn ProcedureDispatcher>` is `Send + Sync`,
            // strings are owned above.
            let ctx = context.clone();
            let schema_for_task = schema.clone();
            let procedure_for_task = procedure.clone();
            let dispatcher_for_task = Arc::clone(&dispatcher);

            // `block_in_place` lets the multi-thread runtime migrate
            // other tasks off this worker while we park;
            // `spawn_blocking` hands the sync `dispatch` call to the
            // blocking pool so the `tokio::time::timeout` future has
            // something to race against.
            let result = tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    tokio::time::timeout(
                        std_timeout,
                        tokio::task::spawn_blocking(move || {
                            dispatcher_for_task.dispatch(
                                &schema_for_task,
                                &procedure_for_task,
                                &[],
                                &ctx,
                            )
                        }),
                    )
                    .await
                })
            });

            match result {
                Ok(Ok(Ok(r))) => DispatchOutcome::Success(r),
                Ok(Ok(Err(pe))) => DispatchOutcome::Failed(procedure_err_to_execution_err(pe)),
                Ok(Err(join_err)) => DispatchOutcome::Failed(ExecutionError {
                    domain: "chronos.dispatch".into(),
                    code: "join-panic".into(),
                    message: format!("dispatch task join error: {join_err}"),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                Err(_elapsed) => DispatchOutcome::TimedOut(ExecutionError {
                    domain: "chronos.timeout".into(),
                    code: "execution-timeout".into(),
                    message: format!("execution timed out after {std_timeout:?}"),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
            }
        }
    }

    fn check_capability(&self, job: &Job) -> Result<(), String> {
        let Some(checker) = &self.checker else {
            return Ok(());
        };
        let cap = derive_dispatch_capability(&job.target);
        checker.check_dispatch(&job.identity.principal, &cap)
    }

    fn now_datetime(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }

    fn next_jitter_roll(&self) -> f64 {
        let mut prng = self.jitter.lock().expect("jitter mutex poisoned");
        prng.next_f64()
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// Stringify a [`PrincipalRef`] into an audit `subject` per ADR-0016
/// §Field conventions (e.g. `"service:wasmos-chronos"`,
/// `"user:alice"`). Kept module-local — mirrors the same helper in
/// `procedures.rs`; if a third site needs the same shape, promote to
/// a shared `types::PrincipalRef` method.
fn principal_subject(p: &PrincipalRef) -> String {
    format!("{kind}:{id}", kind = principal_kind_str(&p.kind), id = p.id)
}

/// Kebab-case name for a [`PrincipalKind`]. Same wire form the
/// serde tag uses; shared between the audit `subject` renderer above
/// and the metrics `subject_kind` field on `DenialKey` so audit and
/// metrics rows for the same denial agree on the kind label.
fn principal_kind_str(kind: &PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    }
}

/// Derive the ADR-0012-grammar capability string for dispatching
/// this target. `service` targets produce
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`. Other
/// target kinds return a shape parallel enough for the check trait
/// to reject them cleanly.
fn derive_dispatch_capability(target: &InvocationTarget) -> String {
    match target {
        InvocationTarget::Service(s) => {
            format!("wasmos:chronos/dispatch@target={}/{}", s.service, s.operation)
        }
        InvocationTarget::Component(c) => format!(
            "wasmos:chronos/dispatch@target=component:{}/{}",
            c.interface_name, c.function_name
        ),
        InvocationTarget::Actor(a) => format!(
            "wasmos:chronos/dispatch@target=actor:{}/{}",
            a.actor, a.message_type
        ),
    }
}

fn build_context(
    exec_id: ExecutionId,
    occ_id: OccurrenceId,
    cancel: CancelToken,
) -> InvocationContext {
    // S1: no capability enforcement, so principal and capabilities
    // carry placeholder shapes. S2 populates them from the job's
    // execution-identity.
    //
    // The cancel token is the per-invocation one the dispatcher
    // minted + bound into the registry — cloned in so the callee
    // observes the same flag `cancel-execution` raises via the
    // registry.
    InvocationContext {
        principal: "service:wasmos-chronos".into(),
        capabilities: vec![],
        correlation_id: format!("chronos:{exec_id}"),
        operation_id: Some(format!("chronos:{occ_id}")),
        cancel,
    }
}

/// RAII guard that unbinds an execution's cancel token from the
/// registry on drop. Prevents entry leaks when the invocation path
/// panics between `bind_token` and the normal end-of-execution
/// cleanup — a panic inside `tokio::task::spawn_blocking` unwinds
/// past the `let _guard = ...` binding and the `Drop` impl still runs.
struct UnbindOnDrop {
    registry: Arc<ChronosCancellationRegistry>,
    id: ExecutionId,
}
impl Drop for UnbindOnDrop {
    fn drop(&mut self) {
        self.registry.unbind(self.id);
    }
}

fn procedure_err_to_execution_err(err: ProcedureError) -> ExecutionError {
    let (code, retryable, message) = match &err {
        ProcedureError::NotFound => ("not-found", false, "procedure not found".into()),
        ProcedureError::Unauthorized => ("unauthorized", false, "unauthorized".into()),
        ProcedureError::InvalidArgument(s) => ("invalid-argument", false, s.clone()),
        ProcedureError::Conflict(s) => ("conflict", true, s.clone()),
        ProcedureError::Internal(s) => ("internal", true, s.clone()),
    };
    ExecutionError {
        domain: "target".into(),
        code: code.into(),
        message,
        retryable,
        retry_after: None,
        details: vec![KeyValue {
            key: "procedure-error".into(),
            value: format!("{err:?}"),
        }],
    }
}

fn add_duration(t: Datetime, d: crate::types::Duration) -> Datetime {
    let total_secs = t
        .seconds
        .saturating_add(i64::try_from(d.seconds).unwrap_or(i64::MAX));
    let total_nanos = t.nanoseconds.saturating_add(d.nanoseconds);
    let overflow_secs = i64::from(total_nanos / 1_000_000_000);
    Datetime {
        seconds: total_secs.saturating_add(overflow_secs),
        nanoseconds: total_nanos % 1_000_000_000,
    }
}

// ---------------------------------------------------------------------
// SplitMix64 PRNG (dep-free)
// ---------------------------------------------------------------------

#[derive(Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[allow(clippy::cast_precision_loss)]
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() as f64) / (u64::MAX as f64)
    }
}

// Suppress unused import warnings on JobId — used only in tests.
#[allow(dead_code)]
type _KeepJobId = JobId;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use wasmos_sql_types::value::Value as SqlValue;
    use wasmos_time::VirtualClock;

    use crate::store::InMemoryStore;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule,
        PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy,
        RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    struct MockDispatcher {
        calls: Mutex<Vec<(String, String)>>,
        script: Mutex<Vec<Result<ProcedureResult, ProcedureError>>>,
    }
    impl MockDispatcher {
        fn always_ok() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                script: Mutex::new(vec![Ok(ProcedureResult::Void); 8]),
            })
        }
        fn with_script(script: Vec<Result<ProcedureResult, ProcedureError>>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                script: Mutex::new(script),
            })
        }
        fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }
    impl ProcedureDispatcher for MockDispatcher {
        fn dispatch(
            &self,
            schema: &str,
            procedure: &str,
            _arguments: &[SqlValue],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            self.calls
                .lock()
                .unwrap()
                .push((schema.into(), procedure.into()));
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                Ok(ProcedureResult::Void)
            } else {
                script.remove(0)
            }
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn spec_with_retry(retry: RetryPolicy) -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "job".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_000),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.components".into(),
                operation: "start".into(),
                request: vec![],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wasmos-chronos".into(),
                },
                grants: vec![],
                interface_hash: None,
            },
            policies: JobPolicies {
                misfire_grace_period: crate::types::Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry,
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: crate::types::Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: crate::types::Duration::from_secs(604_800),
                    failed_executions: crate::types::Duration::from_secs(2_592_000),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: vec![],
                preferred_features: vec![],
                required_labels: vec![],
                preferred_labels: vec![],
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Wait,
            },
            metadata: vec![],
            enabled: true,
        }
    }

    fn seed_pending_occurrence(store: &InMemoryStore) -> (crate::types::Job, Occurrence) {
        let now = Datetime::from_unix_secs(1_000);
        let job = store
            .create_job(
                spec_with_retry(RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                }),
                creator(),
                now,
            )
            .unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        (job, occ)
    }

    fn make_dispatcher(
        inmem: &Arc<InMemoryStore>,
        vclock: &Arc<VirtualClock>,
        mock: &Arc<MockDispatcher>,
    ) -> Dispatcher {
        Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
    }

    #[test]
    fn tick_dispatches_eligible_occurrence_and_marks_succeeded() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.occurrences_dispatched, 1);
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_component_target_default_null_dispatcher_yields_runtime_unavailable() {
        // ADR-0015 §Rollout S5 (this landing) replaced the pre-S5
        // "unsupported-target" hard-fail on the component arm with a
        // pluggable [`ComponentTargetDispatcher`] seam. The default
        // [`NullComponentTargetDispatcher`] returns a stable
        // `chronos.component / component-runtime-unavailable` error
        // — no retry, occurrence transitions to Failed, and the
        // mock service dispatcher is never reached.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        // Create a job whose target is a Component.
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.target = InvocationTarget::Component(crate::types::ComponentTarget {
            component: crate::types::ComponentReference::InstalledName("x".into()),
            interface_name: "wasmos:x/y".into(),
            function_name: "z".into(),
            interface_hash: None,
            arguments: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        let now = Datetime::from_unix_secs(1_000);
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0); // never reached the mock
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Failed);

        // Verify the recorded error surfaced the new S5 shape.
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
        match &execs[0].result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.component");
                assert_eq!(err.code, COMPONENT_RUNTIME_UNAVAILABLE_CODE);
                assert!(!err.retryable);
                // Details carry interface + function for operator
                // triage — mirrors the actor path's actor+message-type
                // detail shape.
                let has_iface = err.details.iter().any(|kv| {
                    kv.key == "interface" && kv.value == "wasmos:x/y"
                });
                assert!(has_iface, "expected 'interface' detail present");
            }
            other => panic!("expected Failure result, got {other:?}"),
        }
    }

    #[test]
    fn tick_actor_target_default_null_dispatcher_yields_runtime_unavailable() {
        // Symmetric to the component-target test above — asserts the
        // ADR-0015 §Rollout S5 landing for the actor arm: pre-S5
        // "unsupported-target" hard-fail is gone; the default
        // [`NullActorTargetDispatcher`] returns
        // `chronos.actor / actor-runtime-unavailable`.
        use crate::types::ActorTarget;

        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "actor-null-default".into();
        spec.target = InvocationTarget::Actor(ActorTarget {
            actor: "printer-42".into(),
            message_type: "Print".into(),
            payload: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        let now = Datetime::from_unix_secs(1_000);
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0);

        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
        match &execs[0].result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.actor");
                assert_eq!(err.code, ACTOR_RUNTIME_UNAVAILABLE_CODE);
                assert!(!err.retryable);
                let has_actor = err.details.iter().any(|kv| {
                    kv.key == "actor" && kv.value == "printer-42"
                });
                assert!(has_actor, "expected 'actor' detail present");
            }
            other => panic!("expected Failure result, got {other:?}"),
        }
    }

    /// Test-only [`ActorTargetDispatcher`] that records every call
    /// and replays a scripted result queue. Mirrors the
    /// `MockDispatcher` (procedure) pattern above.
    struct StubActorDispatcher {
        calls: Mutex<Vec<(String, String)>>,
        script: Mutex<Vec<Result<ProcedureResult, ExecutionError>>>,
    }
    impl StubActorDispatcher {
        fn always_ok() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                script: Mutex::new(vec![Ok(ProcedureResult::Void); 8]),
            })
        }
        fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
        fn last_call(&self) -> Option<(String, String)> {
            self.calls.lock().unwrap().last().cloned()
        }
    }
    impl ActorTargetDispatcher for StubActorDispatcher {
        fn dispatch(
            &self,
            target: &ActorTarget,
            _context: &InvocationContext,
            _policy: &PlacementPolicy,
        ) -> Result<ProcedureResult, ExecutionError> {
            self.calls
                .lock()
                .unwrap()
                .push((target.actor.clone(), target.message_type.clone()));
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                Ok(ProcedureResult::Void)
            } else {
                script.remove(0)
            }
        }
    }

    #[test]
    fn tick_actor_target_routes_through_installed_dispatcher() {
        // Real S5 shape: an installed [`ActorTargetDispatcher`]
        // receives the target, returns a reply, occurrence goes
        // Succeeded — the same shape service-target dispatch has
        // today. Also verifies the procedure-dispatcher is NOT
        // reached: the two paths are independent.
        use crate::types::ActorTarget;

        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let stub_actor = StubActorDispatcher::always_ok();

        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_actor_dispatcher(stub_actor.clone() as Arc<dyn ActorTargetDispatcher>);

        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "actor-stub-routed".into();
        spec.target = InvocationTarget::Actor(ActorTarget {
            actor: "worker-7".into(),
            message_type: "Backup".into(),
            payload: b"payload".to_vec(),
            argument_encoding: ArgumentEncoding::Json,
        });
        let now = Datetime::from_unix_secs(1_000);
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.occurrences_dispatched, 1);
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(stub_actor.call_count(), 1);
        assert_eq!(
            stub_actor.last_call(),
            Some(("worker-7".into(), "Backup".into()))
        );
        assert_eq!(mock.call_count(), 0, "service dispatcher must not be reached");

        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn actor_dispatcher_late_swap_via_set_actor_dispatcher() {
        // Boot code late-swaps the actor-target dispatcher after
        // Chronos is up (same pattern as `set_procedure_dispatcher`).
        // Verifies the swap is observed on the next tick.
        use crate::types::ActorTarget;

        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        // Construct with the default null actor dispatcher.
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        // Swap in a real stub.
        let stub_actor = StubActorDispatcher::always_ok();
        dis.set_actor_dispatcher(stub_actor.clone() as Arc<dyn ActorTargetDispatcher>);

        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "actor-late-swap".into();
        spec.target = InvocationTarget::Actor(ActorTarget {
            actor: "a".into(),
            message_type: "M".into(),
            payload: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        let now = Datetime::from_unix_secs(1_000);
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(stub_actor.call_count(), 1);
    }

    #[test]
    fn null_actor_dispatcher_reports_target_details() {
        // Direct-unit test of the null dispatcher — the operator-
        // grep contract (stable domain + code + populated details).
        use crate::types::ActorTarget;

        let null = NullActorTargetDispatcher;
        let target = ActorTarget {
            actor: "billing-9".into(),
            message_type: "Charge".into(),
            payload: vec![],
            argument_encoding: ArgumentEncoding::Json,
        };
        let ctx = build_context(
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            CancelToken::default(),
        );
        let policy = PlacementPolicy::default();
        let err = null
            .dispatch(&target, &ctx, &policy)
            .expect_err("null dispatcher must fail");
        assert_eq!(err.domain, "chronos.actor");
        assert_eq!(err.code, ACTOR_RUNTIME_UNAVAILABLE_CODE);
        assert!(!err.retryable);
        assert!(err.message.contains("billing-9"));
        assert!(err.message.contains("Charge"));
    }

    #[test]
    fn null_component_dispatcher_reports_target_details() {
        use crate::types::{ComponentReference, ComponentTarget};

        let null = NullComponentTargetDispatcher;
        let target = ComponentTarget {
            component: ComponentReference::InstalledName("zerofs".into()),
            interface_name: "wasmos:zerofs/snapshots".into(),
            function_name: "create".into(),
            interface_hash: None,
            arguments: vec![],
            argument_encoding: ArgumentEncoding::Json,
        };
        let ctx = build_context(
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            CancelToken::default(),
        );
        let policy = PlacementPolicy::default();
        let err = null
            .dispatch(&target, &ctx, &policy)
            .expect_err("null dispatcher must fail");
        assert_eq!(err.domain, "chronos.component");
        assert_eq!(err.code, COMPONENT_RUNTIME_UNAVAILABLE_CODE);
        assert!(!err.retryable);
        assert!(err.message.contains("wasmos:zerofs/snapshots"));
        assert!(err.message.contains("create"));
    }

    #[test]
    fn tick_schedules_retry_on_retryable_failure_within_budget() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // First attempt: retryable failure. Retry attempt: success.
        let mock = MockDispatcher::with_script(vec![
            Err(ProcedureError::Internal("transient".into())),
            Ok(ProcedureResult::Void),
        ]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence(&inmem);
        // Tick 1: attempt 1 fails retryably → retry scheduled.
        let r1 = dis.tick().unwrap();
        assert_eq!(r1.executions_started, 1);
        assert_eq!(r1.executions_failed, 0);
        assert_eq!(r1.retries_scheduled, 1);
        let occ_now = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_now.state, OccurrenceState::RetryWait);
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 2);
        assert_eq!(execs[1].attempt_count, 2);
        assert!(execs[1].next_attempt_at.is_some());

        // Advance past retry delay and tick again.
        vclock.set_unix(1_200);
        let r2 = dis.tick().unwrap();
        assert_eq!(r2.executions_started, 1);
        assert_eq!(r2.executions_succeeded, 1);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_gives_up_when_retry_budget_exhausted() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // Two failures (max_attempts=2): first fails, second is a retry
        // that also fails — should give up on the second failure.
        let mock = MockDispatcher::with_script(vec![
            Err(ProcedureError::Internal("still transient".into())),
            Err(ProcedureError::Internal("still transient".into())),
        ]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 2,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "give-up".into();
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        // Tick 1: attempt 1 fails → retry.
        dis.tick().unwrap();
        vclock.set_unix(1_200);
        // Tick 2: attempt 2 fails → give up.
        let r2 = dis.tick().unwrap();
        assert_eq!(r2.executions_failed, 1);
        assert_eq!(r2.retries_scheduled, 0);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Failed);
    }

    // ---------------------------------------------------------------
    // Queue concurrency — Coalesce overflow (spec §13)
    // ---------------------------------------------------------------

    #[test]
    fn tick_queue_coalesces_when_full_and_overflow_is_coalesce() {
        // Setup: job with Queue(depth=1, Coalesce). A queued Pending
        // occurrence is waiting (eligible in the future, so
        // scan_eligible won't pick it up). One active execution
        // occupies the single slot. A new eligible-now occurrence
        // arrives → the dispatcher must fold it into the queued one
        // by bumping its coalesced_count to 2 and marking the new
        // one Skipped.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 1,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
            retryable_errors: vec![],
            non_retryable_errors: vec![],
        });
        spec.name = "queue-coalesce".into();
        spec.policies.concurrency = ConcurrencyPolicy::Queue(crate::types::QueuePolicy {
            maximum_depth: 1,
            overflow: QueueOverflowPolicy::Coalesce,
        });
        let job = inmem.create_job(spec, creator(), now).unwrap();

        // Queued occurrence: Pending, scheduled at t=1_050, eligible
        // far in the future so scan_eligible doesn't touch it. It's
        // the coalesce target.
        let queued_sched = Datetime::from_unix_secs(1_050);
        let queued = Occurrence {
            id: occurrence_id(job.id, 1, queued_sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: queued_sched,
            eligible_at: Datetime::from_unix_secs(9_000),
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![queued.clone()], None)
            .unwrap();

        // Fill the single-slot queue with an active execution attached
        // to a bystander occurrence id (models "an earlier occurrence
        // is currently running" — its identity is irrelevant to the
        // Coalesce branch).
        let bystander_occ_id = uuid::Uuid::now_v7();
        let filler_exec = inmem
            .create_execution(bystander_occ_id, job.id, 1, None, now)
            .unwrap();
        inmem
            .mark_execution_running(filler_exec.id, now)
            .unwrap();
        assert_eq!(inmem.count_active_executions_for_job(job.id).unwrap(), 1);

        // Incoming occurrence: Pending, eligible NOW at t=1_100.
        // Scheduled after `queued` so `queued` sorts first ASC.
        let new_sched = Datetime::from_unix_secs(1_060);
        let incoming = Occurrence {
            id: occurrence_id(job.id, 1, new_sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: new_sched,
            eligible_at: new_sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![incoming.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();

        // The incoming occurrence must not have been dispatched.
        assert_eq!(
            report.occurrences_dispatched, 0,
            "coalesced overflow must not dispatch the incoming occurrence",
        );
        assert_eq!(
            mock.call_count(),
            0,
            "target must not be invoked when the queue is full and Coalesce absorbs the new one",
        );

        // Incoming is Skipped ("was absorbed").
        let incoming_after = inmem.get_occurrence(incoming.id).unwrap().unwrap();
        assert_eq!(incoming_after.state, OccurrenceState::Skipped);

        // Queued row's coalesced_count went from 1 → 2 and stayed
        // Pending so it can still fire on schedule.
        let queued_after = inmem.get_occurrence(queued.id).unwrap().unwrap();
        assert_eq!(queued_after.state, OccurrenceState::Pending);
        assert_eq!(
            queued_after.coalesced_count, 2,
            "coalesce must bump the queued occurrence's coalesced_count",
        );
    }

    struct AllowingChecker;
    impl CapabilityChecker for AllowingChecker {
        fn check_dispatch(
            &self,
            _principal: &PrincipalRef,
            _capability: &str,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    struct DenyingChecker {
        reason: String,
    }
    impl CapabilityChecker for DenyingChecker {
        fn check_dispatch(
            &self,
            _principal: &PrincipalRef,
            _capability: &str,
        ) -> Result<(), String> {
            Err(self.reason.clone())
        }
    }

    #[test]
    fn tick_invokes_target_when_checker_permits() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(AllowingChecker));
        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_blocks_occurrence_when_checker_denies_and_skips_invocation() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(DenyingChecker {
            reason: "grant expired".into(),
        }));
        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0, "denied dispatch must not reach target");
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Blocked);
        // Verify the execution recorded the capability failure.
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
        assert_eq!(execs[0].state, ExecutionState::Failed);
        match &execs[0].result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.capability");
                assert_eq!(err.code, "denied");
                assert!(err.message.contains("grant expired"));
                assert!(!err.retryable);
            }
            other => panic!("expected Failure result, got {other:?}"),
        }
    }

    #[test]
    fn derive_dispatch_capability_produces_adr_0012_grammar() {
        use crate::types::{
            ActorTarget, ComponentReference, ComponentTarget, ServiceTarget,
        };
        let s = InvocationTarget::Service(ServiceTarget {
            service: "wasmos.components".into(),
            operation: "start".into(),
            request: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert_eq!(
            derive_dispatch_capability(&s),
            "wasmos:chronos/dispatch@target=wasmos.components/start"
        );
        let c = InvocationTarget::Component(ComponentTarget {
            component: ComponentReference::InstalledName("zerofs".into()),
            interface_name: "wasmos:zerofs/snapshots".into(),
            function_name: "create".into(),
            interface_hash: None,
            arguments: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert!(derive_dispatch_capability(&c).contains("component:"));
        let a = InvocationTarget::Actor(ActorTarget {
            actor: "printer-42".into(),
            message_type: "Print".into(),
            payload: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert!(derive_dispatch_capability(&a).contains("actor:"));
    }

    #[test]
    fn tick_does_not_retry_when_delivery_is_at_most_once() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // Retryable failure — with at-least-once this would create a
        // retry; at-most-once it should terminate.
        let mock = MockDispatcher::with_script(vec![Err(ProcedureError::Internal(
            "transient".into(),
        ))]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "no-retry".into();
        spec.policies.delivery = DeliveryPolicy::AtMostOnce;
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.retries_scheduled, 0);
        assert_eq!(report.executions_failed, 1);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Failed);
        // Only one execution exists — no retry created.
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
    }

    #[test]
    fn tick_skips_execution_that_was_cancelled_between_scan_and_dispatch() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let job_id = uuid::Uuid::now_v7();
        let occ_id = uuid::Uuid::now_v7();
        let exec = inmem
            .create_execution(occ_id, job_id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();
        // Cancel the execution before the dispatcher runs.
        inmem
            .complete_execution(
                exec.id,
                ExecutionState::Cancelled,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.cancel".into(),
                    code: "cancelled".into(),
                    message: "cancelled".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                Datetime::from_unix_secs(1_090),
            )
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 0);
        assert_eq!(mock.call_count(), 0);
    }

    #[test]
    fn tick_skips_new_occurrence_when_forbid_overlap_and_active_execution_exists() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        // ForbidOverlap policy (default in spec_with_retry helper).
        let (job, occ) = seed_pending_occurrence(&inmem);
        // Simulate a prior execution still in Pending state (as if
        // a previous tick is still awaiting dispatch or the last
        // attempt is mid-retry). Different occurrence-id than `occ`.
        let prior_occ_id = uuid::Uuid::now_v7();
        inmem
            .create_execution(prior_occ_id, job.id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();

        let report = dis.tick().unwrap();
        // The eligible occurrence should be Skipped, not dispatched.
        assert_eq!(report.occurrences_dispatched, 0);
        assert_eq!(mock.call_count(), 0);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Skipped);
    }

    #[test]
    fn tick_skips_occurrence_whose_job_is_deleted() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (job, occ) = seed_pending_occurrence(&inmem);
        // Delete the job — occurrence remains (retention would clean
        // it up eventually).
        inmem.delete_job(job.id, 1).unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 0);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Skipped);
    }

    // ---------------------------------------------------------------
    // Execution-timeout enforcement (spec §15)
    //
    // These tests exercise the tokio-bridged timeout path in
    // `invoke_target`. They must run on a multi-thread runtime
    // because `block_in_place` is only valid there. They also use
    // real time (no `start_paused = true`) because `spawn_blocking`
    // runs on a real OS thread with real `std::thread::sleep` — the
    // tokio virtual clock does not advance while a blocking task
    // holds a pool worker.
    // ---------------------------------------------------------------

    /// Dispatcher whose `dispatch` blocks for a fixed real-time
    /// duration before returning. Used to force the
    /// `execution_timeout` branch to elapse.
    struct SleepyDispatcher {
        calls: Mutex<usize>,
        sleep: std::time::Duration,
    }
    impl SleepyDispatcher {
        fn new(sleep: std::time::Duration) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(0),
                sleep,
            })
        }
        fn call_count(&self) -> usize {
            *self.calls.lock().unwrap()
        }
    }
    impl ProcedureDispatcher for SleepyDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[SqlValue],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            *self.calls.lock().unwrap() += 1;
            std::thread::sleep(self.sleep);
            Ok(ProcedureResult::Void)
        }
    }

    /// Seed a pending occurrence whose job carries a specific
    /// `execution_timeout`. Otherwise identical to
    /// `seed_pending_occurrence`.
    fn seed_pending_occurrence_with_execution_timeout(
        store: &InMemoryStore,
        execution_timeout: Option<crate::types::Duration>,
    ) -> (crate::types::Job, Occurrence) {
        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.policies.timeout.execution_timeout = execution_timeout;
        let job = store.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        (job, occ)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tick_dispatches_normally_when_no_execution_timeout() {
        // No timeout → the runtime-present path still uses the
        // direct-sync branch (no block_in_place). Verifies that
        // adding tokio to the picture doesn't regress the
        // pre-timeout behavior.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence_with_execution_timeout(&inmem, None);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tick_times_out_execution_when_target_exceeds_execution_timeout() {
        // Target sleeps 200ms; timeout is 50ms. Expect Expired
        // terminal on both execution and occurrence, no retry,
        // and the mock is observed to have been entered (started)
        // even though we timed out before it returned.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let sleeper = SleepyDispatcher::new(std::time::Duration::from_millis(200));
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            sleeper.clone() as Arc<dyn ProcedureDispatcher>,
        );

        let (_job, occ) = seed_pending_occurrence_with_execution_timeout(
            &inmem,
            Some(crate::types::Duration {
                seconds: 0,
                nanoseconds: 50_000_000,
            }),
        );

        // `tick` is sync; we're already on a multi-thread runtime,
        // so `block_in_place` inside `invoke_target` is valid.
        let report = dis.tick().unwrap();

        // The execution *started* — the target was invoked — but
        // the outer `tokio::time::timeout` fired first. Chronos
        // routes that to the Expired terminal, not Failed, and does
        // not schedule a retry.
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.retries_scheduled, 0);
        assert_eq!(
            report.executions_failed, 1,
            "timeouts count toward executions_failed for reporting",
        );
        assert_eq!(sleeper.call_count(), 1, "target must have been entered");

        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Expired);

        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1, "no retry created on timeout");
        assert_eq!(execs[0].state, ExecutionState::Expired);
        match &execs[0].result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.timeout");
                assert_eq!(err.code, "execution-timeout");
                assert!(!err.retryable);
            }
            other => panic!("expected timeout Failure result, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tick_completes_normally_when_target_finishes_within_execution_timeout() {
        // Target returns immediately; execution_timeout is 500ms
        // (comfortably larger than the near-instant mock). Verify
        // Success even though the runtime-present timeout branch
        // is exercised.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence_with_execution_timeout(
            &inmem,
            Some(crate::types::Duration {
                seconds: 0,
                nanoseconds: 500_000_000,
            }),
        );
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(report.executions_failed, 0);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    // ---------------------------------------------------------------
    // Cooperative cancellation (spec §15.3)
    // ---------------------------------------------------------------

    /// Seed a job + Pending occurrence scheduled far enough in the
    /// future that Phase-1 `scan_eligible_occurrences` will not touch
    /// it, plus a ready-now Pending execution that Phase-2 picks up.
    /// Returns `(job, occurrence, execution)`.
    fn seed_ready_execution_for_new_job(
        store: &InMemoryStore,
    ) -> (crate::types::Job, Occurrence, crate::types::Execution) {
        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "coop-cancel".into();
        let job = store.create_job(spec, creator(), now).unwrap();
        // Schedule the occurrence at t=9_000 so Phase-1 (which fires
        // at the vclock's t=1_100 in these tests) does not pick it up
        // and race with our Phase-2 exec.
        let sched = Datetime::from_unix_secs(9_000);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        // Ready-now execution: next_attempt_at = None → Phase-2 picks
        // it up immediately.
        let exec = store
            .create_execution(occ.id, job.id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();
        (job, occ, exec)
    }

    #[test]
    fn tick_skips_pre_invoke_when_execution_signalled_cancelled() {
        // Signal cancellation *before* the tick runs. The dispatcher
        // must observe the flag before invoking the target, record
        // Cancelled on both execution and occurrence, and never enter
        // the target's `dispatch`.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_cancellation_registry(Arc::clone(&registry));

        let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);

        // Pre-signal.
        assert!(registry.signal(exec.id), "first signal must return true");

        let report = dis.tick().unwrap();
        assert_eq!(
            mock.call_count(),
            0,
            "target must not be invoked when cancellation was signalled before tick",
        );
        assert_eq!(report.executions_failed, 1, "cancelled counts toward failed");
        assert_eq!(report.executions_succeeded, 0);

        let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(after_exec.state, ExecutionState::Cancelled);
        let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(after_occ.state, OccurrenceState::Cancelled);
        // End-of-execution clears the signal so the HashSet stays bounded.
        assert!(
            !registry.is_cancelled(exec.id),
            "dispatcher must clear the flag after handling",
        );
    }

    /// Dispatcher that, on `dispatch`, raises a cancellation signal
    /// against a pre-arranged execution-id and then returns Ok. This
    /// models "the target itself (or a peer) raised the cancel flag
    /// during the invocation" — exercises the post-invoke override.
    struct CancellingMidInvokeDispatcher {
        calls: Mutex<usize>,
        registry: Arc<crate::cancel::ChronosCancellationRegistry>,
        target_exec_id: ExecutionId,
    }
    impl CancellingMidInvokeDispatcher {
        fn new(
            registry: Arc<crate::cancel::ChronosCancellationRegistry>,
            target_exec_id: ExecutionId,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(0),
                registry,
                target_exec_id,
            })
        }
        fn call_count(&self) -> usize {
            *self.calls.lock().unwrap()
        }
    }
    impl ProcedureDispatcher for CancellingMidInvokeDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[SqlValue],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            *self.calls.lock().unwrap() += 1;
            self.registry.signal(self.target_exec_id);
            Ok(ProcedureResult::Void)
        }
    }

    #[test]
    fn tick_overrides_success_result_when_signalled_during_invocation() {
        // Target reports Success, but during the call the cancellation
        // flag was raised. The dispatcher's post-invoke check must
        // override the Success and record Cancelled instead. This is
        // the bookkeeping safety net for targets that don't cooperate
        // (or that raced their return past the flag).
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
        let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);
        let cancelling = CancellingMidInvokeDispatcher::new(Arc::clone(&registry), exec.id);
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            cancelling.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_cancellation_registry(Arc::clone(&registry));

        let report = dis.tick().unwrap();

        assert_eq!(
            cancelling.call_count(),
            1,
            "target must have been entered even though we signalled mid-flight",
        );
        assert_eq!(
            report.executions_succeeded, 0,
            "post-invoke override must prevent a Succeeded terminal",
        );
        assert_eq!(report.executions_failed, 1);

        let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(after_exec.state, ExecutionState::Cancelled);
        match &after_exec.result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.cancel");
                assert_eq!(err.code, "cancelled-cooperative");
                assert!(!err.retryable);
            }
            other => panic!("expected cooperative-cancel Failure, got {other:?}"),
        }
        let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(after_occ.state, OccurrenceState::Cancelled);
        // Clear happens end-of-execution, so the flag is not left set.
        assert!(!registry.is_cancelled(exec.id));
    }

    /// Dispatcher whose `dispatch` polls `context.cancel` in a tight
    /// loop and returns Ok as soon as the flag flips. Records how
    /// many polls it did so tests can assert the callee actually saw
    /// the flag change (rather than merely returning Ok before it
    /// was raised). Models a cooperative long-running callee.
    struct PollingCooperativeDispatcher {
        polls: Mutex<usize>,
        saw_cancel: Mutex<bool>,
        max_iterations: usize,
    }
    impl PollingCooperativeDispatcher {
        fn new(max_iterations: usize) -> Arc<Self> {
            Arc::new(Self {
                polls: Mutex::new(0),
                saw_cancel: Mutex::new(false),
                max_iterations,
            })
        }
        fn poll_count(&self) -> usize {
            *self.polls.lock().unwrap()
        }
        fn observed_cancel(&self) -> bool {
            *self.saw_cancel.lock().unwrap()
        }
    }
    impl ProcedureDispatcher for PollingCooperativeDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[SqlValue],
            context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            for _ in 0..self.max_iterations {
                *self.polls.lock().unwrap() += 1;
                if context.cancel.is_cancelled() {
                    *self.saw_cancel.lock().unwrap() = true;
                    // Return Ok so the dispatcher's post-invoke
                    // Success→Cancelled override fires — this is what
                    // spec §15.3 documents as the safety net for
                    // cooperative callees that opted in.
                    return Ok(ProcedureResult::Void);
                }
                // Small sleep so a cancel-from-another-thread has a
                // chance to land between polls.
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Ok(ProcedureResult::Void)
        }
    }

    #[test]
    fn callee_polling_context_cancel_observes_registry_signal_end_to_end() {
        // Integration: the dispatcher must actually thread the same
        // cancellation token into `InvocationContext.cancel` as it
        // binds into the registry. A callee that polls
        // `context.cancel` observes the flag as soon as the operator
        // raises it via the registry — no matter which side of the
        // token the raise happened on.
        //
        // Drive the cancel from a background thread so it lands
        // during the callee's poll loop rather than pre-invocation.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
        let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);

        // Callee polls up to 500 times × ~2ms; the cancel arrives
        // after ~25ms so the callee has entered the poll loop.
        let poller = PollingCooperativeDispatcher::new(500);
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            poller.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_cancellation_registry(Arc::clone(&registry));

        let registry_bg = Arc::clone(&registry);
        let exec_id = exec.id;
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            registry_bg.mark_cancel(exec_id);
        });

        let report = dis.tick().unwrap();
        canceller.join().unwrap();

        // The callee observed the flag via `context.cancel` — this is
        // THE property this test defends. Without token-through-context
        // wiring, the callee would poll all 500 iterations and return
        // Ok on its own.
        assert!(
            poller.observed_cancel(),
            "callee must have observed cancel via context.cancel — the token \
             was not threaded through the InvocationContext",
        );
        let polls = poller.poll_count();
        assert!(
            polls > 0 && polls < 500,
            "callee should have polled some but not all iterations; got {polls}",
        );

        // Dispatcher's post-invoke override — the callee returned Ok
        // (a Success outcome), but the token was raised. Chronos must
        // record Cancelled, not Succeeded.
        assert_eq!(report.executions_started, 1);
        assert_eq!(
            report.executions_succeeded, 0,
            "post-invoke override must map the Success to Cancelled",
        );
        assert_eq!(report.executions_failed, 1);

        let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(after_exec.state, ExecutionState::Cancelled);
        let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(after_occ.state, OccurrenceState::Cancelled);
        // End-of-execution unbind keeps the registry map bounded.
        assert!(!registry.is_cancelled(exec.id));
    }

    // -----------------------------------------------------------------
    // Audit emission — ADR-0015 §Consequences event 4:
    // revocation-triggered-blocking. Fires when a required grant is
    // missing/revoked at dispatch time and the checker denies.
    // -----------------------------------------------------------------

    /// In-memory [`AuditSink`] recorder mirroring the one in
    /// `procedures.rs::tests` — kept per-module to avoid a test-only
    /// public API on the crate.
    #[derive(Debug, Default)]
    struct RecorderSink(Mutex<Vec<AuditEvent>>);
    impl AuditSink for RecorderSink {
        fn record(&self, event: AuditEvent) -> wasmos_audit::AuditId {
            self.0.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }
    impl RecorderSink {
        fn events(&self) -> Vec<AuditEvent> {
            self.0.lock().unwrap().clone()
        }
    }

    #[test]
    fn tick_emits_execution_blocked_audit_event_when_checker_denies() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let sink = Arc::new(RecorderSink::default());
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(DenyingChecker {
            reason: "grant revoked mid-execution".into(),
        }))
        .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
        let (job, _occ) = seed_pending_occurrence(&inmem);

        // Trigger the dispatch — the checker denies and we expect
        // exactly one execution.blocked audit event with the
        // ADR-0016 §Field conventions shape.
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0, "denied dispatch must not reach target");

        let events = sink.events();
        assert_eq!(events.len(), 1, "one audit event per blocked execution");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.chronos.execution.blocked");
        assert_eq!(e.action, "block-execution");
        assert_eq!(
            e.outcome,
            Outcome::Denied,
            "revocation-triggered blocking is Denied, not Failure — \
             policy said no, per ADR-0016 §Field conventions",
        );
        // Subject is the job's delegated principal (identity.principal),
        // not the SqlService caller — the job identity is what the
        // authority checked and denied.
        assert_eq!(
            e.subject.as_deref(),
            Some("service:wasmos-chronos"),
            "subject must be the job's delegated principal, not the invoker",
        );
        assert_eq!(e.resource.as_deref(), Some("job:prod/job"));
        // Required fields per the emission-site contract.
        let exec_id_field = e.fields.iter().find(|f| f.key == "execution-id");
        assert!(exec_id_field.is_some(), "execution-id field is required");
        let cap_field = e
            .fields
            .iter()
            .find(|f| f.key == "required-capability")
            .expect("required-capability field is required");
        // For a service target the derived capability follows ADR-0012
        // grammar: wasmos:chronos/dispatch@target=<schema>/<procedure>.
        assert!(
            cap_field.value.starts_with("wasmos:chronos/dispatch@target="),
            "required-capability must be the derived ADR-0012 string, got {}",
            cap_field.value,
        );
        let reason = e.fields.iter().find(|f| f.key == "reason").unwrap();
        assert_eq!(reason.value, "grant-revoked-or-missing");
        // And the checker's message is carried along for operator context.
        let checker_msg = e.fields.iter().find(|f| f.key == "checker-message").unwrap();
        assert!(checker_msg.value.contains("grant revoked"));

        // Sanity: the job identity in seed_pending_occurrence is
        // wasmos-chronos + kind=Service, and the store transitioned the
        // occurrence to Blocked (pre-existing dispatcher behavior).
        let _ = job;
    }

    #[test]
    fn tick_does_not_emit_audit_when_checker_permits() {
        // Guardrail against over-emission (ADR-0016 §Field conventions
        // + task-brief §3 "Don't over-emit"): success-path dispatches
        // do NOT record an audit event. Audit is for evidentiary
        // deviation, not confirmation.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let sink = Arc::new(RecorderSink::default());
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(AllowingChecker))
        .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
        let (_job, _occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert!(
            sink.events().is_empty(),
            "permit path must not emit audit events; got {:?}",
            sink.events(),
        );
    }

    // -----------------------------------------------------------------
    // Metrics emission — ADR-0016 companion. Same denial site the
    // audit event fires from; verifies the counter's key shape and
    // that the permit path stays quiet (dashboards mirror audit).
    // -----------------------------------------------------------------

    /// In-memory [`DenialCounter`] recorder for the metrics tests.
    /// Kept module-local (same pattern as `RecorderSink` above) so the
    /// crate does not grow a test-only public API.
    #[derive(Debug, Default)]
    struct RecorderCounter(Mutex<Vec<wasmos_metrics::DenialKey>>);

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

    #[test]
    fn tick_bumps_execution_blocked_metric_when_checker_denies() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let counter = Arc::new(RecorderCounter::default());
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(DenyingChecker {
            reason: "grant expired".into(),
        }))
        .with_metrics(
            Arc::clone(&counter) as Arc<dyn wasmos_metrics::DenialCounter>,
            "acme-prod",
        );
        let (_job, _occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0);

        // Exactly one bump per blocked execution — matching the audit
        // event's one-per-blocked-execution shape. Key carries the
        // ADR-0016-aligned identity: kind + runtime-owned tenant +
        // derived dispatch capability + principal-kind of the job's
        // delegated identity (service:wasmos-chronos in the fixture).
        let keys = counter.keys();
        assert_eq!(keys.len(), 1, "one bump per blocked execution");
        assert_eq!(keys[0].kind, "wasmos.chronos.execution.blocked");
        assert_eq!(keys[0].tenant, "acme-prod");
        assert!(
            keys[0].capability.starts_with("wasmos:chronos/dispatch@target="),
            "capability must be the derived ADR-0012 string, got {}",
            keys[0].capability,
        );
        assert_eq!(keys[0].subject_kind.as_deref(), Some("service"));
    }

    #[test]
    fn tick_does_not_bump_metric_when_checker_permits() {
        // Regression guard: success-path dispatch must NOT bump the
        // counter. Same "err on NOT emitting" rule the audit tests use
        // — metrics track deviations, not confirmations.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let counter = Arc::new(RecorderCounter::default());
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(AllowingChecker))
        .with_metrics(
            Arc::clone(&counter) as Arc<dyn wasmos_metrics::DenialCounter>,
            "default",
        );
        let (_job, _occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert!(
            counter.keys().is_empty(),
            "permit path must not bump the denial counter; got {:?}",
            counter.keys(),
        );
    }

    // -----------------------------------------------------------------
    // ADR-0015 §Rollout S7 continuity-migration accept path
    // (`Dispatcher::resume_from_migration`).
    //
    // These tests cover the destination-side hand-off:
    //   * A ready-now migration inserts the SAME execution_id +
    //     attempt_number the source froze at, dispatches ONCE (not
    //     twice — the fresh-first-attempt code path with its
    //     `create_execution` call must not fire), and emits a
    //     `wasmos.chronos.execution.resumed` audit event.
    //   * A duplicate-delivered migration is a no-op on state (no
    //     second execution row, no second dispatch) but still emits an
    //     audit event with `duplicate = true` so operators can spot
    //     the redelivery.
    //   * A migration whose payload state is terminal is rejected up
    //     front — nothing to resume.
    // -----------------------------------------------------------------

    /// Build a `Dispatcher` + `InMemoryStore` + `MockDispatcher` triple
    /// with a pre-seeded job + occurrence, then simulate the source-
    /// side freeze: create an [`Execution`] on the source store,
    /// capture its (id, attempt_count), and drop the source store —
    /// the destination sees only the migration payload we hand back.
    ///
    /// Returns everything the resume tests need: the destination
    /// dispatcher, the destination store, the destination mock
    /// dispatcher (for call-count assertions), the recorder sink (for
    /// audit event assertions), and the migrated-execution snapshot.
    fn build_destination_and_migration_payload(
        cancel_requested: bool,
    ) -> (
        Dispatcher,
        Arc<InMemoryStore>,
        Arc<MockDispatcher>,
        Arc<RecorderSink>,
        ExecutionResumeRequest,
    ) {
        // Source side: build a store, seed the job + occurrence, and
        // create an execution "mid-flight".
        let source_store = Arc::new(InMemoryStore::new());
        let source_now = Datetime::from_unix_secs(1_000);
        let job = source_store
            .create_job(
                spec_with_retry(RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                }),
                creator(),
                source_now,
            )
            .unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Running, // source considered it dispatched
            created_at: source_now,
            coalesced_count: 1,
        };
        source_store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        // Third attempt in flight — the SAME number must survive the
        // migration boundary.
        let source_exec = source_store
            .create_execution(occ.id, job.id, /* attempt_count = */ 3, None, source_now)
            .unwrap();
        // Simulate the freeze: build the resume payload from the
        // source execution.
        let migration = ExecutionResumeRequest {
            execution_id: source_exec.id,
            occurrence_id: source_exec.occurrence_id,
            job_id: source_exec.job_id,
            attempt_number: source_exec.attempt_count,
            state: ExecutionState::Running,
            next_attempt_at: None,
            cancel_requested,
        };

        // Destination side: fresh store, but the same job + occurrence
        // must exist (the migration protocol assumes both replicas
        // materialised the parent rows through the leader/replication
        // path — the destination lookup mirrors that).
        let dest_store = Arc::new(InMemoryStore::new());
        dest_store
            .create_job(
                spec_with_retry(RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                }),
                creator(),
                source_now,
            )
            .unwrap();
        // The above create_job assigns a fresh JobId — but the
        // migration references the SOURCE job_id. Overwrite the
        // destination store to carry the source's job under the
        // source's id. Cheapest path: insert a job with the same
        // spec via a helper. InMemoryStore has no direct "insert with
        // id"; instead we build the destination store from scratch and
        // then splice the migrated ids into a matched occurrence /
        // job pair the destination looks up.
        //
        // Simpler: rebuild the destination pair with the SOURCE ids by
        // hand — no store surgery needed. We take the migration ids as
        // authoritative and materialise them directly on the
        // destination store's internal state via the public trait
        // methods (which we augment with a matching occurrence).
        let dest_store = Arc::new(InMemoryStore::new());
        // Rebuild job on destination with the SAME id by cheating
        // through a direct spec re-create then override id — the store
        // trait offers no `create_job_with_id`, so we settle for
        // matching the ids the migration carries via a fresh
        // materialise cycle keyed on the source ids.
        //
        // Concretely: re-materialise the occurrence under the
        // source's job_id + occurrence_id. `materialize_occurrences`
        // takes (job_id, revision, Vec<Occurrence>) and inserts each
        // occurrence with the id the caller supplies — so passing the
        // migrated ids preserves them. The store does not require the
        // parent job row to exist for `get_occurrence` to succeed;
        // `get_job` needs it, which is why we create a job first and
        // let the destination-side `get_job` on the migration's
        // `job_id` fall through to the InMemoryStore's create-then-
        // rewrite trick.
        //
        // Pragmatic fix: mint a fresh job on the destination and
        // rewrite the migration's job_id to that fresh id. That keeps
        // the accept-path invariants exercised (matching occurrence,
        // matching job) without requiring an insert-with-id extension
        // to the store trait.
        let dest_job = dest_store
            .create_job(
                spec_with_retry(RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                }),
                creator(),
                source_now,
            )
            .unwrap();
        let dest_occ_sched = sched;
        let dest_occ = Occurrence {
            id: occurrence_id(dest_job.id, 1, dest_occ_sched),
            job_id: dest_job.id,
            job_revision: 1,
            scheduled_at: dest_occ_sched,
            eligible_at: dest_occ_sched,
            deadline_at: None,
            state: OccurrenceState::Running,
            created_at: source_now,
            coalesced_count: 1,
        };
        dest_store
            .materialize_occurrences(dest_job.id, 1, vec![dest_occ.clone()], None)
            .unwrap();
        // Rewrite the migration to reference the destination's ids —
        // preserves execution_id + attempt_number verbatim (the
        // load-bearing S7 invariants) while side-stepping the
        // "insert-with-id" store gap.
        let migration = ExecutionResumeRequest {
            execution_id: migration.execution_id,
            occurrence_id: dest_occ.id,
            job_id: dest_job.id,
            attempt_number: migration.attempt_number,
            state: migration.state,
            next_attempt_at: migration.next_attempt_at,
            cancel_requested: migration.cancel_requested,
        };

        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let sink = Arc::new(RecorderSink::default());
        let dis = Dispatcher::with_default_config(
            dest_store.clone() as Arc<dyn ChronosStore>,
            vclock as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
        (dis, dest_store, mock, sink, migration)
    }

    #[test]
    fn resume_from_migration_preserves_execution_id_and_attempt_and_dispatches_once() {
        // Load-bearing S7 invariant: the destination dispatch uses the
        // SAME execution_id + attempt_number the source froze at, and
        // fires the target EXACTLY ONCE (not twice — the fresh
        // dispatch path with its create_execution UUID mint must not
        // race the resume path).
        let (dis, store, mock, sink, migration) =
            build_destination_and_migration_payload(/* cancel_requested = */ false);
        let migrated_exec_id = migration.execution_id;
        let migrated_attempt = migration.attempt_number;

        let report = dis
            .resume_from_migration(migration)
            .expect("resume_from_migration must succeed");

        // Report shape: one execution started, one succeeded, no
        // fresh occurrences dispatched (the accept path does not
        // walk `scan_eligible_occurrences`).
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(report.occurrences_dispatched, 0);
        assert_eq!(report.errors.len(), 0);

        // Target invoked exactly ONCE — dedup key held.
        assert_eq!(mock.call_count(), 1);

        // Destination store carries the SAME execution_id + attempt.
        let resumed = store
            .get_execution(migrated_exec_id)
            .unwrap()
            .expect("resumed execution must exist under the migrated id");
        assert_eq!(resumed.id, migrated_exec_id);
        assert_eq!(resumed.attempt_count, migrated_attempt);
        assert_eq!(resumed.state, ExecutionState::Succeeded);

        // The audit chain marks this as a resume, not a fresh
        // dispatch. Kind is stable — operator tooling greps for it.
        let resumed_events: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| e.kind == "wasmos.chronos.execution.resumed")
            .collect();
        assert_eq!(resumed_events.len(), 1);
        let event = &resumed_events[0];
        assert!(
            event.fields.iter().any(|kv| kv.key == "execution-id"
                && kv.value == migrated_exec_id.to_string()),
            "resume audit event must carry the migrated execution-id",
        );
        assert!(
            event.fields.iter().any(|kv| kv.key == "attempt-number"
                && kv.value == migrated_attempt.to_string()),
            "resume audit event must carry the migrated attempt-number",
        );
        assert!(
            event.fields.iter().any(|kv| kv.key == "duplicate" && kv.value == "false"),
            "first resume must set duplicate=false",
        );
    }

    #[test]
    fn resume_from_migration_is_idempotent_across_duplicate_delivery() {
        // Duplicate delivery of the same migration payload must NOT
        // insert a second execution row or dispatch a second time. It
        // MUST still audit the redelivery with duplicate=true so
        // operators can see it.
        let (dis, store, mock, sink, migration) =
            build_destination_and_migration_payload(/* cancel_requested = */ false);
        let migrated_exec_id = migration.execution_id;

        // First resume — normal dispatch.
        dis.resume_from_migration(migration.clone())
            .expect("first resume must succeed");
        assert_eq!(mock.call_count(), 1);

        // Second resume with the exact same payload — should no-op on
        // dispatch (the target is not called a second time).
        let report = dis
            .resume_from_migration(migration)
            .expect("duplicate resume must succeed (idempotent)");
        assert_eq!(
            report.executions_started, 0,
            "duplicate delivery must not count as a fresh dispatch",
        );
        assert_eq!(
            mock.call_count(),
            1,
            "duplicate delivery must NOT re-fire the target",
        );

        // Still exactly one execution row.
        let execs = store
            .list_executions_for_occurrence(
                store
                    .get_execution(migrated_exec_id)
                    .unwrap()
                    .unwrap()
                    .occurrence_id,
            )
            .unwrap();
        assert_eq!(
            execs.len(),
            1,
            "duplicate delivery must not create a second execution row",
        );

        // Audit chain: two resume events, first duplicate=false, second
        // duplicate=true. Operators see the redelivery without having
        // to diff store rows.
        let resumed: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| e.kind == "wasmos.chronos.execution.resumed")
            .collect();
        assert_eq!(resumed.len(), 2, "each resume must emit one audit event");
        let dup_flags: Vec<&str> = resumed
            .iter()
            .flat_map(|e| e.fields.iter())
            .filter(|kv| kv.key == "duplicate")
            .map(|kv| kv.value.as_str())
            .collect();
        assert_eq!(dup_flags, vec!["false", "true"]);
    }

    #[test]
    fn resume_from_migration_rejects_terminal_state() {
        // A migration whose state is terminal is a bug on the source —
        // there is nothing to resume. Reject up front with
        // `InvalidPolicy` so callers can distinguish this from a
        // transient store / network failure.
        let (dis, _store, _mock, _sink, mut migration) =
            build_destination_and_migration_payload(false);
        migration.state = ExecutionState::Succeeded;
        let err = dis
            .resume_from_migration(migration)
            .expect_err("terminal-state migration must be refused");
        assert!(
            matches!(err, SchedulerError::InvalidPolicy(_)),
            "expected InvalidPolicy, got {err:?}",
        );
    }
}
