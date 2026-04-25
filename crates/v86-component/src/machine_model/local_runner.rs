//! D2 — Local runner: execute an admitted deployment plan.
//!
//! Pipeline:
//!   admitted DeploymentPlan
//!     → materialize locally
//!     → select runtime
//!     → launch process
//!     → attach stdio
//!     → emit DeploymentInstance
//!
//! Doctrine: A runner executes an admitted plan; it does not decide admission.

use super::artifact_ref::*;
use super::machine_spec::*;
use super::deploy_plan::*;
use super::local_store::LocalStore;

// ================================================================
// Launch configuration
// ================================================================

/// Concrete launch configuration derived from an admitted plan.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LaunchConfig {
    /// Runtime command (e.g., "wasmtime").
    pub runtime: String,
    /// Command-line arguments.
    pub args: Vec<String>,
    /// Environment variables.
    pub env: Vec<(String, String)>,
    /// Working directory.
    pub cwd: String,
    /// Artifact digests used by this launch.
    pub artifact_digests: Vec<String>,
}

// ================================================================
// Deployment instance
// ================================================================

/// Record of a machine deployment instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentInstance {
    /// Machine identity (preserved from plan).
    pub machine_id: String,
    /// Machine name.
    pub machine_name: String,
    /// Launch configuration that was used.
    pub launch: LaunchConfig,
    /// Instance status.
    pub status: InstanceStatus,
    /// Process exit code (if completed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
    /// Instance-unique fields (non-deterministic).
    pub instance_meta: InstanceMeta,
}

/// Instance status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceStatus {
    Running,
    Completed,
    Failed,
    Refused,
}

/// Non-deterministic instance metadata.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstanceMeta {
    pub pid: u32,
    pub start_time: String,
    pub duration_ms: u64,
}

// ================================================================
// Launch errors
// ================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// Plan was not admitted.
    NotAdmitted { status: PlanStatus },
    /// Materialization has missing artifacts.
    MissingArtifacts { digests: Vec<String> },
    /// Runtime execution failed.
    RuntimeFailed { detail: String },
}

impl LaunchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAdmitted { .. } => "not_admitted",
            Self::MissingArtifacts { .. } => "missing_artifacts",
            Self::RuntimeFailed { .. } => "runtime_failed",
        }
    }
}

// ================================================================
// Local runner
// ================================================================

/// Execute an admitted deployment plan locally.
///
/// Steps:
///   1. Refuse non-admitted plans
///   2. Materialize all required artifacts
///   3. Refuse if any artifacts missing after materialization
///   4. Build launch configuration
///   5. Execute (via provided executor)
///   6. Capture output and build instance report
pub fn run_local<M, E>(
    plan: &DeploymentPlan,
    store: &mut LocalStore,
    materializer: M,
    executor: E,
) -> Result<DeploymentInstance, LaunchError>
where
    M: Fn(&mut LocalStore, &[PlanArtifact]) -> Vec<String>,
    E: FnOnce(&LaunchConfig) -> (i32, String, String, InstanceMeta),
{
    // Step 1: Refuse non-admitted plans
    if plan.status != PlanStatus::Admitted {
        return Err(LaunchError::NotAdmitted { status: plan.status });
    }

    // Step 2: Materialize
    let still_missing = materializer(store, &plan.required_artifacts);

    // Step 3: Refuse if missing
    if !still_missing.is_empty() {
        return Err(LaunchError::MissingArtifacts { digests: still_missing });
    }

    // Step 4: Build launch config
    let launch = build_launch_config(plan);

    // Step 5: Execute
    let (exit_code, stdout, stderr, meta) = executor(&launch);

    // Step 6: Build instance
    let status = if exit_code == 0 {
        InstanceStatus::Completed
    } else {
        InstanceStatus::Failed
    };

    Ok(DeploymentInstance {
        machine_id: plan.machine_id.clone(),
        machine_name: plan.machine_name.clone(),
        launch,
        status,
        exit_code: Some(exit_code),
        stdout,
        stderr,
        instance_meta: meta,
    })
}

