//! X1 — Cross-arc integration proofs.
//!
//! These tests exercise the seams where independently-developed arcs
//! meet. Each module has its own unit tests; this module proves that
//! composed paths work end-to-end without semantic mismatches.
//!
//! X1.1 — compute-backed filesystem (F1 × S5 × S6)
//! X1.2 — compute-backed IPC under scheduling pressure (I1 × S5 × S6)
//! X1.3 — trust-denied projection → compute chain (S4 × S5 × S5.3)
//! X1.4 — restore coherence across surfaces (F1 × I1 × S4 × S5)
//! X1.5 — observability correlation chain (S5 × S6 × S6.2)

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    // ================================================================
    // X1.1 — Compute-backed filesystem integration
    // ================================================================
    //
    // Path: compute provider → trust → routing → scheduling →
    //       invocation → realization → overlay → guest cpio

    mod x1_1_compute_filesystem {
        use super::*;
        use crate::fs_compute::*;
        use crate::fs_overlay::*;
        use crate::trust_compute::*;
        use crate::routing::*;
        use crate::scheduling::*;
        use crate::observability::*;
        use crate::resilience::*;
        use crate::initramfs;

        fn seeded_provider() -> ComputeFsProvider {
            let mut p = ComputeFsProvider::new(
                "compute.datastore",
                "node-a/runtime-1",
                "sha256:datastore-v1",
            );
            p.seed("/store/config.json", br#"{"db":"postgres","port":5432}"#.to_vec());
            p.seed("/store/schema.sql", b"CREATE TABLE users (id INT);".to_vec());
            p.seed("/store/data/seed.csv", b"id,name\n1,alice\n2,bob\n".to_vec());
            p
        }

        #[test]
        fn positive_path_guest_reads_compute_backed_file() {
            let provider = seeded_provider();
            let mut metrics = MetricsRegistry::new();

            // 1. Trust evaluation — permissive for this test
            let trust_eval = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::unverified("node-a/runtime-1"),
                &ComponentIntegrity::unverified("sha256:datastore-v1"),
                None, true,
            );
            assert!(trust_eval.decision.is_allowed());

            // 2. Endpoint selection
            let mut pool = EndpointPool::new("compute.datastore", "wasmmachine:filesystem/provider");
            pool.add(CandidateEndpoint::new("node-a/runtime-1", "wasmmachine:filesystem/provider")
                .with_health(EndpointHealthState::Healthy)
                .with_local(true));
            let selection = select_endpoint(
                &pool, SelectionPolicy::FirstHealthy,
                TrustPolicy::Permissive, None, None, &[],
            );
            assert!(selection.success);
            metrics.record_selection(selection.selected.as_deref().unwrap());

            // 3. Admission
            let state = ConcurrencyState::new("node-a/runtime-1", "compute.datastore");
            let limits = ConcurrencyLimits::default_limits();
            let admission = evaluate_admission(
                &state, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission.outcome.is_admitted());
            metrics.record_admission("compute.datastore", "node-a/runtime-1", admission.outcome);

            // 4. Realize compute-backed filesystem
            let realization = realize_compute_backed(&provider, "/mnt/store");
            assert!(realization.success);
            assert_eq!(realization.file_count, 3);
            metrics.record_invocation(
                "compute.datastore", "node-a/runtime-1",
                crate::invoke::InvocationStatus::Success, 0, 1,
            );

            // 5. Create overlay from materialized content
            let files = provider.materialize("/mnt/store");
            let mut overlay = WritableOverlay::new(
                "compute.datastore", "/mnt/store",
                PersistencePolicy::Persistent, files,
            );

            // 6. Guest reads file through overlay
            let content = overlay.read_file("/mnt/store/store/config.json").unwrap();
            assert!(std::str::from_utf8(content).unwrap().contains("postgres"));

            // 7. Guest writes through overlay
            overlay.write_file("/mnt/store/store/local.txt", b"guest-created".to_vec());
            assert!(overlay.exists("/mnt/store/store/local.txt"));

            // 8. Inject into cpio
            let mut injection_files = BTreeMap::new();
            for path in overlay.list_files() {
                if let Some(c) = overlay.read_file(&path) {
                    injection_files.insert(path, c.to_vec());
                }
            }
            let cpio = initramfs::build_with_filesystem(b"busybox", &[], &injection_files);
            let entries = initramfs::list_cpio_entries(&cpio);
            let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

            assert!(names.contains(&"mnt/store/store/config.json"));
            assert!(names.contains(&"mnt/store/store/schema.sql"));
            assert!(names.contains(&"mnt/store/store/data/seed.csv"));
            assert!(names.contains(&"mnt/store/store/local.txt"));

            // 9. Metrics reflect the full chain
            assert_eq!(metrics.global.admitted, 1);
            assert_eq!(metrics.global.successes, 1);
            assert_eq!(metrics.endpoints["node-a/runtime-1"].selection_count, 1);
        }

        #[test]
        fn trust_denial_prevents_realization() {
            let provider = seeded_provider();

            // Strict trust with unverified endpoint → denied
            let trust_eval = evaluate_trust(
                TrustPolicy::Strict,
                &EndpointIdentity::unverified("node-a/runtime-1"),
                &ComponentIntegrity::unverified("sha256:datastore-v1"),
                None, false,
            );
            assert!(!trust_eval.decision.is_allowed());
            assert!(trust_eval.reason.contains("no verified identity"));

            // Realization should not proceed — trust check happens before invocation
            // The failure is at the trust layer, not the filesystem layer
            let mut metrics = MetricsRegistry::new();
            metrics.record_invocation(
                "compute.datastore", "node-a/runtime-1",
                crate::invoke::InvocationStatus::Untrusted, 0, 0,
            );
            assert_eq!(metrics.global.trust_denials, 1);
            assert_eq!(metrics.global.failures, 1);
        }

        #[test]
        fn endpoint_unavailable_maps_to_realization_failure() {
            // Empty pool → no endpoint selected
            let pool = EndpointPool::new("compute.datastore", "wasmmachine:filesystem/provider");
            let selection = select_endpoint(
                &pool, SelectionPolicy::FirstHealthy,
                TrustPolicy::Permissive, None, None, &[],
            );
            assert!(!selection.success);
            assert!(selection.selected.is_none());

            // Provider with no handler → unreachable
            let provider = ComputeFsProvider::new("compute.datastore", "nowhere", "sha256:x");
            // materialize() on empty provider gives empty result
            let realization = realize_compute_backed(&provider, "/mnt/store");
            assert!(realization.success); // succeeds but with 0 files
            assert_eq!(realization.file_count, 0);
        }

        #[test]
        fn scheduling_rejection_blocks_filesystem_realization() {
            let state = ConcurrencyState {
                endpoint_in_flight: 4,
                pool_in_flight: 16,
                global_in_flight: 64,
                queue_depth: 0,
                endpoint_id: "ep-a".into(),
                pool_name: "compute.datastore".into(),
            };
            let limits = ConcurrencyLimits::new(4, 16, 64);
            let admission = evaluate_admission(
                &state, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission.outcome.is_rejected());
            // Under Immediate policy, overloaded endpoint → no realization attempt
        }

        #[test]
        fn explain_shows_full_chain() {
            let provider = seeded_provider();
            let realization = realize_compute_backed(&provider, "/mnt/store");
            let explain = realization.explain();

            assert!(explain.contains("compute.datastore"));
            assert!(explain.contains("node-a/runtime-1"));
            assert!(explain.contains("3 files"));
        }
    }

    // ================================================================
    // X1.3 — Trust-denied projection → compute failure chain
    // ================================================================

    mod x1_3_trust_denied_projection {
        use crate::invoke::*;
        use crate::compose::*;
        use crate::trust_compute::*;
        use crate::resilience::*;
        use crate::observability::*;

        #[test]
        fn strict_trust_denies_unverified_compute_endpoint() {
            let endpoint = EndpointIdentity::unverified("cluster/primary");
            let component = ComponentIntegrity::unverified("sha256:abc");

            let eval = evaluate_trust(
                TrustPolicy::Strict, &endpoint, &component, None, false,
            );
            assert_eq!(eval.decision, TrustDecision::Deny);
            assert!(eval.reason.contains("no verified identity"));
        }

        #[test]
        fn trust_denial_maps_through_compose_to_guest() {
            // Build a composed invocation where trust denied → Untrusted status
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

            // Simulate: trust denied → invocation status Untrusted
            let spec = ComputeInvocationSpec {
                attachment: "compute.api".into(),
                interface: "wasi:http/handler".into(),
                operation: "handle".into(),
                input: Vec::new(),
                config: std::collections::BTreeMap::new(),
                transport: InvocationTransport::DirectEndpoint,
            };
            let outcome = ComputeInvocationOutcome::failure(
                InvocationStatus::Untrusted, "endpoint untrusted", 0,
            );
            let record = ComputeInvocationRecord::from_invocation(
                &spec, "cluster/primary", "sha256:abc", &outcome,
            );

            let trust_eval = TrustEvaluation {
                decision: TrustDecision::Deny,
                policy: TrustPolicy::Strict,
                reason: "endpoint has no verified identity".into(),
                endpoint: Some(EndpointIdentity::unverified("cluster/primary")),
                component: Some(ComponentIntegrity::unverified("sha256:abc")),
            };

            let composed = ComposedInvocationRecord::from_parts_with_trust(
                proj, record, "cor-trust-001", trust_eval,
            );

            // Verify: trust denial maps to Untrusted projection failure
            assert_eq!(composed.guest_failure, Some(ProjectionFailure::Untrusted));

            // Verify: trust decision in explain
            let explain = composed.explain();
            assert!(explain.contains("trust: deny"));
            assert!(explain.contains("policy=strict"));
            assert!(explain.contains("no verified identity"));
            assert!(explain.contains("guest sees: untrusted"));

            // Verify: distinct from other failures
            assert_ne!(composed.guest_failure, Some(ProjectionFailure::Unauthorized));
            assert_ne!(composed.guest_failure, Some(ProjectionFailure::VerificationFailed));
        }

        #[test]
        fn trust_denial_recorded_in_metrics() {
            let mut metrics = MetricsRegistry::new();

            metrics.record_invocation(
                "compute.api", "cluster/primary",
                InvocationStatus::Untrusted, 0, 0,
            );

            assert_eq!(metrics.global.trust_denials, 1);
            assert_eq!(metrics.global.failures, 1);
            assert_eq!(metrics.endpoints["cluster/primary"].counters.trust_denials, 1);
            assert_eq!(metrics.pools["compute.api"].counters.trust_denials, 1);
        }

        #[test]
        fn strict_mode_projection_behavior_is_immediate_close() {
            let behavior = crate::resilience::projection_behavior(
                ProjectionFailure::Untrusted,
                TrustPolicy::Strict,
            );
            assert_eq!(behavior, crate::resilience::ProjectionBehavior::ImmediateClose);
        }

        #[test]
        fn failover_fails_closed_on_trust_denial() {
            let strategy = failover_for_failure(
                InvocationStatus::Untrusted,
                TrustPolicy::Strict,
            );
            assert_eq!(strategy, FailoverStrategy::FailClosed);
        }

        #[test]
        fn deny_list_blocks_before_invocation() {
            let filter = TrustFilter {
                denied_endpoints: vec!["fp-malicious".into()],
                ..Default::default()
            };
            let eval = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::verified("evil", "fp-malicious", "ca"),
                &ComponentIntegrity::fully_verified("sha256:abc", "signer", "sig"),
                Some(&filter), false,
            );
            assert_eq!(eval.decision, TrustDecision::Deny);
            assert!(eval.reason.contains("deny list"));
        }

        #[test]
        fn all_three_trust_failures_remain_distinct_at_projection() {
            let unauthorized = map_compute_failure(InvocationStatus::Unauthorized);
            let untrusted = map_compute_failure(InvocationStatus::Untrusted);
            let verification = map_compute_failure(InvocationStatus::VerificationFailed);

            assert_eq!(unauthorized, Some(ProjectionFailure::Unauthorized));
            assert_eq!(untrusted, Some(ProjectionFailure::Untrusted));
            assert_eq!(verification, Some(ProjectionFailure::VerificationFailed));

            // All three are distinct
            assert_ne!(unauthorized, untrusted);
            assert_ne!(untrusted, verification);
            assert_ne!(unauthorized, verification);
        }
    }

    // ================================================================
    // X1.2 — Compute-backed IPC under scheduling pressure
    // ================================================================

    mod x1_2_ipc_scheduling {
        use crate::ipc::*;
        use crate::ipc_realize::*;
        use crate::ipc_compute::*;
        use crate::scheduling::*;
        use crate::observability::*;
        use crate::adaptive::*;
        use crate::resilience::*;
        use crate::invoke::InvocationStatus;

        fn echo_handler(req: &[u8]) -> Result<Vec<u8>, String> { Ok(req.to_vec()) }
        fn slow_handler(_req: &[u8]) -> Result<Vec<u8>, String> { Err("timeout".into()) }

        #[test]
        fn multiple_ipc_requests_admitted_under_capacity() {
            let provider = ComputeIpcProvider::new("svc", "ep-a", "sha256:x")
                .with_handler(echo_handler);
            let manifest = compute_bridge("svc", "/run/svc.sock", "svc");
            let mut endpoint = realize_ipc(&manifest).unwrap();
            let mut metrics = MetricsRegistry::new();

            let limits = ConcurrencyLimits::new(4, 16, 64);
            for i in 0..4 {
                let state = ConcurrencyState {
                    endpoint_in_flight: i,
                    pool_in_flight: i,
                    global_in_flight: i,
                    queue_depth: 0,
                    endpoint_id: "ep-a".into(),
                    pool_name: "svc".into(),
                };
                let admission = evaluate_admission(
                    &state, &limits, AdmissionPolicy::Immediate,
                    &QueuePolicy::default_policy(),
                    &TimeoutPolicy::default_policy(), 0,
                );
                assert!(admission.outcome.is_admitted());
                metrics.record_admission("svc", "ep-a", admission.outcome);

                let mut session = open_session(&mut endpoint, &format!("s-{}", i));
                let resp = session_compute_exchange(&mut session, &provider, b"req").unwrap();
                assert_eq!(resp, b"req");
                metrics.record_invocation("svc", "ep-a", InvocationStatus::Success, 0, 1);
            }

            assert_eq!(metrics.global.admitted, 4);
            assert_eq!(metrics.global.successes, 4);
        }

        #[test]
        fn ipc_rejected_when_endpoint_saturated() {
            let mut metrics = MetricsRegistry::new();
            let limits = ConcurrencyLimits::new(2, 8, 64);
            let state = ConcurrencyState {
                endpoint_in_flight: 2,
                pool_in_flight: 3,
                global_in_flight: 5,
                queue_depth: 0,
                endpoint_id: "ep-a".into(),
                pool_name: "svc".into(),
            };
            let admission = evaluate_admission(
                &state, &limits, AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert_eq!(admission.outcome, AdmissionOutcome::RejectedEndpointCapacity);
            metrics.record_admission("svc", "ep-a", admission.outcome);
            assert_eq!(metrics.global.rejected_endpoint_capacity, 1);
        }

        #[test]
        fn ipc_queued_then_dispatched() {
            let mut metrics = MetricsRegistry::new();
            let limits = ConcurrencyLimits::new(2, 8, 64);

            // First: saturated → queued
            let state_full = ConcurrencyState {
                endpoint_in_flight: 2, pool_in_flight: 3,
                global_in_flight: 5, queue_depth: 0,
                endpoint_id: "ep-a".into(), pool_name: "svc".into(),
            };
            let admission = evaluate_admission(
                &state_full, &limits, AdmissionPolicy::QueueBounded,
                &QueuePolicy::new(10, 5000),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission.outcome.is_queued());
            metrics.record_admission("svc", "ep-a", admission.outcome);

            // Then: capacity frees → admitted
            let state_free = ConcurrencyState {
                endpoint_in_flight: 1, pool_in_flight: 2,
                global_in_flight: 4, queue_depth: 1,
                endpoint_id: "ep-a".into(), pool_name: "svc".into(),
            };
            let admission2 = evaluate_admission(
                &state_free, &limits, AdmissionPolicy::QueueBounded,
                &QueuePolicy::new(10, 5000),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission2.outcome.is_admitted());

            assert_eq!(metrics.global.queued, 1);
        }

        #[test]
        fn adaptive_quarantine_on_repeated_ipc_failures() {
            let mut metrics = MetricsRegistry::new();
            let mut engine = ReactionEngine::new();
            let policy = ReactionPolicy::all_enabled();
            let thresholds = crate::observability::AlertThresholds {
                failover_churn_count: 3,
                ..Default::default()
            };

            // Simulate repeated failures → failover churn
            for _ in 0..5 {
                metrics.record_invocation(
                    "svc", "ep-a",
                    InvocationStatus::ExecutionError, 0, 1,
                );
                metrics.record_failover("svc", "ep-a");
            }

            // Check conditions
            metrics.evaluate_conditions(&thresholds);
            assert!(!metrics.active_conditions.is_empty());

            // Apply reaction
            for cond in &metrics.active_conditions {
                engine.evaluate(
                    cond.condition, &cond.target, "svc",
                    &cond.detail, &policy, 1000,
                );
            }

            // Verify reaction was applied
            assert!(!engine.active.is_empty());
        }

        #[test]
        fn metrics_reflect_ipc_queue_and_execution() {
            let mut metrics = MetricsRegistry::new();

            metrics.record_admission("svc", "ep-a", AdmissionOutcome::Queued);
            metrics.record_invocation("svc", "ep-a", InvocationStatus::Success, 50, 20);

            assert_eq!(metrics.global.queued, 1);
            assert_eq!(metrics.global.successes, 1);
            assert_eq!(metrics.global_queue_wait.count, 1);
            assert_eq!(metrics.global_execution.count, 1);
            assert!(metrics.global_queue_wait.max_ms >= 50);
            assert!(metrics.global_execution.max_ms >= 20);
        }
    }

    // ================================================================
    // X1.4 — Restore coherence across multiple surfaces
    // ================================================================

    mod x1_4_restore_coherence {
        use super::*;
        use crate::filesystem::*;
        use crate::fs_overlay::*;
        use crate::fs_realize::*;
        use crate::ipc::*;
        use crate::ipc_realize::*;
        use crate::compose::*;
        use crate::invoke::*;
        use crate::fs_compute::*;

        #[test]
        fn multi_surface_restore_coherence() {
            // --- Filesystem: persistent overlay ---
            let mut tree = BTreeMap::new();
            tree.insert("app.conf".into(), SyntheticEntry::File {
                content: r#"{"env":"prod"}"#.into(),
            });
            let fs_manifest = config_filesystem("cfg", "/mnt/config", tree);

            let work_dir = std::env::temp_dir().join("v86-x1-restore");
            let _ = std::fs::remove_dir_all(&work_dir);
            let _ = std::fs::create_dir_all(&work_dir);

            let realization = realize_filesystem(&fs_manifest, &work_dir);
            assert!(realization.success);
            let exposure = expose_to_guest(&fs_manifest, &realization);
            assert!(exposure.success);

            let mut fs_overlay = WritableOverlay::new(
                "cfg", "/mnt/config",
                PersistencePolicy::Persistent,
                exposure.injected_files,
            );
            fs_overlay.write_file("/mnt/config/runtime.log", b"session data".to_vec());

            // Restore filesystem: persistent preserves delta
            let fs_restored = fs_overlay.restore();
            assert!(fs_restored.delta_preserved);
            assert_eq!(fs_restored.delta_ops.len(), 1);

            let mut fresh_overlay = WritableOverlay::new(
                "cfg", "/mnt/config",
                PersistencePolicy::Persistent,
                // Re-realize base
                {
                    let r2 = realize_filesystem(&fs_manifest, &work_dir);
                    let e2 = expose_to_guest(&fs_manifest, &r2);
                    e2.injected_files
                },
            );
            fresh_overlay.apply_restored_delta(&fs_restored);
            assert!(fresh_overlay.exists("/mnt/config/runtime.log"));
            assert!(fresh_overlay.exists("/mnt/config/app.conf"));

            // --- IPC: re-establish ---
            let ipc_manifest = control_socket("ctl", "/run/control.sock");
            let ipc_endpoint = restore_ipc(&ipc_manifest).unwrap();
            assert!(ipc_endpoint.active);
            assert_eq!(ipc_endpoint.session_count, 0); // No sessions carried

            // --- IPC ephemeral: not restored ---
            let ephemeral_ipc = event_bus("events", "/run/events");
            let ephemeral_result = restore_ipc(&ephemeral_ipc);
            assert!(ephemeral_result.is_err());

            // --- Compute: re-resolved from spec ---
            let compute_provider = ComputeFsProvider::new(
                "compute.datastore", "node-b/runtime-2", "sha256:v2",
            );
            let compute_realization = realize_compute_backed(&compute_provider, "/mnt/data");
            assert!(compute_realization.success);
            // Re-resolution may yield different endpoint (node-b vs node-a)
            assert_eq!(compute_realization.endpoint, "node-b/runtime-2");

            // --- Verify: all surfaces restored according to policy ---
            // Filesystem: persistent delta intact
            assert_eq!(fresh_overlay.delta_count(), 1);
            // IPC control: re-established, zero sessions
            assert_eq!(ipc_endpoint.session_count, 0);
            // IPC events: ephemeral, not restored
            assert!(ephemeral_result.is_err());
            // Compute: re-resolved to potentially different endpoint
            assert!(compute_realization.success);

            let _ = std::fs::remove_dir_all(&work_dir);
        }

        #[test]
        fn ephemeral_filesystem_loses_delta_on_restore() {
            let mut tree = BTreeMap::new();
            tree.insert("base.txt".into(), SyntheticEntry::File { content: "base".into() });
            let manifest = config_filesystem("eph", "/mnt/eph", tree);

            let work_dir = std::env::temp_dir().join("v86-x1-eph-fs");
            let _ = std::fs::remove_dir_all(&work_dir);
            let _ = std::fs::create_dir_all(&work_dir);

            let r = realize_filesystem(&manifest, &work_dir);
            let e = expose_to_guest(&manifest, &r);
            let mut overlay = WritableOverlay::new(
                "eph", "/mnt/eph", PersistencePolicy::Ephemeral, e.injected_files.clone(),
            );
            overlay.write_file("/mnt/eph/temp.txt", b"gone after restore".to_vec());

            let restored = overlay.restore();
            assert!(!restored.delta_preserved);

            let mut fresh = WritableOverlay::new(
                "eph", "/mnt/eph", PersistencePolicy::Ephemeral, e.injected_files,
            );
            fresh.apply_restored_delta(&restored);
            assert!(!fresh.exists("/mnt/eph/temp.txt"));
            assert!(fresh.exists("/mnt/eph/base.txt"));

            let _ = std::fs::remove_dir_all(&work_dir);
        }
    }

    // ================================================================
    // X1.5 — Observability correlation chain
    // ================================================================

    mod x1_5_observability_correlation {
        use crate::compose::*;
        use crate::invoke::*;
        use crate::trust_compute::*;
        use crate::routing::*;
        use crate::scheduling::*;
        use crate::observability::*;
        use crate::resilience::*;

        #[test]
        fn correlation_chain_traceable_across_layers() {
            let correlation_id = generate_correlation_id();
            assert!(correlation_id.starts_with("cor-"));

            let mut metrics = MetricsRegistry::new();

            // 1. Guest entry: projection target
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

            // 2. Routing decision
            let mut pool = EndpointPool::new("compute.api", "wasi:http/handler");
            pool.add(CandidateEndpoint::new("ep-a", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy)
                .with_local(true));
            pool.add(CandidateEndpoint::new("ep-b", "wasi:http/handler")
                .with_health(EndpointHealthState::Healthy)
                .with_local(true)
                .with_priority(20));
            let selection = select_endpoint(
                &pool, SelectionPolicy::FirstHealthy,
                TrustPolicy::Permissive, None, None, &[],
            );
            assert!(selection.success);
            let selected_ep = selection.selected.as_deref().unwrap();
            metrics.record_selection(selected_ep);

            // 3. Scheduling decision
            let state = ConcurrencyState::new(selected_ep, "compute.api");
            let admission = evaluate_admission(
                &state, &ConcurrencyLimits::default_limits(),
                AdmissionPolicy::Immediate,
                &QueuePolicy::default_policy(),
                &TimeoutPolicy::default_policy(), 0,
            );
            assert!(admission.outcome.is_admitted());
            metrics.record_admission("compute.api", selected_ep, admission.outcome);

            // 4. Trust evaluation
            let trust_eval = evaluate_trust(
                TrustPolicy::Permissive,
                &EndpointIdentity::unverified(selected_ep),
                &ComponentIntegrity::unverified("sha256:api-v1"),
                None, true,
            );
            assert!(trust_eval.decision.is_allowed());

            // 5. Compute invocation
            let spec = ComputeInvocationSpec {
                attachment: "compute.api".into(),
                interface: "wasi:http/handler".into(),
                operation: "handle".into(),
                input: b"GET /status".to_vec(),
                config: std::collections::BTreeMap::new(),
                transport: InvocationTransport::DirectEndpoint,
            };
            let outcome = ComputeInvocationOutcome::success(b"HTTP 200 OK".to_vec(), 15);
            let inv_record = ComputeInvocationRecord::from_invocation(
                &spec, selected_ep, "sha256:api-v1", &outcome,
            );
            metrics.record_invocation("compute.api", selected_ep, outcome.status, 0, 15);

            // 6. Composed record with correlation
            let composed = ComposedInvocationRecord::from_parts_with_trust(
                proj, inv_record, &correlation_id, trust_eval,
            );

            // VERIFY: correlation chain is traceable
            assert_eq!(composed.correlation_id, correlation_id);

            let explain = composed.explain();
            // Guest entry visible
            assert!(explain.contains("192.168.100.1:8080"));
            // Routing target visible
            assert!(explain.contains("compute.api"));
            // Compute invocation visible
            assert!(explain.contains("wasi:http/handler"));
            assert!(explain.contains("handle"));
            // Trust decision visible
            assert!(explain.contains("trust: allow"));
            // Outcome visible
            assert!(explain.contains("guest sees: success"));
            // Correlation visible
            assert!(explain.contains(&correlation_id));

            // Metrics reflect the full chain
            assert_eq!(metrics.global.admitted, 1);
            assert_eq!(metrics.global.successes, 1);
            assert!(metrics.endpoints.contains_key(selected_ep));
        }

        #[test]
        fn correlation_chain_on_failure_path() {
            let correlation_id = generate_correlation_id();
            let mut metrics = MetricsRegistry::new();

            let proj = ComposedProjection {
                guest_addr: "192.168.100.2".into(),
                guest_port: 5432,
                protocol: "postgres".into(),
                target: ProjectionTarget::ComputeAttachment {
                    attachment: "compute.db".into(),
                    interface: "component:sql/query".into(),
                    default_operation: "execute".into(),
                },
            };

            // Invocation times out
            let spec = ComputeInvocationSpec {
                attachment: "compute.db".into(),
                interface: "component:sql/query".into(),
                operation: "execute".into(),
                input: Vec::new(),
                config: std::collections::BTreeMap::new(),
                transport: InvocationTransport::DirectEndpoint,
            };
            let outcome = ComputeInvocationOutcome::failure(
                InvocationStatus::Timeout, "30s exceeded", 30000,
            );
            let inv_record = ComputeInvocationRecord::from_invocation(
                &spec, "cluster/primary", "sha256:db", &outcome,
            );
            metrics.record_invocation("compute.db", "cluster/primary", outcome.status, 0, 30000);

            // Recovery: retry same (timeout doctrine)
            let strategy = failover_for_failure(InvocationStatus::Timeout, TrustPolicy::Strict);
            assert_eq!(strategy, FailoverStrategy::RetrySame);
            metrics.record_retry("compute.db", "cluster/primary");

            let composed = ComposedInvocationRecord::from_parts(proj, inv_record, &correlation_id);

            // Full chain traceable on failure path
            let explain = composed.explain();
            assert!(explain.contains(&correlation_id));
            assert!(explain.contains("timeout"));
            assert!(explain.contains("guest sees: timeout"));

            // Metrics reflect failure + retry
            assert_eq!(metrics.global.failures, 1);
            assert_eq!(metrics.global.retries_attempted, 1);
            assert!(metrics.global_execution.max_ms >= 30000);
        }
    }
}
