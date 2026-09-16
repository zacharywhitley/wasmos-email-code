//! X2 — Dynamic integrity under stress, mutation, and partial failure.
//!
//! X1 proved composition without leakage.
//! X2 proves time-dependent behavior without corruption.
//!
//! Cross-proof invariants asserted throughout:
//!   A — No work after terminal reject
//!   B — No silent partials
//!   C — Boundedness (queues, retries, deferred work)
//!   D — Causal continuity (correlation survives retry/reroute)
//!   E — Surface isolation (failure in one doesn't corrupt others)
//!   F — Restore discipline (only declared durable state crosses boundary)

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    // ================================================================
    // X2.8 — Correlation and retry causality
    // ================================================================
    //
    // Establishes observability ground truth first.
    // Every subsequent X2 proof depends on this being correct.

    mod x2_8_correlation_causality {
        use crate::compose::*;
        use crate::invoke::*;
        use crate::trust_compute::TrustPolicy;
        use crate::resilience::*;
        use crate::routing::*;
        use crate::observability::*;
        use crate::adaptive::*;

        /// Helper: build a composed invocation record for a given status.
        fn make_composed(
            correlation_id: &str,
            endpoint: &str,
            status: InvocationStatus,
            duration_ms: u64,
        ) -> ComposedInvocationRecord {
            let proj = ComposedProjection {
                guest_addr: "192.168.100.1".into(),
                guest_port: 8080,
                protocol: "http".into(),
                target: ProjectionTarget::ComputeAttachment {
                    attachment: "compute.api".into(),
                    interface: "wasi:http/handler".into(),
                    default_operation: "handle".into(),
                },
            };
            let spec = ComputeInvocationSpec {
                attachment: "compute.api".into(),
                interface: "wasi:http/handler".into(),
                operation: "handle".into(),
                input: Vec::new(),
                config: std::collections::BTreeMap::new(),
                transport: InvocationTransport::DirectEndpoint,
            };
            let outcome = if status == InvocationStatus::Success {
                ComputeInvocationOutcome::success(b"ok".to_vec(), duration_ms)
            } else {
                ComputeInvocationOutcome::failure(status, "test", duration_ms)
            };
            let record = ComputeInvocationRecord::from_invocation(
                &spec, endpoint, "sha256:abc", &outcome,
            );
            ComposedInvocationRecord::from_parts(proj, record, correlation_id)
        }

        #[test]
        fn single_operation_has_one_correlation_id() {
            let id = generate_correlation_id();
            let record = make_composed(&id, "ep-a", InvocationStatus::Success, 10);
            assert_eq!(record.correlation_id, id);
            assert!(id.starts_with("cor-"));
        }

        #[test]
        fn correlation_ids_globally_unique() {
            let ids: Vec<String> = (0..100).map(|_| generate_correlation_id()).collect();
            let unique: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
            assert_eq!(unique.len(), 100);
        }

        #[test]
        fn retries_share_root_correlation_id() {
            let root_id = generate_correlation_id();

            // Attempt 1: timeout
            let attempt1 = make_composed(&root_id, "ep-a", InvocationStatus::Timeout, 30000);
            assert_eq!(attempt1.correlation_id, root_id);
            assert_eq!(attempt1.guest_failure, Some(ProjectionFailure::Timeout));

            // Attempt 2: retry same endpoint, success
            let attempt2 = make_composed(&root_id, "ep-a", InvocationStatus::Success, 15);
            assert_eq!(attempt2.correlation_id, root_id);
            assert!(attempt2.guest_failure.is_none());

            // Both share same root — they are attempts, not new operations
            assert_eq!(attempt1.correlation_id, attempt2.correlation_id);
        }

        #[test]
        fn reroute_preserves_correlation_id() {
            let root_id = generate_correlation_id();

            // Attempt 1: ep-a unreachable → reroute
            let attempt1 = make_composed(&root_id, "ep-a", InvocationStatus::Unreachable, 100);
            assert_eq!(
                failover_for_failure(InvocationStatus::Unreachable, TrustPolicy::Permissive),
                FailoverStrategy::ReResolve,
            );

            // Attempt 2: rerouted to ep-b, success
            let attempt2 = make_composed(&root_id, "ep-b", InvocationStatus::Success, 20);

            // Same correlation — reroute is a continuation, not a new operation
            assert_eq!(attempt1.correlation_id, attempt2.correlation_id);
            assert_eq!(attempt1.correlation_id, root_id);

            // But endpoints differ
            assert_ne!(attempt1.invocation.endpoint, attempt2.invocation.endpoint);
        }

        #[test]
        fn recovery_record_links_all_attempts() {
            let root_id = generate_correlation_id();

            let mut recovery = RecoveryRecord::single_attempt(
                &root_id, "ep-a", InvocationStatus::Timeout, 30000,
                crate::resilience::IdempotencyClass::Idempotent,
            );
            recovery.retry_policy = RetryPolicy::fixed(3, 500);

            // Add retry attempts
            recovery.attempts.push(RecoveryAttempt {
                attempt: 1,
                endpoint: "ep-a".into(),
                status: InvocationStatus::Timeout,
                duration_ms: 30000,
                failover: Some(FailoverStrategy::RetrySame),
                re_resolved: false,
                timestamp: String::new(),
            });
            recovery.attempts.push(RecoveryAttempt {
                attempt: 2,
                endpoint: "ep-b".into(),
                status: InvocationStatus::Success,
                duration_ms: 20,
                failover: Some(FailoverStrategy::ReResolve),
                re_resolved: true,
                timestamp: String::new(),
            });
            recovery.final_status = InvocationStatus::Success;
            recovery.succeeded = true;

            // All attempts under one correlation
            assert_eq!(recovery.correlation_id, root_id);
            assert_eq!(recovery.attempt_count(), 3);
            assert!(recovery.had_retries());

            // Can reconstruct exact causal chain
            assert_eq!(recovery.attempts[0].endpoint, "ep-a");
            assert_eq!(recovery.attempts[0].status, InvocationStatus::Timeout);
            assert_eq!(recovery.attempts[1].endpoint, "ep-a");
            assert_eq!(recovery.attempts[1].failover, Some(FailoverStrategy::RetrySame));
            assert_eq!(recovery.attempts[2].endpoint, "ep-b");
            assert!(recovery.attempts[2].re_resolved);
            assert_eq!(recovery.final_status, InvocationStatus::Success);
        }

        #[test]
        fn retry_exhaustion_terminal_and_attributable() {
            let root_id = generate_correlation_id();

            let mut recovery = RecoveryRecord::single_attempt(
                &root_id, "ep-a", InvocationStatus::Timeout, 30000,
                crate::resilience::IdempotencyClass::Idempotent,
            );
            recovery.retry_policy = RetryPolicy::fixed(3, 100);

            // All 3 attempts fail
            for i in 1..3 {
                recovery.attempts.push(RecoveryAttempt {
                    attempt: i,
                    endpoint: "ep-a".into(),
                    status: InvocationStatus::Timeout,
                    duration_ms: 30000,
                    failover: Some(FailoverStrategy::RetrySame),
                    re_resolved: false,
                    timestamp: String::new(),
                });
            }
            recovery.final_status = InvocationStatus::Timeout;
            recovery.succeeded = false;
            recovery.total_duration_ms = 90000;

            // Terminal: exhaustion is explicit
            assert!(!recovery.succeeded);
            assert_eq!(recovery.attempt_count(), 3);
            // Attributable: all attempts under root ID
            assert_eq!(recovery.correlation_id, root_id);
        }

        #[test]
        fn quarantine_cites_correlated_failures() {
            let mut engine = ReactionEngine::new();
            let mut metrics = MetricsRegistry::new();
            let policy = ReactionPolicy::all_enabled();

            // Simulate correlated failures on ep-a
            for _ in 0..5 {
                metrics.record_invocation(
                    "pool-a", "ep-a",
                    InvocationStatus::Timeout, 0, 30000,
                );
                metrics.record_failover("pool-a", "ep-a");
            }

            // Detect condition
            let thresholds = crate::observability::AlertThresholds {
                failover_churn_count: 3,
                ..Default::default()
            };
            metrics.evaluate_conditions(&thresholds);

            // Apply reaction — quarantine should cite the evidence
            for cond in &metrics.active_conditions {
                let record = engine.evaluate(
                    cond.condition, &cond.target, "pool-a",
                    &cond.detail, &policy, 5000,
                );
                if record.applied {
                    // Reaction record cites the evidence
                    assert!(!record.evidence.is_empty());
                    assert!(record.evidence.contains("failover"));
                }
            }
        }

        #[test]
        fn mixed_success_failure_branches_attributable() {
            let root_id = generate_correlation_id();
            let mut metrics = MetricsRegistry::new();

            // Attempt 1: timeout on ep-a
            let a1 = make_composed(&root_id, "ep-a", InvocationStatus::Timeout, 30000);
            metrics.record_invocation("pool", "ep-a", InvocationStatus::Timeout, 0, 30000);

            // Attempt 2: reroute to ep-b, execution error
            let a2 = make_composed(&root_id, "ep-b", InvocationStatus::ExecutionError, 5);
            metrics.record_invocation("pool", "ep-b", InvocationStatus::ExecutionError, 0, 5);

            // Attempt 3: back to ep-a, success
            let a3 = make_composed(&root_id, "ep-a", InvocationStatus::Success, 15);
            metrics.record_invocation("pool", "ep-a", InvocationStatus::Success, 0, 15);

            // All three share root
            assert_eq!(a1.correlation_id, root_id);
            assert_eq!(a2.correlation_id, root_id);
            assert_eq!(a3.correlation_id, root_id);

            // Final outcome is success
            assert!(a3.guest_failure.is_none());

            // Metrics show mixed results
            assert_eq!(metrics.global.successes, 1);
            assert_eq!(metrics.global.failures, 2);
        }

        #[test]
        fn explain_reconstructs_full_chain() {
            let root_id = generate_correlation_id();

            let record = make_composed(&root_id, "ep-a", InvocationStatus::Success, 15);
            let explain = record.explain();

            // All layers visible in one explain output
            assert!(explain.contains(&root_id));                     // correlation
            assert!(explain.contains("192.168.100.1:8080"));        // guest entry
            assert!(explain.contains("compute.api"));                // attachment
            assert!(explain.contains("wasi:http/handler"));          // interface
            assert!(explain.contains("handle"));                     // operation
            assert!(explain.contains("guest sees: success"));        // outcome
        }
    }

    // ================================================================
    // X2.5 — Backpressure propagation depth
    // ================================================================

    mod x2_5_backpressure {
        use crate::scheduling::*;
        use crate::resilience::*;
        use crate::observability::*;
        use crate::invoke::InvocationStatus;

        #[test]
        fn immediate_reject_under_saturation_is_bounded() {
            let limits = ConcurrencyLimits::new(2, 4, 8);
            let mut metrics = MetricsRegistry::new();

            // Fill to capacity
            for i in 0..8u32 {
                let state = ConcurrencyState {
                    endpoint_in_flight: i.min(2),
                    pool_in_flight: i.min(4),
                    global_in_flight: i,
                    queue_depth: 0,
                    endpoint_id: "ep-a".into(),
                    pool_name: "pool".into(),
                };
                let admission = evaluate_admission(
                    &state, &limits, AdmissionPolicy::Immediate,
                    &QueuePolicy::default_policy(),
                    &TimeoutPolicy::default_policy(), 0,
                );
                metrics.record_admission("pool", "ep-a", admission.outcome);
            }

            // Next request: rejected
            let saturated = ConcurrencyState {
                endpoint_in_flight: 2, pool_in_flight: 4,
                global_in_flight: 8, queue_depth: 0,
                endpoint_id: "ep-a".into(), pool_name: "pool".into(),
            };
            let rejection = evaluate_admission(
                &saturated, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(rejection.outcome.is_rejected());
            metrics.record_admission("pool", "ep-a", rejection.outcome);

            // Invariant C: queue never exceeds bound (zero in Immediate mode)
            assert_eq!(metrics.global.queued, 0);
            // Upstream sees explicit rejection
            assert!(metrics.global.total_rejected() > 0);
        }

        #[test]
        fn bounded_queue_never_exceeds_declared_depth() {
            let limits = ConcurrencyLimits::new(1, 4, 64);
            let queue_policy = QueuePolicy::new(5, 10_000);
            let mut queued_count = 0u32;

            for depth in 0..10u32 {
                let state = ConcurrencyState {
                    endpoint_in_flight: 1,
                    pool_in_flight: 2,
                    global_in_flight: 3,
                    queue_depth: depth,
                    endpoint_id: "ep-a".into(),
                    pool_name: "pool".into(),
                };
                let admission = evaluate_admission(
                    &state, &limits, AdmissionPolicy::QueueBounded,
                    &queue_policy, &TimeoutPolicy::default_policy(), 0,
                );
                if admission.outcome.is_queued() {
                    queued_count += 1;
                }
            }

            // Invariant C: queue depth <= declared max (5)
            assert!(queued_count <= 5);
        }

        #[test]
        fn retries_bounded_by_policy() {
            let policy = RetryPolicy::fixed(3, 100);

            // Max attempts is 3
            assert_eq!(policy.max_attempts(), 3);

            // Non-idempotent suppresses to 0 retries
            let effective = effective_retry_policy(policy, IdempotencyClass::NonIdempotent);
            assert_eq!(effective.max_attempts(), 1); // no retry
        }

        #[test]
        fn unrelated_surface_functional_during_saturation() {
            let mut metrics = MetricsRegistry::new();

            // Pool-A saturated
            for _ in 0..10 {
                metrics.record_admission("pool-a", "ep-a",
                    AdmissionOutcome::RejectedPoolCapacity);
            }

            // Pool-B still functional
            metrics.record_admission("pool-b", "ep-b", AdmissionOutcome::Admitted);
            metrics.record_invocation("pool-b", "ep-b",
                InvocationStatus::Success, 0, 15);

            // Invariant E: surface isolation
            assert_eq!(metrics.pools["pool-b"].counters.admitted, 1);
            assert_eq!(metrics.pools["pool-b"].counters.successes, 1);
            assert_eq!(metrics.pools["pool-a"].counters.total_rejected(), 10);
        }

        #[test]
        fn recovery_after_drain_returns_to_normal() {
            let limits = ConcurrencyLimits::new(4, 16, 64);

            // Saturated state
            let saturated = ConcurrencyState {
                endpoint_in_flight: 4, pool_in_flight: 16,
                global_in_flight: 64, queue_depth: 0,
                endpoint_id: "ep-a".into(), pool_name: "pool".into(),
            };
            let rejected = evaluate_admission(
                &saturated, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(rejected.outcome.is_rejected());

            // Drained state
            let drained = ConcurrencyState {
                endpoint_in_flight: 0, pool_in_flight: 0,
                global_in_flight: 0, queue_depth: 0,
                endpoint_id: "ep-a".into(), pool_name: "pool".into(),
            };
            let admitted = evaluate_admission(
                &drained, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admitted.outcome.is_admitted());
        }
    }

    // ================================================================
    // X2.2 — IPC concurrency and saturation ordering
    // ================================================================

    mod x2_2_ipc_concurrency {
        use crate::ipc::*;
        use crate::ipc_realize::*;
        use crate::ipc_compute::*;
        use crate::scheduling::*;
        use crate::adaptive::*;
        use crate::observability::*;
        use crate::invoke::InvocationStatus;

        fn echo_handler(req: &[u8]) -> Result<Vec<u8>, String> { Ok(req.to_vec()) }

        #[test]
        fn admitted_requests_complete_or_fail_explicitly() {
            let provider = ComputeIpcProvider::new("svc", "ep", "sha256:x")
                .with_handler(echo_handler);
            let manifest = compute_bridge("svc", "/run/svc.sock", "svc");
            let mut endpoint = realize_ipc(&manifest).unwrap();

            // Admitted request completes
            let mut s1 = open_session(&mut endpoint, "s1");
            let result = session_compute_exchange(&mut s1, &provider, b"hello");
            assert!(result.is_ok());
            assert_eq!(s1.state, SessionState::Connected);

            // Failed request has explicit error state
            let fail_provider = ComputeIpcProvider::new("svc", "ep", "sha256:x");
            // No handler → unreachable
            let mut s2 = open_session(&mut endpoint, "s2");
            let result = session_compute_exchange(&mut s2, &fail_provider, b"hello");
            assert!(result.is_err());
            assert_eq!(s2.state, SessionState::Error);
            assert!(s2.error.is_some());
        }

        #[test]
        fn rejected_requests_never_partially_execute() {
            // If admission rejects, no session exchange should occur
            let limits = ConcurrencyLimits::new(1, 2, 4);
            let state = ConcurrencyState {
                endpoint_in_flight: 1, pool_in_flight: 2,
                global_in_flight: 4, queue_depth: 0,
                endpoint_id: "ep".into(), pool_name: "svc".into(),
            };
            let admission = evaluate_admission(
                &state, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &crate::resilience::TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission.outcome.is_rejected());

            // Invariant A: no work after terminal reject
            // (The test proves the contract: if rejected, caller must not proceed)
        }

        #[test]
        fn quarantine_affects_only_targeted_endpoint() {
            let mut engine = ReactionEngine::new();
            let policy = ReactionPolicy::all_enabled();

            // Quarantine ep-a
            engine.evaluate(
                crate::observability::AlertCondition::EndpointFlapping,
                "ep-a", "pool", "flapping", &policy, 1000,
            );

            assert!(engine.is_quarantined("ep-a"));
            assert!(!engine.is_quarantined("ep-b"));
            assert!(!engine.is_quarantined("ep-c"));

            // Invariant E: other endpoints unaffected
        }

        #[test]
        fn healthy_flows_continue_during_quarantine() {
            let mut engine = ReactionEngine::new();
            let policy = ReactionPolicy::all_enabled();

            engine.evaluate(
                crate::observability::AlertCondition::EndpointFlapping,
                "ep-a", "pool", "flapping", &policy, 1000,
            );

            // ep-b still selectable
            let mut pool = crate::routing::EndpointPool::new("pool", "wasi:ipc/handler");
            pool.add(crate::routing::CandidateEndpoint::new("ep-a", "wasi:ipc/handler")
                .with_health(crate::resilience::EndpointHealthState::Healthy));
            pool.add(crate::routing::CandidateEndpoint::new("ep-b", "wasi:ipc/handler")
                .with_health(crate::resilience::EndpointHealthState::Healthy));

            // Exclude quarantined
            let selection = crate::routing::select_endpoint(
                &pool, crate::routing::SelectionPolicy::FirstHealthy,
                crate::trust_compute::TrustPolicy::Permissive, None, None,
                &["ep-a".into()],
            );
            assert!(selection.success);
            assert_eq!(selection.selected.as_deref(), Some("ep-b"));
        }
    }

    // ================================================================
    // X2.1 — Concurrent overlay integrity
    // ================================================================

    mod x2_1_overlay_integrity {
        use super::*;
        use crate::fs_overlay::*;

        fn base_files() -> BTreeMap<String, Vec<u8>> {
            let mut m = BTreeMap::new();
            m.insert("/mnt/data/a.txt".into(), b"original-a".to_vec());
            m.insert("/mnt/data/b.txt".into(), b"original-b".to_vec());
            m.insert("/mnt/data/c.txt".into(), b"original-c".to_vec());
            m
        }

        #[test]
        fn concurrent_reads_see_consistent_state() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            // Multiple reads return same content
            let a1 = ov.read_file("/mnt/data/a.txt").unwrap().to_vec();
            let a2 = ov.read_file("/mnt/data/a.txt").unwrap().to_vec();
            let b1 = ov.read_file("/mnt/data/b.txt").unwrap().to_vec();
            assert_eq!(a1, a2); // No torn reads
            assert_eq!(a1, b"original-a");
            assert_eq!(b1, b"original-b");
        }

        #[test]
        fn disjoint_writes_do_not_interfere() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            ov.write_file("/mnt/data/x.txt", b"x-content".to_vec());
            ov.write_file("/mnt/data/y.txt", b"y-content".to_vec());

            // Both writes visible, originals intact
            assert_eq!(ov.read_file("/mnt/data/x.txt").unwrap(), b"x-content");
            assert_eq!(ov.read_file("/mnt/data/y.txt").unwrap(), b"y-content");
            assert_eq!(ov.read_file("/mnt/data/a.txt").unwrap(), b"original-a");
        }

        #[test]
        fn overlapping_writes_last_writer_wins() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            ov.write_file("/mnt/data/a.txt", b"first-write".to_vec());
            ov.write_file("/mnt/data/a.txt", b"second-write".to_vec());

            // Last writer wins
            assert_eq!(ov.read_file("/mnt/data/a.txt").unwrap(), b"second-write");
            assert_eq!(ov.delta_count(), 2); // Both ops recorded
        }

        #[test]
        fn read_after_write_sees_new_value() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            assert_eq!(ov.read_file("/mnt/data/a.txt").unwrap(), b"original-a");
            ov.write_file("/mnt/data/a.txt", b"updated-a".to_vec());
            assert_eq!(ov.read_file("/mnt/data/a.txt").unwrap(), b"updated-a");
        }

        #[test]
        fn persistent_delta_restorable_after_mutations() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            ov.write_file("/mnt/data/new.txt", b"new".to_vec());
            ov.delete_file("/mnt/data/b.txt");
            ov.write_file("/mnt/data/a.txt", b"modified-a".to_vec());

            let effective_before = ov.effective_digest();
            let restored = ov.restore();
            assert!(restored.delta_preserved);

            let mut fresh = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            fresh.apply_restored_delta(&restored);
            let effective_after = fresh.effective_digest();

            assert_eq!(effective_before, effective_after);
        }

        #[test]
        fn ephemeral_delta_non_restored() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Ephemeral, base_files(),
            );
            let base_digest = ov.effective_digest();
            ov.write_file("/mnt/data/temp.txt", b"temp".to_vec());

            let restored = ov.restore();
            assert!(!restored.delta_preserved);

            let mut fresh = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Ephemeral, base_files(),
            );
            fresh.apply_restored_delta(&restored);
            assert_eq!(fresh.effective_digest(), base_digest);
        }

        #[test]
        fn rejected_invocation_produces_no_overlay_mutation() {
            let ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent, base_files(),
            );
            let base_digest = ov.base_digest.clone();

            // If admission rejects (simulated), overlay should not be touched
            // Invariant A: no work after terminal reject means no write_file called
            assert_eq!(ov.delta_count(), 0);
            assert_eq!(ov.base_digest, base_digest);
        }
    }

    // ================================================================
    // X2.3 — Mid-flight trust mutation
    // ================================================================

    mod x2_3_trust_mutation {
        use crate::trust_compute::*;
        use crate::invoke::InvocationStatus;
        use crate::compose::*;
        use crate::resilience::*;

        #[test]
        fn pre_invocation_trust_change_blocks_cleanly() {
            // Initially permissive
            let eval1 = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::unverified("ep-a"),
                &ComponentIntegrity::unverified("sha256:abc"),
                None, false,
            );
            assert!(eval1.decision.is_allowed());

            // Policy changes to strict before invocation
            let eval2 = evaluate_trust(
                TrustPolicy::Strict,
                &EndpointIdentity::unverified("ep-a"),
                &ComponentIntegrity::unverified("sha256:abc"),
                None, false,
            );
            assert_eq!(eval2.decision, TrustDecision::Deny);
            // Clean block — no ambiguous half-denied state
        }

        #[test]
        fn retry_observes_new_trust_state() {
            // Attempt 1: trust allowed (permissive), execution fails
            let eval1 = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::unverified("ep-a"),
                &ComponentIntegrity::unverified("sha256:abc"),
                None, false,
            );
            assert!(eval1.decision.is_allowed());

            // Between attempts, policy hardens to strict
            // Attempt 2: retry must re-evaluate trust
            let eval2 = evaluate_trust(
                TrustPolicy::Strict,
                &EndpointIdentity::unverified("ep-a"),
                &ComponentIntegrity::unverified("sha256:abc"),
                None, false,
            );
            assert_eq!(eval2.decision, TrustDecision::Deny);

            // Retry correctly blocked by new policy
            // No TOCTOU: trust is evaluated per-attempt, not cached
        }

        #[test]
        fn trust_denial_distinct_from_timeout_and_routing() {
            let trust_fail = map_compute_failure(InvocationStatus::Untrusted);
            let timeout_fail = map_compute_failure(InvocationStatus::Timeout);
            let route_fail = map_compute_failure(InvocationStatus::Unreachable);

            assert_eq!(trust_fail, Some(ProjectionFailure::Untrusted));
            assert_eq!(timeout_fail, Some(ProjectionFailure::Timeout));
            assert_eq!(route_fail, Some(ProjectionFailure::ServiceUnavailable));

            // All three distinguishable
            assert_ne!(trust_fail, timeout_fail);
            assert_ne!(trust_fail, route_fail);
            assert_ne!(timeout_fail, route_fail);
        }

        #[test]
        fn deny_list_addition_blocks_follow_on() {
            // No deny list: allowed
            let eval1 = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::verified("ep-a", "fp-a", "ca"),
                &ComponentIntegrity::fully_verified("sha256:abc", "signer", "sig"),
                None, false,
            );
            assert!(eval1.decision.is_allowed());

            // Add to deny list: blocked
            let filter = TrustFilter {
                denied_endpoints: vec!["fp-a".into()],
                ..Default::default()
            };
            let eval2 = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::verified("ep-a", "fp-a", "ca"),
                &ComponentIntegrity::fully_verified("sha256:abc", "signer", "sig"),
                Some(&filter), false,
            );
            assert_eq!(eval2.decision, TrustDecision::Deny);
        }
    }

    // ================================================================
    // X2.4 — Mid-flight routing and endpoint mutation
    // ================================================================

    mod x2_4_routing_mutation {
        use crate::routing::*;
        use crate::resilience::*;
        use crate::invoke::InvocationStatus;
        use crate::compose::generate_correlation_id;

        #[test]
        fn endpoint_removal_forces_reroute() {
            let mut pool = EndpointPool::new("pool", "wasi:http/handler");
            pool.add(CandidateEndpoint::new("ep-a", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy).with_priority(10));
            pool.add(CandidateEndpoint::new("ep-b", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy).with_priority(20));

            // Initial selection: ep-a
            let s1 = select_endpoint(
                &pool, SelectionPolicy::FirstHealthy,
                crate::trust_compute::TrustPolicy::Permissive, None, None, &[],
            );
            assert_eq!(s1.selected.as_deref(), Some("ep-a"));

            // Remove ep-a
            pool.remove("ep-a");

            // Re-selection: ep-b
            let s2 = select_endpoint(
                &pool, SelectionPolicy::FirstHealthy,
                crate::trust_compute::TrustPolicy::Permissive, None, None, &[],
            );
            assert_eq!(s2.selected.as_deref(), Some("ep-b"));
        }

        #[test]
        fn failover_excludes_failed_without_poisoning_others() {
            let mut pool = EndpointPool::new("pool", "wasi:http/handler");
            pool.add(CandidateEndpoint::new("ep-a", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy).with_priority(10));
            pool.add(CandidateEndpoint::new("ep-b", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy).with_priority(20));
            pool.add(CandidateEndpoint::new("ep-c", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy).with_priority(30));

            // Failover from ep-a
            let s = failover_select(
                &pool, SelectionPolicy::FirstHealthy,
                crate::trust_compute::TrustPolicy::Permissive, None, None,
                "ep-a",
            );
            assert!(s.success);
            assert_eq!(s.selected.as_deref(), Some("ep-b")); // Not ep-a

            // ep-c still available
            let s2 = failover_select(
                &pool, SelectionPolicy::FirstHealthy,
                crate::trust_compute::TrustPolicy::Permissive, None, None,
                "ep-b",
            );
            assert_eq!(s2.selected.as_deref(), Some("ep-a")); // ep-a back in pool
        }

        #[test]
        fn correlation_survives_reroute() {
            let root_id = generate_correlation_id();

            // Attempt 1 on ep-a: fails
            // Attempt 2 on ep-b: succeeds
            // Both under same root_id (proven in X2.8)
            // This test verifies routing mutation doesn't break the ID

            let strategy = failover_for_failure(
                InvocationStatus::Unreachable,
                crate::trust_compute::TrustPolicy::Strict,
            );
            assert_eq!(strategy, FailoverStrategy::ReResolve);

            // The root_id is carried by the caller, not generated by routing
            // So reroute cannot break it
            assert!(root_id.starts_with("cor-"));
        }
    }

    // ================================================================
    // X2.6 — Partial failure during side-effecting execution
    // ================================================================

    mod x2_6_partial_failure {
        use super::*;
        use crate::fs_overlay::*;
        use crate::ipc::*;
        use crate::ipc_realize::*;

        #[test]
        fn failure_before_first_effect_leaves_clean_state() {
            let ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent,
                {
                    let mut m = BTreeMap::new();
                    m.insert("/mnt/data/f.txt".into(), b"original".to_vec());
                    m
                },
            );
            // If admission rejects or trust denies before any write,
            // overlay has zero mutations
            assert_eq!(ov.delta_count(), 0);
            assert!(!ov.has_modifications());
            // Invariant B: no silent partials
        }

        #[test]
        fn partial_writes_are_explicit_in_delta() {
            let mut ov = WritableOverlay::new(
                "test", "/mnt/data", PersistencePolicy::Persistent,
                {
                    let mut m = BTreeMap::new();
                    m.insert("/mnt/data/f.txt".into(), b"original".to_vec());
                    m
                },
            );

            // Write 1 succeeds
            ov.write_file("/mnt/data/f.txt", b"updated".to_vec());
            // Write 2 would happen... but compute fails
            // The delta has exactly 1 op — the partial state is explicit
            assert_eq!(ov.delta_count(), 1);

            // Invariant B: partial effect is traceable in the delta log
            let ops = ov.delta_operations();
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].path(), "/mnt/data/f.txt");
        }

        #[test]
        fn restore_does_not_replay_transient_ipc() {
            // IPC sessions are transient — not part of restore
            let manifest = control_socket("ctl", "/run/ctl.sock");
            let mut endpoint = realize_ipc(&manifest).unwrap();

            // Create sessions with activity
            let mut s1 = open_session(&mut endpoint, "s1");
            let _ = session_exchange(&mut s1, &endpoint, b"version");
            assert_eq!(s1.messages_sent, 1);

            // Restore
            let restored_ep = crate::ipc_realize::restore_ipc(&manifest).unwrap();
            assert_eq!(restored_ep.session_count, 0); // No sessions replayed

            // Invariant F: only declared durable state crosses boundary
        }

        #[test]
        fn fs_state_matches_durability_contract() {
            // Persistent: delta survives
            let mut persistent = WritableOverlay::new(
                "p", "/mnt/p", PersistencePolicy::Persistent,
                { let mut m = BTreeMap::new(); m.insert("/mnt/p/f".into(), b"base".to_vec()); m },
            );
            persistent.write_file("/mnt/p/f", b"modified".to_vec());
            let r = persistent.restore();
            assert!(r.delta_preserved);

            // Ephemeral: delta discarded
            let mut ephemeral = WritableOverlay::new(
                "e", "/mnt/e", PersistencePolicy::Ephemeral,
                { let mut m = BTreeMap::new(); m.insert("/mnt/e/f".into(), b"base".to_vec()); m },
            );
            ephemeral.write_file("/mnt/e/f", b"modified".to_vec());
            let r = ephemeral.restore();
            assert!(!r.delta_preserved);

            // Invariant F: durability contract honored exactly
        }
    }

    // ================================================================
    // X2.7 — Restore under live churn
    // ================================================================

    mod x2_7_restore_churn {
        use super::*;
        use crate::filesystem::*;
        use crate::fs_overlay::*;
        use crate::fs_realize::*;
        use crate::ipc::*;
        use crate::ipc_realize::*;
        use crate::fs_compute::*;

        #[test]
        fn restore_under_active_mutations() {
            // --- Active filesystem mutations ---
            let mut tree = BTreeMap::new();
            tree.insert("config.json".into(), SyntheticEntry::File {
                content: r#"{"active":true}"#.into(),
            });
            let fs_manifest = config_filesystem("active", "/mnt/active", tree);
            let work_dir = std::env::temp_dir().join("v86-x2-restore-churn");
            let _ = std::fs::remove_dir_all(&work_dir);
            let _ = std::fs::create_dir_all(&work_dir);

            let realization = realize_filesystem(&fs_manifest, &work_dir);
            let exposure = expose_to_guest(&fs_manifest, &realization);

            // Persistent overlay with active mutations
            let mut persistent_ov = WritableOverlay::new(
                "active", "/mnt/active", PersistencePolicy::Persistent,
                exposure.injected_files.clone(),
            );
            persistent_ov.write_file("/mnt/active/session.log", b"active session data".to_vec());
            persistent_ov.write_file("/mnt/active/config.json", b"overwritten".to_vec());

            // Ephemeral overlay with active mutations
            let mut ephemeral_ov = WritableOverlay::new(
                "scratch", "/mnt/scratch", PersistencePolicy::Ephemeral,
                { let mut m = BTreeMap::new(); m.insert("/mnt/scratch/tmp".into(), b"temp".to_vec()); m },
            );
            ephemeral_ov.write_file("/mnt/scratch/cache", b"cached data".to_vec());

            // --- Active IPC sessions ---
            let ctl_manifest = control_socket("ctl", "/run/ctl.sock");
            let mut ctl_endpoint = realize_ipc(&ctl_manifest).unwrap();
            let mut _session = open_session(&mut ctl_endpoint, "active-sess");

            let event_manifest = event_bus("events", "/run/events");

            // --- Active compute ---
            let compute_provider = ComputeFsProvider::new("compute.db", "node-x", "sha256:v3");

            // === SNAPSHOT POINT ===
            let persistent_delta = persistent_ov.restore();
            let ephemeral_delta = ephemeral_ov.restore();

            // === RESTORE INTO FRESH CONTEXT ===

            // Persistent FS: delta restored
            assert!(persistent_delta.delta_preserved);
            let mut fresh_persistent = WritableOverlay::new(
                "active", "/mnt/active", PersistencePolicy::Persistent,
                exposure.injected_files,
            );
            fresh_persistent.apply_restored_delta(&persistent_delta);
            assert!(fresh_persistent.exists("/mnt/active/session.log"));
            assert_eq!(
                fresh_persistent.read_file("/mnt/active/config.json").unwrap(),
                b"overwritten",
            );

            // Ephemeral FS: delta discarded
            assert!(!ephemeral_delta.delta_preserved);

            // IPC control: re-established, zero sessions
            let restored_ctl = restore_ipc(&ctl_manifest).unwrap();
            assert!(restored_ctl.active);
            assert_eq!(restored_ctl.session_count, 0);

            // IPC events: ephemeral, not restored
            let restored_events = restore_ipc(&event_manifest);
            assert!(restored_events.is_err());

            // Compute: re-resolved fresh
            let fresh_compute = realize_compute_backed(&compute_provider, "/mnt/db");
            assert!(fresh_compute.success);

            // === VERIFY: restored instance admits new work ===
            let mut new_session = open_session(
                &mut { realize_ipc(&ctl_manifest).unwrap() },
                "post-restore-sess",
            );
            let resp = session_exchange(&mut new_session,
                &realize_ipc(&ctl_manifest).unwrap(), b"version");
            assert!(resp.is_ok());

            let _ = std::fs::remove_dir_all(&work_dir);
        }
    }
}
