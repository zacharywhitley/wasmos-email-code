//! D4 — Remote runner contract.
//!
//! Remote deployment is local deployment with an explicit trust
//! boundary and serialized proof envelope.
//!
//! Pipeline:
//!   admitted DeploymentPlan
//!     → serialize ExecutionRequest
//!     → transfer/materialize required artifacts
//!     → execute remotely
//!     → deserialize ExecutionResponse
//!     → return DeploymentInstance
//!
//! The remote side verifies blobs before launch.
//! The remote side cannot mutate MachineSpec identity.
//! Transport failures differ from execution failures.

use super::deploy_plan::*;
use super::local_runner::*;

// ================================================================
// Execution request (sent to remote)
// ================================================================

/// Serialized execution request for a remote runner.
///
/// Contains everything the remote side needs to materialize
/// and execute, but not the blobs themselves (those transfer
/// separately via the artifact store protocol).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionRequest {
    /// Protocol version.
    pub protocol_version: String,
    /// Machine identity (immutable across the boundary).
    pub machine_id: String,
    /// Machine name.
    pub machine_name: String,
    /// Artifact digests required for execution.
    pub required_digests: Vec<ArtifactDigest>,
    /// Launch configuration.
    pub launch: LaunchConfig,
    /// Execution constraints.
    pub constraints: ExecutionConstraints,
}

/// An artifact digest with its role.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactDigest {
    pub digest: String,
    pub size: u64,
    pub media_type: String,
    pub role: ArtifactRole,
}

/// Constraints the remote runner must honor.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionConstraints {
    /// Maximum execution time in milliseconds.
    pub timeout_ms: u64,
    /// Whether the remote must verify all blobs before launch.
    pub verify_before_launch: bool,
    /// Whether network access is permitted during execution.
    pub network_permitted: bool,
}

pub const PROTOCOL_VERSION: &str = "wasmmachine-remote/v1";

// ================================================================
// Execution response (returned from remote)
// ================================================================

/// Serialized execution response from a remote runner.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionResponse {
    /// Protocol version (must match request).
    pub protocol_version: String,
    /// Machine identity (must match request).
    pub machine_id: String,
    /// Execution outcome.
    pub outcome: ExecutionOutcome,
    /// Exit code (if execution completed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
    /// Remote-side metadata.
    pub remote_meta: RemoteMeta,
}

/// Execution outcome at the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionOutcome {
    /// Execution completed (check exit_code for success/failure).
    Completed,
    /// Remote denied execution (policy, resource, capability).
    Denied,
    /// Materialization failed (missing/tampered blobs).
    MaterializationFailed,
    /// Execution timed out.
    TimedOut,
    /// Runtime error (crash, trap).
    RuntimeError,
}

/// Metadata from the remote execution environment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteMeta {
    pub remote_host: String,
    pub remote_pid: u32,
    pub duration_ms: u64,
}

// ================================================================
// Remote errors
// ================================================================

/// Remote deployment failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// Plan was not admitted locally.
    NotAdmitted { status: PlanStatus },
    /// Transport failed (connection, timeout, protocol).
    TransportFailed { detail: String },
    /// Remote denied execution.
    RemoteDenied { reason: String },
    /// Remote materialization failed.
    RemoteMaterializationFailed { missing: Vec<String> },
    /// Remote execution failed (runtime error).
    RemoteExecutionFailed { detail: String },
    /// Protocol mismatch.
    ProtocolMismatch { expected: String, got: String },
    /// Machine identity tampered at remote.
    IdentityMismatch { expected: String, got: String },
}

impl RemoteError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAdmitted { .. } => "not_admitted",
            Self::TransportFailed { .. } => "transport_failed",
            Self::RemoteDenied { .. } => "remote_denied",
            Self::RemoteMaterializationFailed { .. } => "materialization_failed",
            Self::RemoteExecutionFailed { .. } => "remote_execution_failed",
            Self::ProtocolMismatch { .. } => "protocol_mismatch",
            Self::IdentityMismatch { .. } => "identity_mismatch",
        }
    }

    pub fn is_transport(&self) -> bool {
        matches!(self, Self::TransportFailed { .. })
    }

    pub fn is_execution(&self) -> bool {
        matches!(self, Self::RemoteExecutionFailed { .. })
    }
}

// ================================================================
// Request builder
// ================================================================

/// Build an execution request from an admitted deployment plan.
pub fn build_request(
    plan: &DeploymentPlan,
    constraints: ExecutionConstraints,
) -> Result<ExecutionRequest, RemoteError> {
    if plan.status != PlanStatus::Admitted {
        return Err(RemoteError::NotAdmitted { status: plan.status });
    }

    let required_digests = plan.required_artifacts.iter().map(|a| {
        ArtifactDigest {
            digest: a.digest.clone(),
            size: a.size,
            media_type: a.media_type.clone(),
            role: a.role,
        }
    }).collect();

    Ok(ExecutionRequest {
        protocol_version: PROTOCOL_VERSION.into(),
        machine_id: plan.machine_id.clone(),
        machine_name: plan.machine_name.clone(),
        required_digests,
        launch: build_launch_config(plan),
        constraints,
    })
}

