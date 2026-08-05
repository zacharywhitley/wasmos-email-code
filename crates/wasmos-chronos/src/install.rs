//! One-call convenience wiring for embedders.
//!
//! Chronos ships as a set of components an embedder assembles by
//! hand — [`ChronosStore`], a [`Clock`], a [`ProcedureDispatcher`]
//! for CALL reach-back, the [`ChronosProcedureProvider`] and
//! [`ChronosProjectionProvider`] SQL surfaces, the [`Dispatcher`]
//! and [`Planner`] tick loops, plus the [`ChronosDriver`] that
//! periodically pumps them. Two of those wires — the shared
//! [`ChronosCancellationRegistry`] between provider and dispatcher,
//! and the shared [`ProcedureDispatcher`] the dispatcher uses to
//! call back into SqlService — are easy to forget, and forgetting
//! them silently degrades cooperative cancellation or breaks
//! service-target invocation entirely.
//!
//! [`install_all`] is the one-call convenience: hand it the three
//! caller-owned dependencies plus an [`InstallOptions`], and get
//! back a [`ChronosHandles`] carrying every piece the caller needs
//! to register with `SqlService` and hold for the process lifetime.
//! The shared registry and the dispatcher/procedure-provider
//! plumbing are wired internally.
//!
//! # Example
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_chronos::{install_all, InstallOptions};
//! use wasmos_chronos::store_sqlite::SqliteStore;
//! use wasmos_time::SystemClock;
//!
//! let store = Arc::new(SqliteStore::open("chronos.db")?);
//! let clock = Arc::new(SystemClock);
//! let procedure_dispatcher = sql_service.procedure_dispatcher();
//!
//! let handles = install_all(
//!     store,
//!     clock,
//!     procedure_dispatcher,
//!     InstallOptions::default(),
//! );
//!
//! sql_service.register_procedure_provider(handles.procedure_provider.clone());
//! sql_service.register_projection_provider(handles.projection_provider.clone());
//! // Keep `handles.driver` alive for the process lifetime; call
//! // `handles.driver.shutdown().await` on graceful shutdown.
//! ```

use std::sync::Arc;

use wasmos_audit::{AuditSink, NullAuditSink};
use wasmos_capability_authority::CapabilityAuthority;
use wasmos_metrics::{DenialCounter, NullDenialCounter};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::ProcedureProvider;
use wasmos_sql_types::projections::ProjectionProvider;
use wasmos_time::Clock;

use crate::cancel::ChronosCancellationRegistry;
use crate::dispatcher::{
    new_procedure_dispatcher_slot, ActorTargetDispatcher, ActorTargetDispatcherSlot,
    BootStubDispatcher, CapabilityChecker, ComponentTargetDispatcher,
    ComponentTargetDispatcherSlot, Dispatcher, DispatcherConfig, ProcedureDispatcherSlot,
};
use crate::driver::{ChronosDriver, DriverConfig};
use crate::leader::{new_leader_view_slot, LeaderView, LeaderViewSlot, NullLeaderView};
use crate::planner::{Planner, PlannerConfig};
use crate::procedures::ChronosProcedureProvider;
use crate::projections::ChronosProjectionProvider;
use crate::retention::{spawn_retention, RetentionCompactor, RetentionConfig, RetentionDriver};
use crate::store::ChronosStore;

/// Everything callers need after [`install_all`] returns.
///
/// The two providers register into a `SqlService`; the driver is
/// held for the process lifetime (drop or `shutdown().await` to
/// stop the ticks); the cancellation registry is exposed so
/// callers can build additional adapters — e.g. an admin CLI's
/// cancel-execution — against the same signal set the running
/// dispatcher polls.
pub struct ChronosHandles {
    /// Register on `SqlService::register_procedure_provider`.
    pub procedure_provider: Arc<dyn ProcedureProvider>,
    /// Register on `SqlService::register_projection_provider` (or
    /// equivalent — check the `SqlService` API when wiring).
    pub projection_provider: Arc<dyn ProjectionProvider>,
    /// The running async driver — hold onto it; drop or call
    /// [`ChronosDriver::shutdown`] to stop the ticks.
    pub driver: ChronosDriver,
    /// Shared cancellation registry, kept so callers can build
    /// additional adapters (e.g. an admin CLI's cancel-execution)
    /// against the same registry as the running Chronos.
    pub cancellation: Arc<ChronosCancellationRegistry>,
    /// Late-swap slot for the reach-back
    /// [`wasmos_sql_types::dispatcher::ProcedureDispatcher`].
    /// wasmos-runtime bootstrap calls
    /// [`ChronosHandles::set_procedure_dispatcher`] once the
    /// SqlService is up so Chronos's `service`-target invocations
    /// route through it instead of the boot stub. See
    /// [`ProcedureDispatcherSlot`] for the design rationale.
    pub procedure_dispatcher_slot: ProcedureDispatcherSlot,
    /// The running retention compactor task — hold onto it; drop
    /// or call [`RetentionDriver::shutdown`] to stop the periodic
    /// compaction ticks. Kept separate from [`ChronosDriver`] so a
    /// slow retention pass cannot delay planner/dispatcher ticks
    /// (see [`crate::retention`] module docs).
    pub retention_driver: RetentionDriver,
    /// Evidentiary audit sink — the same handle `install_all` wired
    /// into the procedure provider and the dispatcher for
    /// ADR-0015 §Consequences lifecycle emissions. Exposed so
    /// callers can share the sink with additional Chronos-adjacent
    /// components without re-plumbing it. If no sink was supplied
    /// via [`InstallOptions::audit_sink`] this is a
    /// [`NullAuditSink`] — see the field docs on the option for the
    /// production posture per ADR-0016.
    pub audit: Arc<dyn AuditSink>,
    /// Late-swap slot for the actor-target dispatcher (ADR-0015
    /// §Rollout S5). Callers with a runtime that attaches *after*
    /// Chronos is up call
    /// [`ChronosHandles::set_actor_dispatcher`] against this slot.
    /// Defaults to the [`crate::dispatcher::NullActorTargetDispatcher`]
    /// installed by `install_all` when
    /// [`InstallOptions::actor_dispatcher`] is `None`.
    pub actor_dispatcher_slot: ActorTargetDispatcherSlot,
    /// Late-swap slot for the component-target dispatcher. Symmetric
    /// with [`Self::actor_dispatcher_slot`].
    pub component_dispatcher_slot: ComponentTargetDispatcherSlot,
    /// Late-swap slot for the planner's leader-view gate (ADR-0015
    /// §Rollout S6(a)). Callers running under a replicated store
    /// (`wasmos-chronos-openraft-store`) call
    /// [`ChronosHandles::set_leader_view`] against this slot with a
    /// consensus-backed view; followers' planner ticks short-circuit
    /// before touching the store. Defaults to
    /// [`crate::leader::NullLeaderView`] installed by `install_all`
    /// when [`InstallOptions::leader_view`] is `None` — the
    /// single-node "always leader" posture.
    pub leader_view_slot: LeaderViewSlot,
}

