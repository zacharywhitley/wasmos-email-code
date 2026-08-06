//! Auto-registration of the ADR-0011 §S8 TTL sweep job.
//!
//! ADR-0011 §Consequences flagged: *"TTL sweep is deferred.
//! `expires_at` is honoured on `check` but no active sweep drops
//! expired rows. A `wasmos:host/timers` tick to prune + emit
//! `audit.capability_expired` is an S8 follow-up."*
//!
//! Now that Chronos (ADR-0015) is fully landed with a `Service`
//! target that routes into `SqlService::invoke`, the "active sweep
//! tick" is a plain Chronos job whose target is
//! `wasmos.capabilities.sweep-expired`. This module builds that
//! `JobSpec` and hands it to the boot-supplied `ChronosStore`.
//!
//! # Idempotency
//!
//! `ChronosStore::create_job` returns
//! [`SchedulerError::Conflict`] on a `(namespace, name)` collision.
//! [`register_capability_sweep_job`] treats that as "already
//! registered on a prior boot" and returns `Ok(None)` rather than
//! surfacing the error — the sweep job persists across restart
//! when the underlying store does (SQLite / OpenRaft-backed), so
//! re-registration on every boot would be noisy.
//!
//! # Cadence
//!
//! Hourly (`0 0 * * * *` in 6-field seconds/minutes/… form via the
//! Chronos `Standard` dialect). The `expired-but-live` filter on
//! `check` keeps rows correct in the meantime, so an hourly prune
//! is a store-growth mitigation rather than a correctness gate.
//! Downstream deployments that want a different cadence can
//! disable auto-registration via config (see
//! [`Bootstrap`](crate::bootstrap::Bootstrap)) and register their
//! own job with the same shape.

use std::sync::Arc;

use wasmos_capability_authority::BOOTSTRAP_SERVICE_ID;
use wasmos_chronos::store::ChronosStore;
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, CronDialect, CronSchedule, Datetime,
    DeliveryPolicy, DstPolicy, Duration, ExecutionIdentity, ExponentialBackoff, InvocationTarget,
    JitterPolicy, JobId, JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy, PlacementFallback,
    PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
    SchedulerError, ServiceTarget, TimeoutPolicy,
};

/// Namespace of the auto-registered sweep job. Chosen to sit under
/// the `wasmos.capabilities` schema the sweep-expired procedure
/// itself lives in — operators grepping for capability-related
/// scheduled work find it in one place.
pub const SWEEP_JOB_NAMESPACE: &str = "wasmos.capabilities";

/// Job name — stable across boots. The `(namespace, name)`
/// uniqueness constraint gives us re-run idempotency for free.
pub const SWEEP_JOB_NAME: &str = "auto-sweep-expired";