/// Build a launch configuration from an admitted plan.
pub fn build_launch_config(plan: &DeploymentPlan) -> LaunchConfig {
    let kernel_digest = plan.required_artifacts.iter()
        .find(|a| a.role == ArtifactRole::Kernel)
        .map(|a| a.digest.clone())
        .unwrap_or_default();

    let mut args = vec![
        "run".into(),
        "--dir=.".into(),
        format!("--wasm-features=component-model"),
    ];

    // Add kernel path (store would resolve digest → path)
    args.push(format!("--kernel={}", kernel_digest));

    let artifact_digests: Vec<String> = plan.required_artifacts.iter()
        .map(|a| a.digest.clone())
        .collect();

    let mut env = vec![
        ("WASMMACHINE_ID".into(), plan.machine_id.clone()),
        ("WASMMACHINE_NAME".into(), plan.machine_name.clone()),
    ];

    LaunchConfig {
        runtime: "wasmtime".into(),
        args,
        env,
        cwd: "/workspace".into(),
        artifact_digests,
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::deployment::*;

    fn admitted_plan() -> DeploymentPlan {
        let mut spec = developer_spec("runner-test");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements::developer(),
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        let policy = DeploymentPolicy::local_dev();
        plan_deployment(&spec, &target, &policy)
    }

    fn denied_plan() -> DeploymentPlan {
        let mut spec = developer_spec("denied-test");
        spec.name = "tampered".into(); // tamper after seal would be needed
        // Actually build a denied plan properly
        let mut spec = developer_spec("denied-test");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements {
                cpu: 1,
                memory_bytes: 1024, // way too small
                storage_bytes: 1024,
                network: false,
            },
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        let policy = DeploymentPolicy::local_dev();
        plan_deployment(&spec, &target, &policy)
    }

    fn unsupported_plan() -> DeploymentPlan {
        let mut spec = developer_spec("unsupported-test");
        spec.seal();
        let target = cloud_target(TargetKind::Cloudflare, "global");
        let policy = DeploymentPolicy::local_dev(); // doesn't support cloudflare
        plan_deployment(&spec, &target, &policy)
    }

    fn test_meta() -> InstanceMeta {
        InstanceMeta {
            pid: 12345,
            start_time: "2026-04-25T00:00:00Z".into(),
            duration_ms: 150,
        }
    }

    /// Materializer that always succeeds (returns no missing).
    fn ok_materializer(_store: &mut LocalStore, _artifacts: &[PlanArtifact]) -> Vec<String> {
        Vec::new()
    }

    /// Materializer that leaves some artifacts missing.
    fn partial_materializer(_store: &mut LocalStore, artifacts: &[PlanArtifact]) -> Vec<String> {
        // Leave the last artifact as missing
        if let Some(last) = artifacts.last() {
            vec![last.digest.clone()]
        } else {
            Vec::new()
        }
    }

    /// Executor that succeeds.
    fn ok_executor(launch: &LaunchConfig) -> (i32, String, String, InstanceMeta) {
        (0, "machine started successfully\n".into(), String::new(), test_meta())
    }

    /// Executor that fails.
    fn fail_executor(launch: &LaunchConfig) -> (i32, String, String, InstanceMeta) {
        (1, String::new(), "runtime error: trap\n".into(), test_meta())
    }

    // ---- D2.1: refuses non-admitted plans ----

    #[test]
    fn d2_1_refuses_denied_plan() {
        let plan = denied_plan();
        assert_eq!(plan.status, PlanStatus::Denied);

        let mut store = LocalStore::new();
        let err = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap_err();
        assert_eq!(err.code(), "not_admitted");
    }

    #[test]
    fn d2_1_refuses_unsupported_plan() {
        let plan = unsupported_plan();
        assert_eq!(plan.status, PlanStatus::Unsupported);

        let mut store = LocalStore::new();
        let err = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap_err();
        assert_eq!(err.code(), "not_admitted");
    }

    // ---- D2.2: materializes all required artifacts before launch ----

    #[test]
    fn d2_2_materializes_before_launch() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let result = run_local(
            &plan,
            &mut store,
            |_store, artifacts| {
                // Materializer is called with artifacts list
                assert!(!artifacts.is_empty());
                Vec::new() // all present
            },
            ok_executor,
        ).unwrap();

        // If we got here, materialization ran before launch
        assert_eq!(result.status, InstanceStatus::Completed);
    }

    // ---- D2.3: refuses launch if materialization has missing refs ----

    #[test]
    fn d2_3_refuses_if_missing_after_materialize() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let err = run_local(&plan, &mut store, partial_materializer, |_| {
            panic!("should not execute with missing artifacts");
        }).unwrap_err();

        assert_eq!(err.code(), "missing_artifacts");
        match err {
            LaunchError::MissingArtifacts { digests } => {
                assert!(!digests.is_empty());
            }
            _ => panic!("expected MissingArtifacts"),
        }
    }

    // ---- D2.4: selects deterministic local runtime strategy ----

    #[test]
    fn d2_4_deterministic_launch_config() {
        let plan = admitted_plan();
        let c1 = build_launch_config(&plan);
        let c2 = build_launch_config(&plan);

        assert_eq!(c1.runtime, c2.runtime);
        assert_eq!(c1.args, c2.args);
        assert_eq!(c1.env, c2.env);
        assert_eq!(c1.cwd, c2.cwd);
        assert_eq!(c1.artifact_digests, c2.artifact_digests);
    }

    #[test]
    fn d2_4_runtime_is_wasmtime() {
        let plan = admitted_plan();
        let config = build_launch_config(&plan);
        assert_eq!(config.runtime, "wasmtime");
    }

    // ---- D2.5: records command, args, env, cwd, artifact digests ----

    #[test]
    fn d2_5_launch_config_complete() {
        let plan = admitted_plan();
        let config = build_launch_config(&plan);

        assert_eq!(config.runtime, "wasmtime");
        assert!(!config.args.is_empty());
        assert!(!config.env.is_empty());
        assert!(!config.cwd.is_empty());
        assert!(!config.artifact_digests.is_empty());

        // Env contains machine identity
        assert!(config.env.iter().any(|(k, _)| k == "WASMMACHINE_ID"));
        assert!(config.env.iter().any(|(k, _)| k == "WASMMACHINE_NAME"));
    }

    #[test]
    fn d2_5_artifact_digests_match_plan() {
        let plan = admitted_plan();
        let config = build_launch_config(&plan);

        for artifact in &plan.required_artifacts {
            assert!(config.artifact_digests.contains(&artifact.digest),
                "digest {} missing from launch config", artifact.digest);
        }
        assert_eq!(config.artifact_digests.len(), plan.required_artifacts.len());
    }

    // ---- D2.6: captures exit status ----

    #[test]
    fn d2_6_captures_success_exit() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap();
        assert_eq!(instance.exit_code, Some(0));
        assert_eq!(instance.status, InstanceStatus::Completed);
    }

    #[test]
    fn d2_6_captures_failure_exit() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, fail_executor).unwrap();
        assert_eq!(instance.exit_code, Some(1));
        assert_eq!(instance.status, InstanceStatus::Failed);
    }

    // ---- D2.7: captures stdout/stderr ----

    #[test]
    fn d2_7_captures_stdout() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap();
        assert!(instance.stdout.contains("machine started"));
    }

    #[test]
    fn d2_7_captures_stderr() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, fail_executor).unwrap();
        assert!(instance.stderr.contains("runtime error"));
    }

    // ---- D2.8: preserves machine_id across lifecycle ----

    #[test]
    fn d2_8_machine_id_preserved() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap();
        assert_eq!(instance.machine_id, plan.machine_id);
        assert!(!instance.machine_id.is_empty());
    }

    #[test]
    fn d2_8_machine_name_preserved() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap();
        assert_eq!(instance.machine_name, plan.machine_name);
    }

    // ---- D2.9: report deterministic except timestamps/durations/pids ----

    #[test]
    fn d2_9_deterministic_except_meta() {
        let plan = admitted_plan();

        let mut store1 = LocalStore::new();
        let i1 = run_local(&plan, &mut store1, ok_materializer, |launch| {
            (0, "out".into(), "err".into(), InstanceMeta {
                pid: 111, start_time: "t1".into(), duration_ms: 10,
            })
        }).unwrap();

        let mut store2 = LocalStore::new();
        let i2 = run_local(&plan, &mut store2, ok_materializer, |launch| {
            (0, "out".into(), "err".into(), InstanceMeta {
                pid: 222, start_time: "t2".into(), duration_ms: 20,
            })
        }).unwrap();

        // Deterministic fields match
        assert_eq!(i1.machine_id, i2.machine_id);
        assert_eq!(i1.machine_name, i2.machine_name);
        assert_eq!(i1.status, i2.status);
        assert_eq!(i1.exit_code, i2.exit_code);
        assert_eq!(i1.stdout, i2.stdout);
        assert_eq!(i1.stderr, i2.stderr);
        assert_eq!(i1.launch.runtime, i2.launch.runtime);
        assert_eq!(i1.launch.args, i2.launch.args);

        // Non-deterministic fields differ
        assert_ne!(i1.instance_meta.pid, i2.instance_meta.pid);
        assert_ne!(i1.instance_meta.start_time, i2.instance_meta.start_time);
    }

    // ---- JSON roundtrip ----

    #[test]
    fn instance_json_roundtrip() {
        let plan = admitted_plan();
        let mut store = LocalStore::new();

        let instance = run_local(&plan, &mut store, ok_materializer, ok_executor).unwrap();
        let json = serde_json::to_string_pretty(&instance).unwrap();
        let parsed: DeploymentInstance = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.machine_id, instance.machine_id);
        assert_eq!(parsed.status, InstanceStatus::Completed);
        assert_eq!(parsed.exit_code, Some(0));
    }
}