impl ChronosHandles {
    /// Convenience wrapper around [`ProcedureDispatcherSlot`] — swap
    /// the reach-back dispatcher without unwrapping the mutex by
    /// hand. Boot code calls this after the SqlService is
    /// constructed and can serve as the reach-back target.
    pub fn set_procedure_dispatcher(&self, new: Arc<dyn ProcedureDispatcher>) {
        let mut slot = self
            .procedure_dispatcher_slot
            .lock()
            .expect("chronos procedure-dispatcher slot poisoned");
        *slot = new;
    }

    /// Convenience wrapper around [`ActorTargetDispatcherSlot`] —
    /// swap the actor-target dispatcher without unwrapping the mutex
    /// by hand. Boot code that attaches an actor runtime after
    /// Chronos is up (e.g. once girder is composed into the
    /// deployment) calls this once the runtime is ready.
    pub fn set_actor_dispatcher(&self, new: Arc<dyn ActorTargetDispatcher>) {
        let mut slot = self
            .actor_dispatcher_slot
            .lock()
            .expect("chronos actor-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Convenience wrapper around
    /// [`ComponentTargetDispatcherSlot`] — symmetric with
    /// [`Self::set_actor_dispatcher`].
    pub fn set_component_dispatcher(&self, new: Arc<dyn ComponentTargetDispatcher>) {
        let mut slot = self
            .component_dispatcher_slot
            .lock()
            .expect("chronos component-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Convenience wrapper around [`LeaderViewSlot`] — swap the
    /// planner's leader-gate view without unwrapping the mutex by
    /// hand. Boot code running under a replicated store
    /// (`wasmos-chronos-openraft-store`) calls this once the raft
    /// node's `is_leader` signal is wired up (see
    /// `openraft_leader_view` in that crate). Every subsequent
    /// planner tick reads the swapped-in view via a short-lived lock.
    pub fn set_leader_view(&self, new: Arc<dyn LeaderView>) {
        let mut slot = self
            .leader_view_slot
            .lock()
            .expect("chronos leader-view slot poisoned");
        *slot = new;
    }
}

impl std::fmt::Debug for ChronosHandles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosHandles")
            .field("driver", &self.driver)
            .finish_non_exhaustive()
    }
}

/// Optional wiring per install. Every field falls back to a
/// component-default when `None`, so the common case is
/// [`InstallOptions::default`].
#[derive(Default)]
pub struct InstallOptions {
    /// Dispatcher config (defaults to [`DispatcherConfig::default`]).
    pub dispatcher: Option<DispatcherConfig>,
    /// Planner config (defaults to [`PlannerConfig::default`]).
    pub planner: Option<PlannerConfig>,
    /// Driver config (defaults to [`DriverConfig::default`]).
    pub driver: Option<DriverConfig>,
    /// Optional capability checker for dispatch-time enforcement.
    /// Absent means every dispatch passes the (missing) gate — the
    /// same behavior as [`Dispatcher::new`] without
    /// [`Dispatcher::with_checker`].
    pub checker: Option<Arc<dyn CapabilityChecker>>,
    /// Optional [`CapabilityAuthority`] the projection provider
    /// consults for row-level authorization (ADR-0015 §Consequences
    /// follow-up, post-S7). Absent means the projection provider
    /// exposes every row to every caller — the pre-S7 permissive
    /// posture. Only the projection provider is wired against this
    /// authority; the procedure provider goes through the SqlService's
    /// central CALL-time check instead. See
    /// [`ChronosProjectionProvider::with_authority`] for the
    /// row-level semantics.
    pub projection_authority: Option<Arc<CapabilityAuthority>>,
    /// Retention compactor config (defaults to
    /// [`RetentionConfig::default`] — 1h per Chronos spec §42).
    pub retention: Option<RetentionConfig>,
    /// Sink for evidentiary events (job lifecycle,
    /// revocation-triggered-blocking). If `None`, a [`NullAuditSink`]
    /// is wired with a WARN on first record — matches the pre-audit
    /// shape but is not suitable for production per ADR-0016
    /// §Fail-closed posture. Runtime bootstrap (Phase 3) supplies a
    /// real sink at startup.
    pub audit_sink: Option<Arc<dyn AuditSink>>,
    /// Aggregate denial counter for
    /// `wasmos.chronos.execution.blocked` bumps at the dispatcher's
    /// deny path. Wired paired with [`Self::tenant`] — the counter
    /// carries the tenant on every keyed row so operators can pivot
    /// dashboards without walking the audit chain. `None` installs a
    /// [`NullDenialCounter`]; runtime bootstrap supplies the shared
    /// [`wasmos_metrics::InMemoryDenialCounter`].
    pub metrics: Option<Arc<dyn DenialCounter>>,
    /// Runtime-owned tenant string stamped onto every metric bump.
    /// Matches the value the audit stream-id derivation uses so audit
    /// and metrics rows for the same denial site agree on tenant.
    /// `None` collapses to the empty string in the wire form, which
    /// is honest for the pre-provisioning boot path — production
    /// wiring always supplies a real value.
    pub tenant: Option<String>,
    /// Actor-target dispatcher (ADR-0015 §Rollout S5). Absent means
    /// the dispatcher is constructed with the default
    /// [`crate::dispatcher::NullActorTargetDispatcher`], which
    /// returns a stable `chronos.actor / actor-runtime-unavailable`
    /// `ExecutionError` for every actor-target job. Embedders that
    /// have a real actor runtime available at Chronos-boot supply
    /// their backend here; embedders that need the runtime to attach
    /// *after* Chronos is up leave this `None` and late-swap via
    /// [`crate::dispatcher::Dispatcher::set_actor_dispatcher`] against
    /// the returned [`ChronosHandles::actor_dispatcher_slot`].
    pub actor_dispatcher: Option<Arc<dyn ActorTargetDispatcher>>,
    /// Component-target dispatcher (ADR-0015 §Rollout S5). Symmetric
    /// with [`Self::actor_dispatcher`].
    pub component_dispatcher: Option<Arc<dyn ComponentTargetDispatcher>>,
    /// Planner leader-view gate (ADR-0015 §Rollout S6(a)). Absent
    /// means the planner is wired with a
    /// [`crate::leader::NullLeaderView`], which always reports leader
    /// — the single-node "always run the tick" posture. Callers
    /// running under a replicated store
    /// (`wasmos-chronos-openraft-store`) that has already booted at
    /// Chronos-boot supply the consensus-backed view here; callers
    /// whose consensus backend attaches *after* Chronos leave this
    /// `None` and late-swap via
    /// [`ChronosHandles::set_leader_view`] against the returned
    /// [`ChronosHandles::leader_view_slot`].
    pub leader_view: Option<Arc<dyn LeaderView>>,
}

impl std::fmt::Debug for InstallOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallOptions")
            .field("dispatcher", &self.dispatcher)
            .field("planner", &self.planner)
            .field("driver", &self.driver)
            .field("checker", &self.checker.as_ref().map(|_| "<checker>"))
            .field(
                "projection_authority",
                &self.projection_authority.as_ref().map(|_| "<attached>"),
            )
            .field("retention", &self.retention)
            .field(
                "audit_sink",
                &self.audit_sink.as_ref().map(|_| "<attached>"),
            )
            .field("metrics", &self.metrics.as_ref().map(|_| "<attached>"))
            .field("tenant", &self.tenant)
            .field(
                "actor_dispatcher",
                &self.actor_dispatcher.as_ref().map(|_| "<attached>"),
            )
            .field(
                "component_dispatcher",
                &self.component_dispatcher.as_ref().map(|_| "<attached>"),
            )
            .field(
                "leader_view",
                &self.leader_view.as_ref().map(|_| "<attached>"),
            )
            .finish()
    }
}