/// Register the hourly `wasmos.capabilities.sweep-expired()` sweep
/// job on `store`. `now` is stamped as the job's `created_at`.
///
/// Returns `Ok(Some(job_id))` on a fresh registration and
/// `Ok(None)` when the job already exists (prior boot on a
/// persistent store) — see [module docs](self) for the idempotency
/// contract.
///
/// # Errors
///
/// Any [`SchedulerError`] variant other than
/// [`SchedulerError::Conflict`] (which is silenced per idempotency)
/// propagates unchanged. Callers should log + continue boot on
/// error rather than failing hard: an unregistered sweep grows the
/// grants table over time but does not break correctness (`check`
/// filters by `expires_at` in-band).
pub fn register_capability_sweep_job(
    store: &Arc<dyn ChronosStore>,
    now: Datetime,
) -> Result<Option<JobId>, SchedulerError> {
    match store.create_job(build_sweep_spec(), sweep_principal(), now) {
        Ok(job) => Ok(Some(job.id)),
        Err(SchedulerError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The service-principal recorded on the sweep job's `created_by`
/// + `execution_identity.principal`. Matches the
/// `wasmos-runtime` service identity ADR-0011 pins for boot-time
/// mutations to the authority.
fn sweep_principal() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::Service,
        id: BOOTSTRAP_SERVICE_ID.to_string(),
    }
}

fn build_sweep_spec() -> JobSpec {
    JobSpec {
        namespace: SWEEP_JOB_NAMESPACE.into(),
        name: SWEEP_JOB_NAME.into(),
        schedule: Schedule::Cron(CronSchedule {
            expression: "0 * * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "UTC".into(),
            dst_policy: DstPolicy::default(),
        }),
        target: InvocationTarget::Service(ServiceTarget {
            service: "wasmos.capabilities".into(),
            operation: "sweep-expired".into(),
            request: vec![],
            argument_encoding: ArgumentEncoding::Json,
        }),
        identity: ExecutionIdentity {
            principal: sweep_principal(),
            // Boot-paradox grant: `wasmos-runtime` service-principal
            // holds ambient `wasmos:capability-authority/admin` at
            // boot per ADR-0011 §"required_capability field and the
            // bootstrap paradox". No explicit grant needed here.
            grants: vec![],
            interface_hash: None,
        },
        policies: JobPolicies {
            misfire_grace_period: Duration::from_secs(300),
            // A missed hourly sweep is a store-growth blip, not a
            // correctness violation — fire once when the deadline
            // slips rather than catching up all missed firings.
            misfire: MisfirePolicy::FireOnce,
            // Concurrent sweeps would each hit the same rows —
            // forbid overlap. Sweep is short and idempotent so the
            // window a second firing needs to skip is small.
            concurrency: ConcurrencyPolicy::ForbidOverlap,
            retry: RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                    initial_delay: Duration::from_secs(1),
                    multiplier: 2.0,
                    maximum_delay: Duration::from_secs(60),
                    jitter: JitterPolicy::Full,
                }),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            },
            timeout: TimeoutPolicy {
                // Sweep on a healthy store finishes in ms; a 30s
                // cap catches a hung SQLite lock without waiting a
                // full hour to notice.
                start_timeout: Some(Duration::from_secs(30)),
                execution_timeout: Some(Duration::from_secs(30)),
                cancellation_grace_period: Duration::from_secs(5),
            },
            delivery: DeliveryPolicy::AtLeastOnce,
            retention: RetentionPolicy {
                // Short retention — sweep is high-frequency + noisy.
                successful_executions: Duration::from_secs(24 * 3600),
                failed_executions: Duration::from_secs(7 * 24 * 3600),
                maximum_executions: Some(1024),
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

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_chronos::store::InMemoryStore;

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    #[test]
    fn registers_a_hourly_cron_sweep_job() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let id = register_capability_sweep_job(&store, now())
            .expect("register_capability_sweep_job")
            .expect("Some(job_id) on fresh boot");
        let job = store.get_job(id).unwrap().expect("job exists");
        assert_eq!(job.namespace, SWEEP_JOB_NAMESPACE);
        assert_eq!(job.name, SWEEP_JOB_NAME);
        match job.schedule {
            Schedule::Cron(cron) => {
                assert_eq!(cron.expression, "0 * * * *");
                assert_eq!(cron.timezone, "UTC");
                assert_eq!(cron.dialect, CronDialect::StandardFiveField);
                // Sanity: 5-field expression matches the dialect.
                let field_count = cron.expression.split_whitespace().count();
                assert_eq!(field_count, 5, "expression must be 5-field");
            }
            other => panic!("expected Cron schedule, got {other:?}"),
        }
        match job.target {
            InvocationTarget::Service(s) => {
                assert_eq!(s.service, "wasmos.capabilities");
                assert_eq!(s.operation, "sweep-expired");
                assert!(s.request.is_empty());
            }
            other => panic!("expected Service target, got {other:?}"),
        }
    }

    #[test]
    fn second_registration_is_idempotent() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let first = register_capability_sweep_job(&store, now()).unwrap();
        assert!(first.is_some(), "first call registers");
        let second = register_capability_sweep_job(&store, now()).unwrap();
        assert!(
            second.is_none(),
            "second call must NOT create a duplicate (name conflict → Ok(None))"
        );
    }
}
