//! SQLite-backed [`ChronosStore`](crate::store::ChronosStore) via
//! SQLink's [`sqlite_component_core`].
//!
//! See ADR-0015 §Persistence and design/chronos-addendum §44.3 for
//! why Chronos persists to SQLite (rather than to `wasmos:host/kv`
//! like `wasmos-scheduler` Slice-S3 plans). The short answer:
//! Chronos needs atomic multi-row transactions (occurrence-insert +
//! cursor-advance), unique constraints, and `ORDER BY LIMIT` range
//! scans — none of which KV provides naturally.
//!
//! # Schema
//!
//! [`SCHEMA_V1`] holds the DDL for `chronos_meta`, `chronos_jobs`,
//! `chronos_job_revisions`, and `chronos_occurrences`. Execution /
//! attempt / claim tables land in S1b3 alongside the dispatcher. All
//! Chronos-specific types serialize as JSON blobs (schedule, target,
//! identity, policies, placement, metadata, created_by, updated_by);
//! query-relevant fields (namespace, name, state, next_fire_at) are
//! separate columns with indexes.
//!
//! Datetimes are stored as `INTEGER` nanoseconds since Unix epoch —
//! signed to represent pre-epoch instants. `i64` gives ±292 years
//! around 1970, plenty for scheduling.
//!
//! # Constraint discrimination
//!
//! The audit noted the workspace's existing message-substring
//! matching (`wasmos::sql::map_sqlite_err`) is documented as
//! "brittle in principle". Chronos does not copy that pattern — it
//! matches on SQLite's stable `extended_code` (`SQLITE_CONSTRAINT_
//! UNIQUE = 2067`, etc.).
//!
//! # Concurrency
//!
//! `Connection` is `Send + !Sync`. We wrap in `Arc<Mutex<Connection>>`;
//! coarse locking matches [`crate::store::InMemoryStore`] and gives
//! us the same atomicity contract. Multi-connection reader/writer
//! splits are a future optimization if planner+dispatcher contention
//! becomes real.
//!
//! # Module layout
//!
//! - [`schema`] — `CREATE TABLE` DDL ([`SCHEMA_V1`]).
//! - [`error`] — SQLite extended-code -> `SchedulerError` mapping.
//! - [`convert`] — datetime <-> INTEGER ns and JSON blob serde.
//! - [`row`] — typed column extractors and state <-> string
//!   converters.
//! - [`tx`] — `BEGIN` / `COMMIT` / `ROLLBACK` RAII guard.
//! - [`store`] — the [`SqliteStore`] struct and open/lock plumbing.
//! - [`job_ops`], [`execution_ops`] — table-specific row helpers.
//! - [`chronos_impl`] — the `impl ChronosStore for SqliteStore`
//!   trait surface.

mod chronos_impl;
mod convert;
mod error;
mod execution_ops;
mod job_ops;
mod row;
mod schema;
mod store;
mod tx;

