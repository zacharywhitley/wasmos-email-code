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

use wasmos_audit::{AuditSink, NullAuditSink};
use wasmos_metrics::{DenialCounter, NullDenialCounter};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::ProcedureResult;

use wasmos_time::Clock;

use crate::cancel::ChronosCancellationRegistry;
use crate::store::ChronosStore;
use crate::types::{
    Datetime, ExecutionError, ExecutionId, ExecutionState, JobId, OccurrenceId, PrincipalRef,
    SchedulerError,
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

mod procedure_slot;
pub use procedure_slot::{
    new_procedure_dispatcher_slot, BootStubDispatcher, ProcedureDispatcherSlot,
};

mod target_seams;
pub use target_seams::{
    new_actor_target_dispatcher_slot, new_component_target_dispatcher_slot,
    ActorTargetDispatcher, ActorTargetDispatcherSlot, ComponentTargetDispatcher,
    ComponentTargetDispatcherSlot, NullActorTargetDispatcher, NullComponentTargetDispatcher,
    ACTOR_RUNTIME_UNAVAILABLE_CODE, COMPONENT_RUNTIME_UNAVAILABLE_CODE,
};

mod helpers;

mod prng;
use prng::SplitMix64;

mod invoke;
mod pipeline;

#[cfg(test)]
mod tests;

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

}