/// Wire and spawn Chronos in one call.
///
/// Constructs a shared [`ChronosCancellationRegistry`], builds the
/// [`ChronosProcedureProvider`] + [`ChronosProjectionProvider`] +
/// [`Dispatcher`] + [`Planner`], spawns the async firing
/// [`ChronosDriver`] on the current tokio runtime, and returns
/// [`ChronosHandles`] carrying everything the caller needs to
/// register with `SqlService` and hold for the process lifetime.
///
/// The registry is shared between the procedure provider (which
/// writes signals on `cancel-execution`) and the dispatcher (which
/// polls signals around each invocation). Wiring it here — rather
/// than expecting each embedder to remember — is the point of this
/// helper.
///
/// # Panics
///
/// If called outside a tokio runtime context —
/// [`ChronosDriver::spawn`] requires
/// [`tokio::runtime::Handle::current`].
#[must_use]
pub fn install_all(
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
    options: InstallOptions,
) -> ChronosHandles {
    let cancellation = Arc::new(ChronosCancellationRegistry::new());

    // Audit sink — caller-supplied or the [`NullAuditSink`] fallback
    // per the field docs on [`InstallOptions::audit_sink`]. The same
    // handle is threaded into the procedure provider (for job-
    // lifecycle emissions) and the dispatcher (for the revocation-
    // triggered-blocking emission) so every ADR-0015 §Consequences
    // event routes through a single sink.
    let audit: Arc<dyn AuditSink> = options
        .audit_sink
        .unwrap_or_else(|| Arc::new(NullAuditSink::new()));

    // Metrics counter + tenant — caller-supplied or the fail-open
    // [`NullDenialCounter`] fallback. Only the dispatcher consumes
    // the counter today (the `wasmos.chronos.execution.blocked` bump
    // paired with the audit emission above); when Chronos grows
    // additional denial sites (spec §Governance revocation-triggered
    // termination, e.g.) they thread through the same handle. Tenant
    // is the runtime-owned string every Chronos denial gets stamped
    // with — matches the audit stream-id tenant so operator queries
    // pivot on one identity across both surfaces.
    let metrics: Arc<dyn DenialCounter> = options
        .metrics
        .unwrap_or_else(|| Arc::new(NullDenialCounter::new()));
    let tenant = options.tenant.unwrap_or_default();

    // Procedure provider — new_with_registry so it shares the
    // registry with the dispatcher, closing the cooperative-cancel
    // loop that a plain `new` would silently break.
    let procedure_provider: Arc<dyn ProcedureProvider> = Arc::new(
        ChronosProcedureProvider::new_with_registry_and_audit(
            Arc::clone(&store),
            Arc::clone(&clock),
            Arc::clone(&cancellation),
            Arc::clone(&audit),
        ),
    );

    // Projection provider — read surface, independent of the
    // registry/dispatcher plumbing. Optionally wired against a
    // caller-supplied CapabilityAuthority for row-level auth
    // (ADR-0015 §Consequences follow-up, post-S7). Absent means
    // permissive — the pre-S7 posture.
    let mut projection = ChronosProjectionProvider::new(Arc::clone(&store));
    if let Some(authority) = options.projection_authority {
        projection = projection.with_authority(authority);
    }
    let projection_provider: Arc<dyn ProjectionProvider> = Arc::new(projection);

    // Dispatcher — same shared registry, optional caller-supplied
    // capability checker. The reach-back dispatcher lives in a
    // shared slot so wasmos-runtime bootstrap can late-swap it
    // after build_service_graph (see `ProcedureDispatcherSlot`).
    let procedure_dispatcher_slot = new_procedure_dispatcher_slot(procedure_dispatcher);
    let mut dispatcher = Dispatcher::new_with_slot(
        Arc::clone(&store),
        Arc::clone(&clock),
        Arc::clone(&procedure_dispatcher_slot),
        options.dispatcher.unwrap_or_default(),
    )
    .with_cancellation_registry(Arc::clone(&cancellation))
    .with_audit_sink(Arc::clone(&audit))
    .with_metrics(Arc::clone(&metrics), tenant.clone());
    if let Some(checker) = options.checker {
        dispatcher = dispatcher.with_checker(checker);
    }
    // ADR-0015 §Rollout S5: actor + component target dispatch seams.
    // Absent an embedder-supplied backend the dispatcher retains its
    // default `NullActor/ComponentTargetDispatcher` set in
    // `Dispatcher::new_with_slot`.
    if let Some(actor) = options.actor_dispatcher {
        dispatcher = dispatcher.with_actor_dispatcher(actor);
    }
    if let Some(component) = options.component_dispatcher {
        dispatcher = dispatcher.with_component_dispatcher(component);
    }
    // Capture the slots BEFORE moving the dispatcher into an Arc so
    // ChronosHandles can expose them for late-swap wiring
    // (symmetric with `procedure_dispatcher_slot`). Cheap Arc clones.
    let actor_dispatcher_slot = dispatcher.actor_dispatcher_slot();
    let component_dispatcher_slot = dispatcher.component_dispatcher_slot();
    let dispatcher = Arc::new(dispatcher);

    // Planner — pure store + clock consumer, plus a leader-view
    // slot (ADR-0015 §S6(a)) so followers under a replicated store
    // no-op instead of firing rejected writes at the raft actor.
    // Slot is shared with `ChronosHandles::leader_view_slot` so
    // late-swap (e.g. runtime bootstrap attaching the raft-backed
    // view) reaches this planner without reconstruction.
    let leader_view_slot: LeaderViewSlot = new_leader_view_slot(
        options
            .leader_view
            .unwrap_or_else(|| Arc::new(NullLeaderView) as Arc<dyn LeaderView>),
    );
    let planner = Arc::new(
        Planner::new(
            Arc::clone(&store),
            Arc::clone(&clock),
            options.planner.unwrap_or_default(),
        )
        .with_leader_view_slot(Arc::clone(&leader_view_slot)),
    );

    // Retention compactor — separate tokio task so a slow retention
    // pass cannot delay planner/dispatcher ticks. See
    // `crate::retention` module docs.
    let compactor = Arc::new(RetentionCompactor::new(
        Arc::clone(&store),
        Arc::clone(&clock),
    ));

    // Driver — spawns on the current tokio runtime. Panics here
    // (no ambient runtime) are documented in the fn-level `# Panics`.
    let driver = ChronosDriver::spawn(
        planner,
        dispatcher,
        options.driver.unwrap_or_default(),
    );

    let retention_driver = spawn_retention(
        compactor,
        options.retention.unwrap_or_default(),
    );

    ChronosHandles {
        procedure_provider,
        projection_provider,
        driver,
        cancellation,
        procedure_dispatcher_slot,
        retention_driver,
        audit,
        actor_dispatcher_slot,
        component_dispatcher_slot,
        leader_view_slot,
    }
}