pub use schema::SCHEMA_V1;
pub use store::SqliteStore;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    use crate::store::{ChronosStore, InsertResult};
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime,
        DeliveryPolicy, Duration, ExecutionIdentity, ExponentialBackoff, InvocationTarget,
        JitterPolicy, JobId, JobPolicies, JobSpec, JobState, LocalityPolicy, MisfirePolicy,
        Occurrence, OccurrenceId, OccurrenceState, OnceSchedule, PageRequest, PlacementFallback,
        PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
        SchedulerError, ServiceTarget, TimeoutPolicy,
    };

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn spec(namespace: &str, name: &str) -> JobSpec {
        JobSpec {
            namespace: namespace.into(),
            name: name.into(),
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
                misfire_grace_period: Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration::from_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration::from_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: Some(Duration::from_secs(30)),
                    execution_timeout: Some(Duration::from_secs(600)),
                    cancellation_grace_period: Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration::from_secs(604_800),
                    failed_executions: Duration::from_secs(2_592_000),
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

    #[test]
    fn create_then_get_roundtrips_through_sqlite() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert_eq!(job.revision, 1);
        let fetched = store.get_job(job.id).unwrap().unwrap();
        assert_eq!(fetched, job);
    }

    #[test]
    fn duplicate_name_returns_conflict_via_extended_code() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn update_bumps_revision_and_writes_snapshot() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mut new = spec("prod", "nightly");
        new.enabled = false;
        let updated = store
            .update_job(job.id, 1, new, creator(), now())
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.state, JobState::Paused);
        assert!(store.get_revision(job.id, 1).unwrap().is_some());
        assert!(store.get_revision(job.id, 2).unwrap().is_some());
    }

    #[test]
    fn update_conflicts_on_stale_revision_via_expected_check() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .update_job(job.id, 42, spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn scan_due_returns_only_enabled_with_next_fire_le_horizon() {
        let store = SqliteStore::open_in_memory().unwrap();
        let a = store
            .create_job(spec("prod", "a"), creator(), now())
            .unwrap();
        let _b = store
            .create_job(spec("prod", "b"), creator(), now())
            .unwrap();
        store
            .materialize_occurrences(a.id, 1, vec![], Some(Datetime::from_unix_secs(1_800_000_030)))
            .unwrap();
        let due = store
            .scan_due_jobs(Datetime::from_unix_secs(1_800_000_060), 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, a.id);
    }

    #[test]
    fn materialize_dedups_via_insert_or_ignore() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        let r1 = store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], Some(sched))
            .unwrap();
        assert_eq!(r1, vec![InsertResult::Inserted]);
        let r2 = store
            .materialize_occurrences(job.id, 1, vec![occ], Some(sched))
            .unwrap();
        assert_eq!(r2, vec![InsertResult::AlreadyExists]);
    }

    #[test]
    fn get_occurrence_and_list_occurrences_read_back_via_index() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let occs: Vec<Occurrence> = (0..3)
            .map(|i| {
                let sched = Datetime::from_unix_secs(1_800_000_100 + i * 60);
                Occurrence {
                    id: occurrence_id(job.id, 1, sched),
                    job_id: job.id,
                    job_revision: 1,
                    scheduled_at: sched,
                    eligible_at: sched,
                    deadline_at: None,
                    state: OccurrenceState::Succeeded,
                    created_at: now(),
                    coalesced_count: 1,
                }
            })
            .collect();
        store
            .materialize_occurrences(job.id, 1, occs.clone(), None)
            .unwrap();
        let fetched = store.get_occurrence(occs[0].id).unwrap().unwrap();
        assert_eq!(fetched, occs[0]);
        let page = store
            .list_occurrences(
                job.id,
                PageRequest {
                    cursor: None,
                    limit: 2,
                },
            )
            .unwrap();
        assert_eq!(page.occurrences.len(), 2);
        // Descending scheduled_at.
        assert!(
            page.occurrences[0].scheduled_at > page.occurrences[1].scheduled_at
        );
        assert_eq!(page.page.next_cursor, Some("2".into()));
    }

    #[test]
    fn set_occurrence_state_persists() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        store
            .set_occurrence_state(occ.id, OccurrenceState::Succeeded)
            .unwrap();
        let fetched = store.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn delete_conflicts_on_stale_revision_then_succeeds() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.delete_job(job.id, 999),
            Err(SchedulerError::Conflict(_))
        ));
        store.delete_job(job.id, 1).unwrap();
        assert!(store.get_job(job.id).unwrap().is_none());
    }

    #[test]
    fn sqlite_execution_lifecycle_roundtrips() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        assert_eq!(exec.state, crate::types::ExecutionState::Pending);
        let running = store.mark_execution_running(exec.id, now()).unwrap();
        assert_eq!(running.state, crate::types::ExecutionState::Running);
        assert!(running.started_at.is_some());
        let completed = store
            .complete_execution(
                exec.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(b"ok".to_vec()),
                now(),
            )
            .unwrap();
        assert_eq!(completed.state, crate::types::ExecutionState::Succeeded);
        assert!(completed.result.is_some());
    }

    #[test]
    fn sqlite_insert_execution_honours_supplied_id_and_is_idempotent() {
        // ADR-0015 §S7 migration-accept semantics: the destination
        // store must insert the supplied Execution row verbatim (same
        // UUID, same attempt_count), and a duplicate delivery must
        // land as InsertResult::AlreadyExists rather than a PK
        // violation surfacing to the caller.
        let store = SqliteStore::open_in_memory().unwrap();
        let exec = crate::types::Execution {
            id: Uuid::now_v7(),
            occurrence_id: Uuid::now_v7(),
            job_id: Uuid::now_v7(),
            state: crate::types::ExecutionState::Pending,
            attempt_count: 4,
            assigned_worker: None,
            claim_id: None,
            started_at: Some(Datetime::from_unix_secs(1_000)),
            completed_at: None,
            next_attempt_at: Some(Datetime::from_unix_secs(2_000)),
            result: None,
        };
        assert_eq!(
            store.insert_execution(exec.clone()).unwrap(),
            InsertResult::Inserted,
        );

        // The row lands under the SUPPLIED id + attempt_count, not
        // a freshly-minted one — this is the load-bearing invariant.
        let fetched = store.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(fetched.id, exec.id);
        assert_eq!(fetched.occurrence_id, exec.occurrence_id);
        assert_eq!(fetched.job_id, exec.job_id);
        assert_eq!(fetched.state, exec.state);
        assert_eq!(fetched.attempt_count, exec.attempt_count);
        assert_eq!(fetched.started_at, exec.started_at);
        assert_eq!(fetched.next_attempt_at, exec.next_attempt_at);

        // Second delivery of the same execution — idempotent.
        assert_eq!(
            store.insert_execution(exec).unwrap(),
            InsertResult::AlreadyExists,
        );
    }

    #[test]
    fn sqlite_scan_ready_executions_filters_correctly() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        store.create_execution(occ_id, job_id, 1, None, now()).unwrap();
        store
            .create_execution(
                occ_id,
                job_id,
                2,
                Some(Datetime::from_unix_secs(1_800_000_100)),
                now(),
            )
            .unwrap();
        store
            .create_execution(
                occ_id,
                job_id,
                3,
                Some(Datetime::from_unix_secs(1_800_000_500)),
                now(),
            )
            .unwrap();
        let ready = store
            .scan_ready_executions(Datetime::from_unix_secs(1_800_000_200), 10)
            .unwrap();
        assert_eq!(ready.len(), 2);
    }

    #[test]
    fn sqlite_scan_eligible_occurrences_filters_by_state_and_time() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "j"), creator(), now())
            .unwrap();
        let mk = |secs: i64, state: OccurrenceState| Occurrence {
            id: occurrence_id(job.id, 1, Datetime::from_unix_secs(secs)),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(
                job.id,
                1,
                vec![
                    mk(100, OccurrenceState::Pending),
                    mk(200, OccurrenceState::Pending),
                    mk(150, OccurrenceState::Succeeded),
                ],
                None,
            )
            .unwrap();
        let eligible = store
            .scan_eligible_occurrences(Datetime::from_unix_secs(150), 10)
            .unwrap();
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].scheduled_at.seconds, 100);
    }

    #[test]
    fn sqlite_list_active_executions_for_job_returns_only_active() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let other_job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let e_pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(e_running.id, now()).unwrap();
        let e_done = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .complete_execution(
                e_done.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store
            .create_execution(Uuid::now_v7(), other_job_id, 1, None, now())
            .unwrap();

        let active = store.list_active_executions_for_job(job_id).unwrap();
        assert_eq!(active.len(), 2);
        let ids: Vec<_> = active.iter().map(|e| e.id).collect();
        assert!(ids.contains(&e_pending.id));
        assert!(ids.contains(&e_running.id));
        assert!(!ids.contains(&e_done.id));
    }

    #[test]
    fn sqlite_count_active_executions_for_job_matches_len() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 0);
        for _ in 0..4 {
            store
                .create_execution(occ_id, job_id, 1, None, now())
                .unwrap();
        }
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 4);
        assert_eq!(
            store.count_active_executions_for_job(job_id).unwrap(),
            store.list_active_executions_for_job(job_id).unwrap().len()
        );
    }

    #[test]
    fn sqlite_scan_all_occurrences_returns_all_ordered_by_scheduled_at_desc() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), now())
            .unwrap();
        let job_b = store
            .create_job(spec("prod", "b"), creator(), now())
            .unwrap();
        let mk = |job: JobId, secs: i64| Occurrence {
            id: occurrence_id(job, 1, Datetime::from_unix_secs(secs)),
            job_id: job,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job_a.id, 1, vec![mk(job_a.id, 100), mk(job_a.id, 300)], None)
            .unwrap();
        store
            .materialize_occurrences(job_b.id, 1, vec![mk(job_b.id, 200), mk(job_b.id, 400)], None)
            .unwrap();
        let all = store.scan_all_occurrences(100).unwrap();
        assert_eq!(all.len(), 4);
        let secs: Vec<i64> = all.iter().map(|o| o.scheduled_at.seconds).collect();
        assert_eq!(secs, vec![400, 300, 200, 100]);
    }

    #[test]
    fn sqlite_scan_all_occurrences_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "j"), creator(), now())
            .unwrap();
        let occs: Vec<_> = (0..5)
            .map(|i| Occurrence {
                id: occurrence_id(job.id, 1, Datetime::from_unix_secs(1_000 + i * 60)),
                job_id: job.id,
                job_revision: 1,
                scheduled_at: Datetime::from_unix_secs(1_000 + i * 60),
                eligible_at: Datetime::from_unix_secs(1_000 + i * 60),
                deadline_at: None,
                state: OccurrenceState::Pending,
                created_at: now(),
                coalesced_count: 1,
            })
            .collect();
        store
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let limited = store.scan_all_occurrences(2).unwrap();
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].scheduled_at.seconds, 1_240);
        assert_eq!(limited[1].scheduled_at.seconds, 1_180);
    }

    #[test]
    fn sqlite_scan_all_executions_returns_all_ordered_by_started_at_desc_nulls_last() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let e_early = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_late = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        let _e_pending = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .mark_execution_running(e_early.id, Datetime::from_unix_secs(1_800_000_100))
            .unwrap();
        store
            .mark_execution_running(e_late.id, Datetime::from_unix_secs(1_800_000_200))
            .unwrap();
        let all = store.scan_all_executions(100).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, e_late.id);
        assert_eq!(all[1].id, e_early.id);
        assert!(all[2].started_at.is_none());
    }

    // ------------------------------------------------------------
    // coalesce_occurrence (Queue overflow — Coalesce)
    // ------------------------------------------------------------

    fn sqlite_seed_pending_occurrence_with_count(
        store: &SqliteStore,
        count: u64,
    ) -> OccurrenceId {
        let job = store
            .create_job(spec("prod", "coalesce"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_500);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: count,
        };
        let occ_id = occ.id;
        store
            .materialize_occurrences(job.id, 1, vec![occ], None)
            .unwrap();
        occ_id
    }

    #[test]
    fn sqlite_coalesce_occurrence_bumps_coalesced_count() {
        let store = SqliteStore::open_in_memory().unwrap();
        let occ_id = sqlite_seed_pending_occurrence_with_count(&store, 1);
        store.coalesce_occurrence(occ_id, 1).unwrap();
        let after_one = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_one.coalesced_count, 2);
        store.coalesce_occurrence(occ_id, 3).unwrap();
        let after_three = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_three.coalesced_count, 5);
    }

    #[test]
    fn sqlite_coalesce_occurrence_returns_updated_occurrence() {
        let store = SqliteStore::open_in_memory().unwrap();
        let occ_id = sqlite_seed_pending_occurrence_with_count(&store, 2);
        let returned = store.coalesce_occurrence(occ_id, 4).unwrap();
        assert_eq!(returned.id, occ_id);
        assert_eq!(returned.coalesced_count, 6);
        let refetched = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(returned.coalesced_count, refetched.coalesced_count);
        assert_eq!(returned.state, refetched.state);
        assert_eq!(returned.scheduled_at, refetched.scheduled_at);
    }

    #[test]
    fn sqlite_coalesce_occurrence_on_missing_id_returns_not_found() {
        let store = SqliteStore::open_in_memory().unwrap();
        let ghost = Uuid::now_v7();
        let err = store.coalesce_occurrence(ghost, 1).unwrap_err();
        assert!(
            matches!(err, SchedulerError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    #[test]
    fn sqlite_scan_all_job_revisions_returns_all_ordered_by_effective_at_desc() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let _job_b = store
            .create_job(spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let all = store.scan_all_job_revisions(100).unwrap();
        assert_eq!(all.len(), 3);
        let secs: Vec<i64> = all.iter().map(|r| r.effective_at.seconds).collect();
        assert_eq!(secs, vec![1_100, 1_050, 1_000]);
    }

    #[test]
    fn sqlite_scan_all_job_revisions_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        store
            .create_job(spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let limited = store.scan_all_job_revisions(2).unwrap();
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].effective_at.seconds, 1_100);
        assert_eq!(limited[1].effective_at.seconds, 1_050);
    }

    #[test]
    fn file_backed_store_survives_reopen() {
        // Verifies the S1 exit criterion "schedules survive restart".
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("chronos.db");
        let path_str = path.to_str().unwrap();
        let job_id;
        {
            let store = SqliteStore::open(path_str).unwrap();
            let job = store
                .create_job(spec("prod", "restart-me"), creator(), now())
                .unwrap();
            job_id = job.id;
        }
        // New process would go here — we just re-open.
        let reopened = SqliteStore::open(path_str).unwrap();
        let job = reopened.get_job(job_id).unwrap().unwrap();
        assert_eq!(job.namespace, "prod");
        assert_eq!(job.name, "restart-me");
    }

    // ------------------------------------------------------------
    // delete_execution / delete_occurrence (retention compactor)
    // ------------------------------------------------------------

    #[test]
    fn sqlite_delete_execution_removes_terminal_execution() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                exec.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store.delete_execution(exec.id).unwrap();
        assert!(store.get_execution(exec.id).unwrap().is_none());
    }

    #[test]
    fn sqlite_delete_execution_refuses_active_execution() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store.delete_execution(pending.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Pending, got {err:?}",
        );
        assert!(store.get_execution(pending.id).unwrap().is_some());
        let running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(running.id, now()).unwrap();
        let err = store.delete_execution(running.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Running, got {err:?}",
        );
        assert!(store.get_execution(running.id).unwrap().is_some());
    }

    #[test]
    fn sqlite_delete_occurrence_cascades_to_executions() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "cascade"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Succeeded,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        let e1 = store
            .create_execution(occ.id, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e1.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let e2 = store
            .create_execution(occ.id, job.id, 2, None, now())
            .unwrap();
        store
            .complete_execution(
                e2.id,
                crate::types::ExecutionState::Failed,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let unrelated_occ = Uuid::now_v7();
        let e_other = store
            .create_execution(unrelated_occ, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e_other.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();

        store.delete_occurrence(occ.id).unwrap();

        assert!(store.get_occurrence(occ.id).unwrap().is_none());
        assert!(store.get_execution(e1.id).unwrap().is_none());
        assert!(store.get_execution(e2.id).unwrap().is_none());
        assert!(store.get_execution(e_other.id).unwrap().is_some());
    }
}