/// Default execution constraints.
pub fn default_constraints(plan: &DeploymentPlan) -> ExecutionConstraints {
    ExecutionConstraints {
        timeout_ms: 300_000, // 5 minutes
        verify_before_launch: true,
        network_permitted: plan.target.resources.network,
    }
}

// ================================================================
// Response processing
// ================================================================

/// Process a remote execution response into a DeploymentInstance.
///
/// Validates protocol version and machine identity before
/// accepting the response.
pub fn process_response(
    request: &ExecutionRequest,
    response: &ExecutionResponse,
) -> Result<DeploymentInstance, RemoteError> {
    // Validate protocol version
    if response.protocol_version != PROTOCOL_VERSION {
        return Err(RemoteError::ProtocolMismatch {
            expected: PROTOCOL_VERSION.into(),
            got: response.protocol_version.clone(),
        });
    }

    // Validate machine identity preserved
    if response.machine_id != request.machine_id {
        return Err(RemoteError::IdentityMismatch {
            expected: request.machine_id.clone(),
            got: response.machine_id.clone(),
        });
    }

    // Map outcome to instance
    match response.outcome {
        ExecutionOutcome::Completed => {
            let exit_code = response.exit_code.unwrap_or(0);
            Ok(DeploymentInstance {
                machine_id: response.machine_id.clone(),
                machine_name: request.machine_name.clone(),
                launch: request.launch.clone(),
                status: if exit_code == 0 {
                    InstanceStatus::Completed
                } else {
                    InstanceStatus::Failed
                },
                exit_code: response.exit_code,
                stdout: response.stdout.clone(),
                stderr: response.stderr.clone(),
                instance_meta: InstanceMeta {
                    pid: response.remote_meta.remote_pid,
                    start_time: String::new(), // remote doesn't expose wall clock
                    duration_ms: response.remote_meta.duration_ms,
                },
            })
        }
        ExecutionOutcome::Denied => {
            Err(RemoteError::RemoteDenied {
                reason: response.stderr.clone(),
            })
        }
        ExecutionOutcome::MaterializationFailed => {
            Err(RemoteError::RemoteMaterializationFailed {
                missing: vec![response.stderr.clone()],
            })
        }
        ExecutionOutcome::TimedOut => {
            Err(RemoteError::RemoteExecutionFailed {
                detail: "execution timed out".into(),
            })
        }
        ExecutionOutcome::RuntimeError => {
            Err(RemoteError::RemoteExecutionFailed {
                detail: response.stderr.clone(),
            })
        }
    }
}

// ================================================================
// Remote runner (with simulated transport)
// ================================================================