/// Same as [`install_all`] but installs a [`BootStubDispatcher`] as
/// the reach-back dispatcher. Boot code that has a chicken-and-egg
/// ordering (SqlService doesn't exist until Chronos's providers are
/// registered) uses this + late-swaps via
/// [`ChronosHandles::set_procedure_dispatcher`] after the SqlService
/// is built. Until the swap lands, every `service`-target
/// invocation returns [`wasmos_sql_types::procedures::ProcedureError::Internal`]
/// with a "not yet attached" message — matches wasmos-scheduler's
/// stub behavior.
///
/// # Panics
///
/// Same conditions as [`install_all`] — requires an ambient tokio
/// runtime.
#[must_use]
pub fn install_all_late_dispatcher(
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    options: InstallOptions,
) -> ChronosHandles {
    install_all(store, clock, Arc::new(BootStubDispatcher), options)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;
    use std::time::Duration;

    use wasmos_sql_types::dispatcher::ProcedureDispatcher;
    use wasmos_sql_types::procedures::{
        InvocationContext, ProcedureError, ProcedureResult,
    };
    use wasmos_sql_types::value::Value;
    use wasmos_time::VirtualClock;

    use crate::store::{ChronosStore, InMemoryStore};
    use crate::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy,
        ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy,
        Occurrence, OccurrenceState, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget,
        TimeoutPolicy,
    };

    /// Minimal `ProcedureDispatcher` that records nothing and always
    /// succeeds — sufficient for tests that never actually let the
    /// driver tick a real dispatch.
    #[derive(Debug, Default)]
    struct MockDispatcher;

    impl ProcedureDispatcher for MockDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[Value],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            Ok(ProcedureResult::Void)
        }
    }

    fn caller_ctx() -> InvocationContext {
        InvocationContext {
            principal: "operator".into(),
            capabilities: vec!["wasmos:chronos/admin".into()],
            correlation_id: "corr-install-test".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn valid_spec() -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "install-helper".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_060),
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
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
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

    /// Build a fresh install with an in-memory store + virtual clock +
    /// mock dispatcher, driver periods pushed out so background ticks
    /// don't race the test body.
    fn install_for_test() -> (Arc<InMemoryStore>, Arc<VirtualClock>, ChronosHandles) {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let procedure_dispatcher: Arc<dyn ProcedureDispatcher> = Arc::new(MockDispatcher);
        let handles = install_all(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            procedure_dispatcher,
            InstallOptions {
                // Long periods so the driver stays parked in its
                // `sleep_until` and doesn't race the test assertions.
                driver: Some(DriverConfig {
                    planner_period: Duration::from_hours(1),
                    dispatcher_period: Duration::from_hours(1),
                }),
                ..InstallOptions::default()
            },
        );
        (store, clock, handles)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_wires_provider_dispatcher_and_driver() {
        let (_store, _clock, handles) = install_for_test();

        // Providers and registry are non-null Arc handles — the
        // Arc::strong_count check would be meaningless (we hold the
        // Arc ourselves), so instead assert the observable surface:
        // each provider reports the expected Chronos schema.
        let procs = handles.procedure_provider.procedures();
        assert!(
            !procs.is_empty(),
            "procedure provider must expose Chronos procedures",
        );
        assert!(
            procs.iter().any(|p| p.procedure_name == "cancel-execution"),
            "procedure provider must expose cancel-execution",
        );

        let schemas = handles.projection_provider.schemas();
        assert!(
            schemas.iter().any(|s| s.schema_name == "wasmos.chronos"),
            "projection provider must expose wasmos.chronos schema",
        );

        // Driver metrics snapshot works — driver task is alive.
        let metrics = handles.driver.metrics();
        assert_eq!(metrics.planner_errors, 0);
        assert_eq!(metrics.dispatcher_errors, 0);

        // Shutdown completes cleanly within a bounded time. Long
        // periods above mean this races the pending sleeps.
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            handles.driver.shutdown(),
        )
        .await;
        assert!(
            matches!(outcome, Ok(Ok(()))),
            "driver.shutdown() should complete cleanly: {outcome:?}",
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_with_projection_authority_wires_it_through() {
        // When `InstallOptions.projection_authority` is set, the
        // projection provider `install_all` returns must enforce the
        // caller's namespace grant on `wasmos.chronos.jobs` — i.e.
        // the authority must reach the projection scan path via the
        // helper's wiring, not just live as a bag object on the
        // options struct.
        use wasmos_capability::CapabilityId as AuthCapabilityId;
        use wasmos_capability_authority::{
            CapabilityAuthority as Auth, Constraint as AuthConstraint,
            GenesisPolicy, Grant, Principal as AuthPrincipal, SqliteGrantStore,
        };
        use wasmos_sql_types::projections::ScanRequest;

        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let procedure_dispatcher: Arc<dyn ProcedureDispatcher> = Arc::new(MockDispatcher);

        // Seed an authority with a single grant scoped to
        // namespace=prod for user:frank.
        let grant = Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: AuthPrincipal::user("frank"),
            capability: AuthCapabilityId::new("wasmos:chronos/read").unwrap(),
            constraints: vec![AuthConstraint::new(
                "namespace",
                serde_json::Value::String("prod".into()),
            )],
            expires_at: None,
            granted_by: AuthPrincipal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let grant_store: Arc<dyn wasmos_capability_authority::GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let authority: Arc<Auth> = Arc::new(
            Auth::open(grant_store, GenesisPolicy::Config(vec![grant])).unwrap(),
        );

        let handles = install_all(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            procedure_dispatcher,
            InstallOptions {
                driver: Some(DriverConfig {
                    planner_period: Duration::from_hours(1),
                    dispatcher_period: Duration::from_hours(1),
                }),
                projection_authority: Some(Arc::clone(&authority)),
                ..InstallOptions::default()
            },
        );

        // Seed two jobs — one in `prod`, one in `staging`.
        let mut prod_spec = valid_spec();
        prod_spec.namespace = "prod".into();
        prod_spec.name = "prod-job".into();
        let mut staging_spec = valid_spec();
        staging_spec.namespace = "staging".into();
        staging_spec.name = "staging-job".into();
        store
            .create_job(prod_spec, creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .create_job(staging_spec, creator(), Datetime::from_unix_secs(1_000))
            .unwrap();

        // Scan as user:frank via the installed projection provider —
        // must see only the prod row.
        let req = ScanRequest {
            schema_name: "wasmos.chronos".into(),
            relation_name: "jobs".into(),
            filter: None,
            limit: None,
            principal: "user:frank".into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        };
        let rows = handles
            .projection_provider
            .scan(&req)
            .expect("scan should succeed");
        assert_eq!(
            rows.rows.len(),
            1,
            "install_all's projection provider must apply the row-level auth wired via projection_authority; got {} rows",
            rows.rows.len(),
        );
        // Column 1 is `namespace`, column 2 is `name`.
        assert_eq!(rows.rows[0].columns[1], Value::String("prod".into()));
        assert_eq!(rows.rows[0].columns[2], Value::String("prod-job".into()));

        let _ = handles.driver.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_exposes_actor_and_component_dispatcher_slots() {
        // ADR-0015 §Rollout S5 exit criterion: `install_all` exposes
        // the actor + component dispatcher slots on
        // [`ChronosHandles`] so wasmos-runtime bootstrap can
        // late-swap real backends (once girder is composed into the
        // deployment) without reconstructing Chronos. Absent an
        // installed backend the default null dispatchers ship, and
        // the helper on `ChronosHandles` swaps them in place.
        use crate::dispatcher::{
            ActorTargetDispatcher, ComponentTargetDispatcher, NullActorTargetDispatcher,
            NullComponentTargetDispatcher,
        };
        use crate::types::{
            ActorTarget, ArgumentEncoding, ComponentReference, ComponentTarget, PlacementPolicy,
        };
        use std::sync::Mutex;
        use wasmos_sql_types::procedures::{
            InvocationContext as PInvocationContext, ProcedureResult as PProcedureResult,
        };
        use wasmos_sql_types::CancelToken;

        struct RecordingActor(Mutex<Vec<String>>);
        impl ActorTargetDispatcher for RecordingActor {
            fn dispatch(
                &self,
                target: &ActorTarget,
                _ctx: &PInvocationContext,
                _policy: &PlacementPolicy,
            ) -> Result<PProcedureResult, crate::types::ExecutionError> {
                self.0.lock().unwrap().push(target.actor.clone());
                Ok(PProcedureResult::Void)
            }
        }
        struct RecordingComponent(Mutex<Vec<String>>);
        impl ComponentTargetDispatcher for RecordingComponent {
            fn dispatch(
                &self,
                target: &ComponentTarget,
                _ctx: &PInvocationContext,
                _policy: &PlacementPolicy,
            ) -> Result<PProcedureResult, crate::types::ExecutionError> {
                self.0.lock().unwrap().push(target.function_name.clone());
                Ok(PProcedureResult::Void)
            }
        }

        let (_store, _clock, handles) = install_for_test();

        // 1. Default: null dispatchers in place — verify by
        //    inspecting a synthetic direct dispatch through the slot.
        {
            let slot = handles.actor_dispatcher_slot.lock().unwrap();
            let ctx = PInvocationContext {
                principal: "test".into(),
                capabilities: vec![],
                correlation_id: "c".into(),
                operation_id: None,
                cancel: CancelToken::default(),
            };
            let target = ActorTarget {
                actor: "a".into(),
                message_type: "M".into(),
                payload: vec![],
                argument_encoding: ArgumentEncoding::Json,
            };
            let policy = PlacementPolicy::default();
            let err = slot
                .dispatch(&target, &ctx, &policy)
                .expect_err("null default must fail");
            assert_eq!(err.domain, "chronos.actor");
        }

        // 2. Late-swap actor dispatcher via ChronosHandles helper.
        let actor_rec = Arc::new(RecordingActor(Mutex::new(Vec::new())));
        handles.set_actor_dispatcher(Arc::clone(&actor_rec) as Arc<dyn ActorTargetDispatcher>);
        {
            let slot = handles.actor_dispatcher_slot.lock().unwrap();
            let ctx = PInvocationContext {
                principal: "test".into(),
                capabilities: vec![],
                correlation_id: "c".into(),
                operation_id: None,
                cancel: CancelToken::default(),
            };
            let target = ActorTarget {
                actor: "worker-9".into(),
                message_type: "Ping".into(),
                payload: vec![],
                argument_encoding: ArgumentEncoding::Json,
            };
            let policy = PlacementPolicy::default();
            slot.dispatch(&target, &ctx, &policy)
                .expect("swapped dispatcher must succeed");
        }
        assert_eq!(actor_rec.0.lock().unwrap().as_slice(), &["worker-9".to_string()]);

        // 3. Late-swap component dispatcher likewise.
        let comp_rec = Arc::new(RecordingComponent(Mutex::new(Vec::new())));
        handles.set_component_dispatcher(
            Arc::clone(&comp_rec) as Arc<dyn ComponentTargetDispatcher>,
        );
        {
            let slot = handles.component_dispatcher_slot.lock().unwrap();
            let ctx = PInvocationContext {
                principal: "test".into(),
                capabilities: vec![],
                correlation_id: "c".into(),
                operation_id: None,
                cancel: CancelToken::default(),
            };
            let target = ComponentTarget {
                component: ComponentReference::InstalledName("x".into()),
                interface_name: "w:x/y".into(),
                function_name: "boot".into(),
                interface_hash: None,
                arguments: vec![],
                argument_encoding: ArgumentEncoding::Json,
            };
            let policy = PlacementPolicy::default();
            slot.dispatch(&target, &ctx, &policy)
                .expect("swapped dispatcher must succeed");
        }
        assert_eq!(comp_rec.0.lock().unwrap().as_slice(), &["boot".to_string()]);

        // Silence unused-import warning if the compiler stops using
        // these types after refactoring — the crate exports remain
        // the intended surface.
        let _null_actor: NullActorTargetDispatcher = NullActorTargetDispatcher;
        let _null_component: NullComponentTargetDispatcher = NullComponentTargetDispatcher;

        let _ = handles.driver.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_shares_cancellation_registry_between_provider_and_dispatcher() {
        // The key invariant: `cancel-execution` on the procedure
        // provider raises a signal in the *same* registry the
        // dispatcher (and any external cooperator) polls.
        // Without the shared-registry wiring in `install_all`,
        // provider and dispatcher would each own a private registry
        // and the cooperative path would silently no-op.
        let (store, _clock, handles) = install_for_test();

        // Seed a Running execution: create a job, materialize an
        // occurrence, create an execution, mark it Running.
        let job = store
            .create_job(valid_spec(), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        let occ = Occurrence {
            id: occ_id,
            job_id: job.id,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(1_050),
            eligible_at: Datetime::from_unix_secs(1_050),
            deadline_at: None,
            state: OccurrenceState::Running,
            created_at: Datetime::from_unix_secs(1_000),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ], None)
            .unwrap();
        let exec = store
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();
        store
            .mark_execution_running(exec.id, Datetime::from_unix_secs(1_060))
            .unwrap();

        // Pre-condition: the shared registry does not yet carry a
        // signal for this execution.
        assert!(
            !handles.cancellation.is_cancelled(exec.id),
            "registry must start clean for this execution",
        );

        // Route cancel-execution through the returned procedure
        // provider — the exact call path an embedder would use.
        handles
            .procedure_provider
            .invoke(
                "cancel-execution",
                &[Value::String(exec.id.to_string())],
                &caller_ctx(),
            )
            .expect("cancel-execution should succeed");

        // Post-condition: the shared registry now carries the signal.
        // Because `install_all` wired one registry into both the
        // provider (writer) and the dispatcher (reader), the
        // dispatcher's pre-invoke check would catch this on its next
        // tick — the very safety-net wiring this helper exists to
        // guarantee.
        assert!(
            handles.cancellation.is_cancelled(exec.id),
            "cancel-execution via the installed provider must be visible \
             through handles.cancellation — shared-registry wiring is broken \
             if this fails",
        );

        // Clean shutdown so the tokio task doesn't linger.
        let _ = handles.driver.shutdown().await;
    }

    /// `ProcedureDispatcher` that records the schema/procedure of
    /// every call it receives, so the late-swap test can prove the
    /// dispatcher post-swap goes to the new impl.
    #[derive(Debug, Default)]
    struct RecordingDispatcher {
        calls: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl ProcedureDispatcher for RecordingDispatcher {
        fn dispatch(
            &self,
            schema: &str,
            procedure: &str,
            _arguments: &[Value],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            self.calls
                .lock()
                .expect("recording dispatcher poisoned")
                .push((schema.to_string(), procedure.to_string()));
            Ok(ProcedureResult::Void)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_late_dispatcher_starts_with_boot_stub() {
        // install_all_late_dispatcher wires BootStubDispatcher until
        // the caller swaps in the real one. Verify:
        // (a) install returns handles with the slot populated,
        // (b) the slot's initial dispatcher fails as the stub would
        //     (Internal error, "not yet attached" message).
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let handles = install_all_late_dispatcher(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            InstallOptions {
                driver: Some(DriverConfig {
                    planner_period: Duration::from_hours(1),
                    dispatcher_period: Duration::from_hours(1),
                }),
                ..InstallOptions::default()
            },
        );
        let ctx = caller_ctx();
        let stub = handles
            .procedure_dispatcher_slot
            .lock()
            .unwrap()
            .clone();
        let err = stub
            .dispatch("wasmos.components", "start", &[], &ctx)
            .expect_err("BootStubDispatcher must not succeed");
        match err {
            ProcedureError::Internal(msg) => {
                assert!(msg.contains("not yet attached"), "unexpected message: {msg}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
        let _ = handles.driver.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_procedure_dispatcher_swaps_the_reach_back_target() {
        // Swap in a RecordingDispatcher via
        // handles.set_procedure_dispatcher(...) and verify the slot
        // now returns that impl. Direct-slot read to avoid needing
        // the driver to actually tick (multi_thread + long-period
        // configs above keep the driver parked).
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let handles = install_all_late_dispatcher(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            InstallOptions {
                driver: Some(DriverConfig {
                    planner_period: Duration::from_hours(1),
                    dispatcher_period: Duration::from_hours(1),
                }),
                ..InstallOptions::default()
            },
        );

        let recorder = Arc::new(RecordingDispatcher::default());
        handles.set_procedure_dispatcher(
            Arc::clone(&recorder) as Arc<dyn ProcedureDispatcher>,
        );

        // Read the swapped-in dispatcher via the shared slot and
        // exercise it. In the real boot ordering, the Dispatcher
        // (owned by ChronosDriver, not accessible from handles) would
        // do this on its next tick.
        let installed = handles
            .procedure_dispatcher_slot
            .lock()
            .unwrap()
            .clone();
        let ctx = caller_ctx();
        installed
            .dispatch("wasmos.system", "refresh", &[], &ctx)
            .expect("recording dispatcher accepts anything");
        let calls = recorder.calls.lock().unwrap();
        assert_eq!(&*calls, &[("wasmos.system".into(), "refresh".into())]);
        drop(calls);

        let _ = handles.driver.shutdown().await;
    }

    // -----------------------------------------------------------------
    // Leader-view slot — ADR-0015 §Rollout S6(a).
    // -----------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_exposes_leader_view_slot_defaulting_to_always_leader() {
        // ADR-0015 §S6(a) exit criterion: `install_all` exposes a
        // leader-view slot on ChronosHandles pre-populated with the
        // single-node `NullLeaderView` (always leader). An embedder
        // running under a replicated store late-swaps in a
        // consensus-backed view via `set_leader_view`; existing
        // callers who never touch the slot observe zero behavior
        // change.
        use crate::leader::{LeaderView, NullLeaderView};

        let (_store, _clock, handles) = install_for_test();

        // Default: NullLeaderView in place, reports leader.
        {
            let slot = handles.leader_view_slot.lock().unwrap();
            assert!(
                slot.is_leader(),
                "install_all default leader-view slot must report leader (single-node posture)",
            );
        }

        // Late-swap to a follower view via the helper.
        struct FollowerView;
        impl LeaderView for FollowerView {
            fn is_leader(&self) -> bool {
                false
            }
        }
        handles.set_leader_view(Arc::new(FollowerView) as Arc<dyn LeaderView>);
        {
            let slot = handles.leader_view_slot.lock().unwrap();
            assert!(
                !slot.is_leader(),
                "post-swap slot must report follower",
            );
        }

        // Swap back to null so tests can prove the swap channel is
        // idempotent.
        handles.set_leader_view(Arc::new(NullLeaderView) as Arc<dyn LeaderView>);
        {
            let slot = handles.leader_view_slot.lock().unwrap();
            assert!(slot.is_leader(), "post-second-swap slot back to leader");
        }

        let _ = handles.driver.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_all_with_follower_leader_view_makes_planner_no_op() {
        // End-to-end shape assertion: installing with an explicit
        // follower view via `InstallOptions::leader_view` results in
        // a planner whose tick short-circuits — the store is
        // observably unchanged even after seeding a due job that
        // would otherwise materialize. We drive the planner
        // synchronously through `install_for_test`'s handles ancestor
        // path rather than waiting on the ChronosDriver (long
        // periods parked), so the test is deterministic.
        use crate::leader::LeaderView;
        use crate::planner::{Planner, PlannerConfig};
        use crate::types::{Datetime, OnceSchedule, Schedule};

        struct FollowerView;
        impl LeaderView for FollowerView {
            fn is_leader(&self) -> bool {
                false
            }
        }

        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let procedure_dispatcher: Arc<dyn ProcedureDispatcher> = Arc::new(MockDispatcher);
        let handles = install_all(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            procedure_dispatcher,
            InstallOptions {
                driver: Some(DriverConfig {
                    planner_period: Duration::from_hours(1),
                    dispatcher_period: Duration::from_hours(1),
                }),
                leader_view: Some(Arc::new(FollowerView) as Arc<dyn LeaderView>),
                ..InstallOptions::default()
            },
        );

        // Verify the shared slot indeed reports follower.
        {
            let slot = handles.leader_view_slot.lock().unwrap();
            assert!(!slot.is_leader());
        }

        // Build a fresh planner bound to the SAME slot handles
        // published (the one install_all threaded into the driver's
        // planner) and drive it synchronously. A gated tick returns
        // the default report.
        let planner = Planner::new(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn wasmos_time::Clock>,
            PlannerConfig::default(),
        )
        .with_leader_view_slot(Arc::clone(&handles.leader_view_slot));

        // Seed a job that WOULD fire on a leader — establishes teeth
        // for the no-write assertion.
        let mut spec = valid_spec();
        spec.namespace = "prod".into();
        spec.name = "follower-install".into();
        spec.schedule = Schedule::Once(OnceSchedule {
            at: Datetime::from_unix_secs(1_120),
        });
        let job = store
            .create_job(spec, creator(), Datetime::from_unix_secs(1_100))
            .unwrap();
        store
            .materialize_occurrences(
                job.id,
                job.revision,
                vec![],
                Some(Datetime::from_unix_secs(1_120)),
            )
            .unwrap();

        let report = planner.tick().unwrap();
        assert_eq!(
            report,
            crate::planner::PlannerReport::default(),
            "follower planner tick must return an empty report",
        );

        let _ = handles.driver.shutdown().await;
    }
}
