//! In-memory store integration tests. Extracted from `store/mod.rs`
//! unchanged.

use super::*;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, LocalityPolicy,
        MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind,
        RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };
    use crate::types::{ExecutionResult, ExecutionState};

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn sample_spec(namespace: &str, name: &str) -> JobSpec {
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
                misfire_grace_period: Duration_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: Some(Duration_secs(30)),
                    execution_timeout: Some(Duration_secs(600)),
                    cancellation_grace_period: Duration_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration_secs(604_800),
                    failed_executions: Duration_secs(2_592_000),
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

    #[allow(non_snake_case)]
    fn Duration_secs(s: u64) -> crate::types::Duration {
        crate::types::Duration::from_secs(s)
    }

    #[test]
    fn create_then_get_roundtrips() {
        let store = InMemoryStore::new();
        let created = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert_eq!(created.namespace, "prod");
        assert_eq!(created.revision, 1);
        assert_eq!(created.state, JobState::Enabled);
        let fetched = store.get_job(created.id).unwrap().unwrap();
        assert_eq!(fetched, created);
    }

    #[test]
    fn create_conflicts_on_duplicate_name() {
        let store = InMemoryStore::new();
        store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn update_bumps_revision_and_snapshots() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mut new_spec = sample_spec("prod", "nightly");
        new_spec.enabled = false;
        let updated = store
            .update_job(job.id, 1, new_spec, creator(), now())
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.state, JobState::Paused);
        // Both revisions are queryable.
        assert!(store.get_revision(job.id, 1).unwrap().is_some());
        assert!(store.get_revision(job.id, 2).unwrap().is_some());
    }

    #[test]
    fn update_conflicts_on_stale_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .update_job(job.id, 999, sample_spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn set_job_state_bumps_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let paused = store
            .set_job_state(job.id, 1, JobState::Paused, creator(), now())
            .unwrap();
        assert_eq!(paused.state, JobState::Paused);
        assert_eq!(paused.revision, 2);
    }

    #[test]
    fn delete_conflicts_on_stale_revision_then_succeeds() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.delete_job(job.id, 999),
            Err(SchedulerError::Conflict(_))
        ));
        store.delete_job(job.id, 1).unwrap();
        assert!(store.get_job(job.id).unwrap().is_none());
    }

    #[test]
    fn list_jobs_filters_and_paginates() {
        let store = InMemoryStore::new();
        for i in 0..5 {
            store
                .create_job(
                    sample_spec("prod", &format!("job-{i}")),
                    creator(),
                    now(),
                )
                .unwrap();
        }
        for i in 0..3 {
            store
                .create_job(
                    sample_spec("staging", &format!("job-{i}")),
                    creator(),
                    now(),
                )
                .unwrap();
        }
        let page = store
            .list_jobs(JobsFilter {
                namespace: Some("prod".into()),
                state: Some(JobState::Enabled),
                page: Some(PageRequest {
                    cursor: None,
                    limit: 3,
                }),
            })
            .unwrap();
        assert_eq!(page.jobs.len(), 3);
        assert_eq!(page.page.next_cursor, Some("3".into()));
        let page2 = store
            .list_jobs(JobsFilter {
                namespace: Some("prod".into()),
                state: Some(JobState::Enabled),
                page: Some(PageRequest {
                    cursor: Some("3".into()),
                    limit: 3,
                }),
            })
            .unwrap();
        assert_eq!(page2.jobs.len(), 2);
        assert!(page2.page.next_cursor.is_none());
    }

    #[test]
    fn scan_due_jobs_returns_only_enabled_with_next_fire_le_horizon() {
        let store = InMemoryStore::new();
        let j1 = store
            .create_job(sample_spec("prod", "a"), creator(), now())
            .unwrap();
        let _j2 = store
            .create_job(sample_spec("prod", "b"), creator(), now())
            .unwrap();
        // Set next_fire_at on j1 only.
        let cursor = Datetime::from_unix_secs(1_800_000_030);
        store
            .materialize_occurrences(j1.id, 1, vec![], Some(cursor))
            .unwrap();
        let due = store
            .scan_due_jobs(Datetime::from_unix_secs(1_800_000_060), 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, j1.id);
    }

    #[test]
    fn materialize_dedups_on_deterministic_id() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let scheduled = Datetime::from_unix_secs(1_800_000_100);
        let id = occurrence_id(job.id, 1, scheduled);
        let occ = Occurrence {
            id,
            job_id: job.id,
            job_revision: 1,
            scheduled_at: scheduled,
            eligible_at: scheduled,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        let r1 = store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], Some(scheduled))
            .unwrap();
        assert_eq!(r1, vec![InsertResult::Inserted]);
        // Second call with same occurrence-id is a no-op (recovery
        // path, per the atomicity contract).
        let r2 = store
            .materialize_occurrences(job.id, 1, vec![occ], Some(scheduled))
            .unwrap();
        assert_eq!(r2, vec![InsertResult::AlreadyExists]);
    }

    #[test]
    fn materialize_conflicts_on_stale_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.materialize_occurrences(job.id, 999, vec![], None),
            Err(SchedulerError::Conflict(_))
        ));
    }

    #[test]
    fn scan_eligible_occurrences_returns_pending_within_horizon() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "j"), creator(), now())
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
        let occs = vec![
            mk(100, OccurrenceState::Pending),
            mk(200, OccurrenceState::Pending),
            mk(150, OccurrenceState::Succeeded),
        ];
        store
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let eligible = store
            .scan_eligible_occurrences(Datetime::from_unix_secs(150), 10)
            .unwrap();
        // Only the Pending occurrence at 100 is eligible; 200 is
        // past horizon, 150 is not Pending.
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].scheduled_at.seconds, 100);
    }

    #[test]
    fn create_execution_and_get_roundtrip() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        assert_eq!(exec.state, ExecutionState::Pending);
        assert_eq!(exec.attempt_count, 1);
        assert_eq!(exec.next_attempt_at, None);
        let fetched = store.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(fetched, exec);
    }

    #[test]
    fn complete_execution_requires_terminal_state() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store
            .complete_execution(
                exec.id,
                ExecutionState::Running,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap_err();
        assert!(matches!(err, SchedulerError::InvalidPolicy(_)));
    }

    #[test]
    fn scan_ready_executions_returns_pending_within_horizon() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Immediate-ready execution.
        let e1 = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        // Retry-waiting execution.
        let e2 = store
            .create_execution(
                occ_id,
                job_id,
                2,
                Some(Datetime::from_unix_secs(1_800_000_100)),
                now(),
            )
            .unwrap();
        // Past-horizon retry.
        let _e3 = store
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
        let ready_ids: Vec<_> = ready.iter().map(|e| e.id).collect();
        assert!(ready_ids.contains(&e1.id));
        assert!(ready_ids.contains(&e2.id));
    }

    #[test]
    fn list_executions_for_occurrence_orders_by_attempt() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        for n in [3, 1, 2] {
            store.create_execution(occ_id, job_id, n, None, now()).unwrap();
        }
        let all = store.list_executions_for_occurrence(occ_id).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].attempt_count, 1);
        assert_eq!(all[1].attempt_count, 2);
        assert_eq!(all[2].attempt_count, 3);
    }

    #[test]
    fn list_active_executions_for_job_returns_only_active() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let other_job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Active executions for our job.
        let e_pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(e_running.id, now()).unwrap();
        // Terminal execution for the same job — should be filtered out.
        let e_done = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .complete_execution(
                e_done.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        // Active execution for a different job — should be filtered out.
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
    fn count_active_executions_for_job_matches_len() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 0);
        for _ in 0..3 {
            store
                .create_execution(occ_id, job_id, 1, None, now())
                .unwrap();
        }
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 3);
        assert_eq!(
            store.count_active_executions_for_job(job_id).unwrap(),
            store.list_active_executions_for_job(job_id).unwrap().len()
        );
    }

    #[test]
    fn has_active_execution_for_job_reflects_state_transitions() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert!(!store.has_active_execution_for_job(job_id).unwrap());
        let exec = store.create_execution(occ_id, job_id, 1, None, now()).unwrap();
        // Pending counts as active.
        assert!(store.has_active_execution_for_job(job_id).unwrap());
        store.mark_execution_running(exec.id, now()).unwrap();
        // Running counts as active.
        assert!(store.has_active_execution_for_job(job_id).unwrap());
        store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        // Terminal — no longer active.
        assert!(!store.has_active_execution_for_job(job_id).unwrap());
    }

    #[test]
    fn mark_running_then_complete_records_lifecycle() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let started = Datetime::from_unix_secs(1_800_000_050);
        let running = store.mark_execution_running(exec.id, started).unwrap();
        assert_eq!(running.state, ExecutionState::Running);
        assert_eq!(running.started_at, Some(started));
        let completed = Datetime::from_unix_secs(1_800_000_100);
        let done = store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                completed,
            )
            .unwrap();
        assert_eq!(done.state, ExecutionState::Succeeded);
        assert_eq!(done.completed_at, Some(completed));
    }

    #[test]
    fn scan_all_occurrences_returns_all_ordered_by_scheduled_at_desc() {
        let store = InMemoryStore::new();
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), now())
            .unwrap();
        let job_b = store
            .create_job(sample_spec("prod", "b"), creator(), now())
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
        // Descending scheduled_at across all jobs.
        let secs: Vec<i64> = all.iter().map(|o| o.scheduled_at.seconds).collect();
        assert_eq!(secs, vec![400, 300, 200, 100]);
    }

    #[test]
    fn scan_all_occurrences_respects_limit() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "j"), creator(), now())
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
        // Newest two.
        assert_eq!(limited[0].scheduled_at.seconds, 1_240);
        assert_eq!(limited[1].scheduled_at.seconds, 1_180);
    }

    #[test]
    fn scan_all_job_revisions_returns_all_ordered_by_effective_at_desc() {
        let store = InMemoryStore::new();
        // Two jobs, one bumped to two revisions.
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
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
            .create_job(sample_spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let all = store.scan_all_job_revisions(100).unwrap();
        assert_eq!(all.len(), 3);
        // Descending effective_at across all revisions.
        let secs: Vec<i64> = all.iter().map(|r| r.effective_at.seconds).collect();
        assert_eq!(secs, vec![1_100, 1_050, 1_000]);
    }

    #[test]
    fn scan_all_job_revisions_respects_limit() {
        let store = InMemoryStore::new();
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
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
            .create_job(sample_spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let limited = store.scan_all_job_revisions(2).unwrap();
        assert_eq!(limited.len(), 2);
        // Newest two.
        assert_eq!(limited[0].effective_at.seconds, 1_100);
        assert_eq!(limited[1].effective_at.seconds, 1_050);
    }

    #[test]
    fn scan_all_executions_returns_all_ordered_by_started_at_desc_nulls_last() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Two started + one still pending.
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
        // Later-started execution comes first; pending (null started_at)
        // is last.
        assert_eq!(all[0].id, e_late.id);
        assert_eq!(all[1].id, e_early.id);
        assert!(all[2].started_at.is_none());
    }

    #[test]
    fn list_occurrences_sorted_descending_and_paginated() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mk = |secs: i64| -> Occurrence {
            let scheduled = Datetime::from_unix_secs(secs);
            Occurrence {
                id: occurrence_id(job.id, 1, scheduled),
                job_id: job.id,
                job_revision: 1,
                scheduled_at: scheduled,
                eligible_at: scheduled,
                deadline_at: None,
                state: OccurrenceState::Succeeded,
                created_at: now(),
                coalesced_count: 1,
            }
        };
        let occs: Vec<_> = (0..5).map(|i| mk(1_800_000_100 + i * 60)).collect();
        store
            .materialize_occurrences(job.id, 1, occs.clone(), None)
            .unwrap();
        let page = store
            .list_occurrences(
                job.id,
                PageRequest {
                    cursor: None,
                    limit: 3,
                },
            )
            .unwrap();
        assert_eq!(page.occurrences.len(), 3);
        // Descending by scheduled_at.
        assert!(
            page.occurrences[0].scheduled_at.seconds
                > page.occurrences[1].scheduled_at.seconds
        );
        assert_eq!(page.page.next_cursor, Some("3".into()));
    }

    // ------------------------------------------------------------
    // coalesce_occurrence (Queue overflow — Coalesce)
    // ------------------------------------------------------------

    fn seed_pending_occurrence_with_count(
        store: &InMemoryStore,
        count: u64,
    ) -> (JobId, OccurrenceId) {
        let job = store
            .create_job(sample_spec("prod", "coalesce"), creator(), now())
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
        (job.id, occ_id)
    }

    #[test]
    fn coalesce_occurrence_bumps_coalesced_count() {
        let store = InMemoryStore::new();
        let (_job_id, occ_id) = seed_pending_occurrence_with_count(&store, 1);
        store.coalesce_occurrence(occ_id, 1).unwrap();
        let after_one = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_one.coalesced_count, 2);
        store.coalesce_occurrence(occ_id, 3).unwrap();
        let after_three = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_three.coalesced_count, 5);
    }

    #[test]
    fn coalesce_occurrence_returns_updated_occurrence() {
        let store = InMemoryStore::new();
        let (_job_id, occ_id) = seed_pending_occurrence_with_count(&store, 2);
        let returned = store.coalesce_occurrence(occ_id, 4).unwrap();
        assert_eq!(returned.id, occ_id);
        assert_eq!(returned.coalesced_count, 6);
        // Returned value must match a subsequent read.
        let refetched = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(returned.coalesced_count, refetched.coalesced_count);
        assert_eq!(returned.state, refetched.state);
    }

    #[test]
    fn coalesce_occurrence_on_missing_id_returns_not_found() {
        let store = InMemoryStore::new();
        let ghost = Uuid::now_v7();
        let err = store.coalesce_occurrence(ghost, 1).unwrap_err();
        assert!(
            matches!(err, SchedulerError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    // ------------------------------------------------------------
    // delete_execution / delete_occurrence (retention compactor)
    // ------------------------------------------------------------

    #[test]
    fn delete_execution_removes_terminal_execution() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store.delete_execution(exec.id).unwrap();
        assert!(store.get_execution(exec.id).unwrap().is_none());
    }

    #[test]
    fn delete_execution_refuses_active_execution() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Pending — active.
        let pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store.delete_execution(pending.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Pending, got {err:?}",
        );
        assert!(store.get_execution(pending.id).unwrap().is_some());
        // Running — active.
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
    fn delete_occurrence_cascades_to_executions() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "cascade"), creator(), now())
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
        // Two terminal executions attached; one execution for a
        // different occurrence that must survive.
        let e1 = store
            .create_execution(occ.id, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e1.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let e2 = store
            .create_execution(occ.id, job.id, 2, None, now())
            .unwrap();
        store
            .complete_execution(
                e2.id,
                ExecutionState::Failed,
                ExecutionResult::Success(vec![]),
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
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();

        store.delete_occurrence(occ.id).unwrap();

        assert!(store.get_occurrence(occ.id).unwrap().is_none());
        assert!(store.get_execution(e1.id).unwrap().is_none());
        assert!(store.get_execution(e2.id).unwrap().is_none());
        assert!(store.get_execution(e_other.id).unwrap().is_some());
    }