/// Execute a deployment plan on a remote target.
///
/// The transport function handles the actual request/response
/// exchange. In production this would be SSH, HTTP, or cloud API.
pub fn run_remote<T>(
    plan: &DeploymentPlan,
    constraints: ExecutionConstraints,
    transport: T,
) -> Result<DeploymentInstance, RemoteError>
where
    T: FnOnce(&ExecutionRequest) -> Result<ExecutionResponse, RemoteError>,
{
    let request = build_request(plan, constraints)?;
    let response = transport(&request)?;
    process_response(&request, &response)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::deployment::*;
    use super::super::machine_spec::*;

    fn admitted_plan() -> DeploymentPlan {
        let mut spec = developer_spec("remote-test");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Ssh,
            resources: ResourceRequirements::developer(),
            trust_policy: TrustPolicy::standard(),
            placement: PlacementPolicy::default(),
            config: {
                let mut c = std::collections::BTreeMap::new();
                c.insert("host".into(), "host01".into());
                c
            },
        };
        let mut policy = DeploymentPolicy::local_dev();
        policy.supported_targets.push(TargetKind::Ssh);
        plan_deployment(&spec, &target, &policy)
    }

    fn denied_plan() -> DeploymentPlan {
        let mut spec = developer_spec("denied-remote");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements {
                cpu: 1, memory_bytes: 1024, storage_bytes: 1024, network: false,
            },
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        plan_deployment(&spec, &target, &DeploymentPolicy::local_dev())
    }

    fn success_response(machine_id: &str) -> ExecutionResponse {
        ExecutionResponse {
            protocol_version: PROTOCOL_VERSION.into(),
            machine_id: machine_id.into(),
            outcome: ExecutionOutcome::Completed,
            exit_code: Some(0),
            stdout: "machine booted\n".into(),
            stderr: String::new(),
            remote_meta: RemoteMeta {
                remote_host: "host01".into(),
                remote_pid: 9999,
                duration_ms: 250,
            },
        }
    }

    fn failure_response(machine_id: &str) -> ExecutionResponse {
        ExecutionResponse {
            protocol_version: PROTOCOL_VERSION.into(),
            machine_id: machine_id.into(),
            outcome: ExecutionOutcome::Completed,
            exit_code: Some(1),
            stdout: String::new(),
            stderr: "kernel panic\n".into(),
            remote_meta: RemoteMeta {
                remote_host: "host01".into(),
                remote_pid: 9999,
                duration_ms: 50,
            },
        }
    }

    // ---- D4.1: refuses non-admitted plans ----

    #[test]
    fn d4_1_refuses_denied_plan() {
        let plan = denied_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |_| {
            panic!("transport should not be called for denied plan");
        }).unwrap_err();

        assert_eq!(err.code(), "not_admitted");
    }

    // ---- D4.2: request includes exact machine_id and artifact digests ----

    #[test]
    fn d4_2_request_has_machine_id_and_digests() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);
        let request = build_request(&plan, constraints).unwrap();

        assert_eq!(request.machine_id, plan.machine_id);
        assert!(!request.machine_id.is_empty());
        assert_eq!(request.required_digests.len(), plan.required_artifacts.len());

        for (rd, pa) in request.required_digests.iter().zip(plan.required_artifacts.iter()) {
            assert_eq!(rd.digest, pa.digest);
            assert_eq!(rd.size, pa.size);
            assert_eq!(rd.role, pa.role);
        }
    }

    // ---- D4.3: remote materialization verifies blobs ----

    #[test]
    fn d4_3_verify_before_launch_set() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);
        let request = build_request(&plan, constraints).unwrap();

        assert!(request.constraints.verify_before_launch);
    }

    #[test]
    fn d4_3_materialization_failure_reported() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            Ok(ExecutionResponse {
                protocol_version: PROTOCOL_VERSION.into(),
                machine_id: req.machine_id.clone(),
                outcome: ExecutionOutcome::MaterializationFailed,
                exit_code: None,
                stdout: String::new(),
                stderr: "blob blake3:abc123 digest mismatch".into(),
                remote_meta: RemoteMeta {
                    remote_host: "host01".into(),
                    remote_pid: 0,
                    duration_ms: 5,
                },
            })
        }).unwrap_err();

        assert_eq!(err.code(), "materialization_failed");
    }

    // ---- D4.4: remote cannot mutate MachineSpec identity ----

    #[test]
    fn d4_4_identity_mismatch_rejected() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            let mut resp = success_response(&req.machine_id);
            resp.machine_id = "blake3:tampered_id".into();
            Ok(resp)
        }).unwrap_err();

        assert_eq!(err.code(), "identity_mismatch");
    }

    #[test]
    fn d4_4_matching_identity_accepted() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let instance = run_remote(&plan, constraints, |req| {
            Ok(success_response(&req.machine_id))
        }).unwrap();

        assert_eq!(instance.machine_id, plan.machine_id);
    }

    // ---- D4.5: stdout/stderr/exit roundtrip ----

    #[test]
    fn d4_5_stdout_roundtrip() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let instance = run_remote(&plan, constraints, |req| {
            Ok(success_response(&req.machine_id))
        }).unwrap();

        assert_eq!(instance.stdout, "machine booted\n");
        assert_eq!(instance.exit_code, Some(0));
        assert_eq!(instance.status, InstanceStatus::Completed);
    }

    #[test]
    fn d4_5_stderr_roundtrip() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let instance = run_remote(&plan, constraints, |req| {
            Ok(failure_response(&req.machine_id))
        }).unwrap();

        assert_eq!(instance.stderr, "kernel panic\n");
        assert_eq!(instance.exit_code, Some(1));
        assert_eq!(instance.status, InstanceStatus::Failed);
    }

    // ---- D4.6: remote-denied maps to typed failure ----

    #[test]
    fn d4_6_remote_denied() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            Ok(ExecutionResponse {
                protocol_version: PROTOCOL_VERSION.into(),
                machine_id: req.machine_id.clone(),
                outcome: ExecutionOutcome::Denied,
                exit_code: None,
                stdout: String::new(),
                stderr: "insufficient permissions on remote host".into(),
                remote_meta: RemoteMeta {
                    remote_host: "host01".into(),
                    remote_pid: 0,
                    duration_ms: 1,
                },
            })
        }).unwrap_err();

        assert_eq!(err.code(), "remote_denied");
        assert!(!err.is_transport());
        assert!(!err.is_execution());
    }

    // ---- D4.7: transport failure differs from execution failure ----

    #[test]
    fn d4_7_transport_failure() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |_req| {
            Err(RemoteError::TransportFailed {
                detail: "connection refused: host01:22".into(),
            })
        }).unwrap_err();

        assert_eq!(err.code(), "transport_failed");
        assert!(err.is_transport());
        assert!(!err.is_execution());
    }

    #[test]
    fn d4_7_execution_failure() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            Ok(ExecutionResponse {
                protocol_version: PROTOCOL_VERSION.into(),
                machine_id: req.machine_id.clone(),
                outcome: ExecutionOutcome::RuntimeError,
                exit_code: None,
                stdout: String::new(),
                stderr: "wasm trap: unreachable".into(),
                remote_meta: RemoteMeta {
                    remote_host: "host01".into(),
                    remote_pid: 0,
                    duration_ms: 10,
                },
            })
        }).unwrap_err();

        assert_eq!(err.code(), "remote_execution_failed");
        assert!(!err.is_transport());
        assert!(err.is_execution());
    }

    #[test]
    fn d4_7_timeout_is_execution_failure() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            Ok(ExecutionResponse {
                protocol_version: PROTOCOL_VERSION.into(),
                machine_id: req.machine_id.clone(),
                outcome: ExecutionOutcome::TimedOut,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                remote_meta: RemoteMeta {
                    remote_host: "host01".into(),
                    remote_pid: 0,
                    duration_ms: 300_000,
                },
            })
        }).unwrap_err();

        assert_eq!(err.code(), "remote_execution_failed");
        assert!(err.is_execution());
    }

    #[test]
    fn d4_7_protocol_mismatch() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);

        let err = run_remote(&plan, constraints, |req| {
            let mut resp = success_response(&req.machine_id);
            resp.protocol_version = "wasmmachine-remote/v99".into();
            Ok(resp)
        }).unwrap_err();

        assert_eq!(err.code(), "protocol_mismatch");
    }

    // ---- D4.8: request/response deterministic except runtime meta ----

    #[test]
    fn d4_8_request_deterministic() {
        let plan = admitted_plan();
        let c1 = default_constraints(&plan);
        let c2 = default_constraints(&plan);

        let r1 = build_request(&plan, c1).unwrap();
        let r2 = build_request(&plan, c2).unwrap();

        let j1 = serde_json::to_string(&r1).unwrap();
        let j2 = serde_json::to_string(&r2).unwrap();
        assert_eq!(j1, j2);
    }

    #[test]
    fn d4_8_instance_deterministic_except_meta() {
        let plan = admitted_plan();

        let make_instance = |pid: u32, dur: u64| {
            let constraints = default_constraints(&plan);
            run_remote(&plan, constraints, |req| {
                Ok(ExecutionResponse {
                    protocol_version: PROTOCOL_VERSION.into(),
                    machine_id: req.machine_id.clone(),
                    outcome: ExecutionOutcome::Completed,
                    exit_code: Some(0),
                    stdout: "ok\n".into(),
                    stderr: String::new(),
                    remote_meta: RemoteMeta {
                        remote_host: "host01".into(),
                        remote_pid: pid,
                        duration_ms: dur,
                    },
                })
            }).unwrap()
        };

        let i1 = make_instance(111, 100);
        let i2 = make_instance(222, 200);

        // Deterministic
        assert_eq!(i1.machine_id, i2.machine_id);
        assert_eq!(i1.machine_name, i2.machine_name);
        assert_eq!(i1.status, i2.status);
        assert_eq!(i1.exit_code, i2.exit_code);
        assert_eq!(i1.stdout, i2.stdout);

        // Non-deterministic
        assert_ne!(i1.instance_meta.pid, i2.instance_meta.pid);
        assert_ne!(i1.instance_meta.duration_ms, i2.instance_meta.duration_ms);
    }

    // ---- JSON roundtrip ----

    #[test]
    fn request_json_roundtrip() {
        let plan = admitted_plan();
        let constraints = default_constraints(&plan);
        let request = build_request(&plan, constraints).unwrap();

        let json = serde_json::to_string_pretty(&request).unwrap();
        let parsed: ExecutionRequest = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.machine_id, request.machine_id);
        assert_eq!(parsed.protocol_version, PROTOCOL_VERSION);
        assert_eq!(parsed.required_digests.len(), request.required_digests.len());
    }

    #[test]
    fn response_json_roundtrip() {
        let resp = success_response("blake3:test123");
        let json = serde_json::to_string_pretty(&resp).unwrap();
        let parsed: ExecutionResponse = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.machine_id, "blake3:test123");
        assert_eq!(parsed.outcome, ExecutionOutcome::Completed);
        assert_eq!(parsed.exit_code, Some(0));
    }
}
