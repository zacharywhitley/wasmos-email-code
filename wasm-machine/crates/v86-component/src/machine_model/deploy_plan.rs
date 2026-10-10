//! D1 — Deployment target binding: admission contract.
//!
//! MachineSpec + DeploymentTarget + DeploymentPolicy
//!   → DeploymentPlan
//!
//! D1 does not run anything. It defines the admission contract:
//! can this machine be deployed to this target under this policy?
//!
//! Doctrine: Deployment is realization, not identity.

use super::artifact_ref::*;
use super::machine_spec::*;
use super::deployment::*;

// ================================================================
// Deployment policy
// ================================================================

/// Policy governing deployment admission.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentPolicy {
    /// Supported target kinds.
    pub supported_targets: Vec<TargetKind>,
    /// Whether network-capable machines are allowed.
    pub allow_network: bool,
    /// Maximum memory a single machine may request (bytes).
    pub max_memory_bytes: u64,
    /// Maximum total artifact size (bytes).
    pub max_artifact_bytes: u64,
    /// Whether unverified (unsealed) specs are allowed.
    pub allow_unverified: bool,
}

impl DeploymentPolicy {
    /// Default local development policy.
    pub fn local_dev() -> Self {
        Self {
            supported_targets: vec![TargetKind::Local, TargetKind::Docker],
            allow_network: true,
            max_memory_bytes: 1024 * 1024 * 1024, // 1 GiB
            max_artifact_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB
            allow_unverified: true,
        }
    }

    /// Strict production policy.
    pub fn production() -> Self {
        Self {
            supported_targets: vec![
                TargetKind::Kubernetes, TargetKind::Fly,
                TargetKind::Ec2, TargetKind::Nomad,
            ],
            allow_network: true,
            max_memory_bytes: 8 * 1024 * 1024 * 1024, // 8 GiB
            max_artifact_bytes: 50 * 1024 * 1024 * 1024, // 50 GiB
            allow_unverified: false,
        }
    }
}

// ================================================================
// Deployment plan
// ================================================================

/// The result of admission: a plan for deploying a machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentPlan {
    /// Machine identity (digest).
    pub machine_id: String,
    /// Machine name.
    pub machine_name: String,
    /// Target this plan is for.
    pub target: DeploymentTarget,
    /// Admission status.
    pub status: PlanStatus,
    /// Artifacts required for deployment.
    pub required_artifacts: Vec<PlanArtifact>,
    /// How artifacts will be materialized.
    pub materialization: MaterializationStrategy,
    /// How the machine will be executed.
    pub execution: ExecutionStrategy,
    /// Policy decisions made during admission.
    pub decisions: Vec<PolicyDecision>,
}

/// Admission status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    Admitted,
    Denied,
    Unsupported,
}

/// An artifact required by the deployment plan.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PlanArtifact {
    pub digest: String,
    pub size: u64,
    pub media_type: String,
    pub role: ArtifactRole,
}

/// What role an artifact plays in the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactRole {
    Kernel,
    Rootfs,
    Disk,
    Snapshot,
    Tool,
    Policy,
}

/// How artifacts will be obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MaterializationStrategy {
    /// All artifacts resolved from local store.
    LocalOnly,
    /// Resolve missing artifacts from remote sources.
    ResolveRemote,
    /// Ingest from a hydrated bundle.
    FromBundle,
}

/// How the machine will be executed on the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionStrategy {
    /// Direct wasmtime invocation.
    WasmtimeDirect,
    /// Inside a container (docker/k8s).
    Container,
    /// On a remote host via SSH.
    RemoteSsh,
    /// Via cloud provider API.
    CloudApi,
}

/// A policy decision recorded during admission.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PolicyDecision {
    pub check: String,
    pub result: DecisionResult,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecisionResult {
    Pass,
    Deny,
    Warn,
}

// ================================================================
// Plan builder: the admission pipeline
// ================================================================

/// Build a deployment plan from spec + target + policy.
///
/// This is the admission contract. It checks:
///   1. Target is supported by policy
///   2. MachineSpec is verified (sealed)
///   3. Target resources satisfy spec requirements
///   4. Capability profile is compatible with target/policy
///   5. Artifact sizes are within policy limits
///   6. Select materialization and execution strategies
pub fn plan_deployment(
    spec: &MachineSpec,
    target: &DeploymentTarget,
    policy: &DeploymentPolicy,
) -> DeploymentPlan {
    let mut decisions = Vec::new();
    let mut denied = false;
    let mut unsupported = false;

    // D1.7: Check target is supported
    if !policy.supported_targets.contains(&target.kind) {
        decisions.push(PolicyDecision {
            check: "target_supported".into(),
            result: DecisionResult::Deny,
            detail: format!("target '{}' not in supported list", target.kind.name()),
        });
        unsupported = true;
    } else {
        decisions.push(PolicyDecision {
            check: "target_supported".into(),
            result: DecisionResult::Pass,
            detail: format!("target '{}' is supported", target.kind.name()),
        });
    }

    // D1.2: Check spec is verified
    if !spec.machine_id.is_empty() && !spec.verify_id() {
        decisions.push(PolicyDecision {
            check: "spec_verified".into(),
            result: DecisionResult::Deny,
            detail: "MachineSpec machine_id does not match content".into(),
        });
        denied = true;
    } else if spec.machine_id.is_empty() && !policy.allow_unverified {
        decisions.push(PolicyDecision {
            check: "spec_verified".into(),
            result: DecisionResult::Deny,
            detail: "unsealed MachineSpec not allowed by policy".into(),
        });
        denied = true;
    } else if spec.machine_id.is_empty() {
        decisions.push(PolicyDecision {
            check: "spec_verified".into(),
            result: DecisionResult::Warn,
            detail: "MachineSpec is unsealed (allowed by policy)".into(),
        });
    } else {
        decisions.push(PolicyDecision {
            check: "spec_verified".into(),
            result: DecisionResult::Pass,
            detail: "MachineSpec verified".into(),
        });
    }

    // D1.3: Check target resources satisfy spec requirements
    if target.resources.memory_bytes < spec.capability_profile.memory_bytes {
        decisions.push(PolicyDecision {
            check: "memory_sufficient".into(),
            result: DecisionResult::Deny,
            detail: format!(
                "target memory {} < spec requires {}",
                target.resources.memory_bytes,
                spec.capability_profile.memory_bytes,
            ),
        });
        denied = true;
    } else {
        decisions.push(PolicyDecision {
            check: "memory_sufficient".into(),
            result: DecisionResult::Pass,
            detail: format!(
                "target memory {} >= spec requires {}",
                target.resources.memory_bytes,
                spec.capability_profile.memory_bytes,
            ),
        });
    }

    if target.resources.cpu < spec.capability_profile.cpus {
        decisions.push(PolicyDecision {
            check: "cpu_sufficient".into(),
            result: DecisionResult::Deny,
            detail: format!(
                "target CPUs {} < spec requires {}",
                target.resources.cpu,
                spec.capability_profile.cpus,
            ),
        });
        denied = true;
    } else {
        decisions.push(PolicyDecision {
            check: "cpu_sufficient".into(),
            result: DecisionResult::Pass,
            detail: format!(
                "target CPUs {} >= spec requires {}",
                target.resources.cpu,
                spec.capability_profile.cpus,
            ),
        });
    }

    // D1.4: Network capability vs target/policy
    if spec.capability_profile.network && !target.resources.network {
        decisions.push(PolicyDecision {
            check: "network_available".into(),
            result: DecisionResult::Deny,
            detail: "spec requires network but target has none".into(),
        });
        denied = true;
    } else if spec.capability_profile.network && !policy.allow_network {
        decisions.push(PolicyDecision {
            check: "network_policy".into(),
            result: DecisionResult::Deny,
            detail: "spec requires network but policy denies it".into(),
        });
        denied = true;
    } else if spec.capability_profile.network {
        decisions.push(PolicyDecision {
            check: "network_available".into(),
            result: DecisionResult::Pass,
            detail: "network available".into(),
        });
    }

    // Check memory within policy limits
    if spec.capability_profile.memory_bytes > policy.max_memory_bytes {
        decisions.push(PolicyDecision {
            check: "memory_policy".into(),
            result: DecisionResult::Deny,
            detail: format!(
                "spec memory {} exceeds policy max {}",
                spec.capability_profile.memory_bytes,
                policy.max_memory_bytes,
            ),
        });
        denied = true;
    }

    // D1.5: Check artifact sizes within policy
    let total_artifact_size = spec.total_size();
    if total_artifact_size > policy.max_artifact_bytes {
        decisions.push(PolicyDecision {
            check: "artifact_size".into(),
            result: DecisionResult::Deny,
            detail: format!(
                "total artifact size {} exceeds policy max {}",
                total_artifact_size, policy.max_artifact_bytes,
            ),
        });
        denied = true;
    } else {
        decisions.push(PolicyDecision {
            check: "artifact_size".into(),
            result: DecisionResult::Pass,
            detail: format!("total artifact size {} within limit", total_artifact_size),
        });
    }

    // D1.5: Record exact artifact digests
    let required_artifacts = build_artifact_list(spec);

    // D1.6: Select strategies
    let materialization = select_materialization(target);
    let execution = select_execution(target);

    // Compute final status
    let status = if unsupported {
        PlanStatus::Unsupported
    } else if denied {
        PlanStatus::Denied
    } else {
        PlanStatus::Admitted
    };

    let machine_id = if spec.machine_id.is_empty() {
        spec.compute_id()
    } else {
        spec.machine_id.clone()
    };

    DeploymentPlan {
        machine_id,
        machine_name: spec.name.clone(),
        target: target.clone(),
        status,
        required_artifacts,
        materialization,
        execution,
        decisions,
    }
}

fn build_artifact_list(spec: &MachineSpec) -> Vec<PlanArtifact> {
    let mut artifacts = Vec::new();

    artifacts.push(PlanArtifact {
        digest: spec.kernel_ref.digest.clone(),
        size: spec.kernel_ref.size,
        media_type: spec.kernel_ref.media_type.clone(),
        role: ArtifactRole::Kernel,
    });

    if let Some(ref rootfs) = spec.rootfs_ref {
        artifacts.push(PlanArtifact {
            digest: rootfs.digest.clone(),
            size: rootfs.size,
            media_type: rootfs.media_type.clone(),
            role: ArtifactRole::Rootfs,
        });
    }

    for disk in &spec.disk_refs {
        artifacts.push(PlanArtifact {
            digest: disk.artifact.digest.clone(),
            size: disk.artifact.size,
            media_type: disk.artifact.media_type.clone(),
            role: ArtifactRole::Disk,
        });
    }

    for snap in &spec.snapshot_refs {
        artifacts.push(PlanArtifact {
            digest: snap.artifact.digest.clone(),
            size: snap.artifact.size,
            media_type: snap.artifact.media_type.clone(),
            role: ArtifactRole::Snapshot,
        });
    }

    for tool in &spec.tool_refs {
        artifacts.push(PlanArtifact {
            digest: tool.artifact.digest.clone(),
            size: tool.artifact.size,
            media_type: tool.artifact.media_type.clone(),
            role: ArtifactRole::Tool,
        });
    }

    if let Some(ref policy) = spec.policy_ref {
        artifacts.push(PlanArtifact {
            digest: policy.digest.clone(),
            size: policy.size,
            media_type: policy.media_type.clone(),
            role: ArtifactRole::Policy,
        });
    }

    artifacts
}

fn select_materialization(target: &DeploymentTarget) -> MaterializationStrategy {
    if target.kind.is_local() {
        MaterializationStrategy::LocalOnly
    } else {
        MaterializationStrategy::ResolveRemote
    }
}

fn select_execution(target: &DeploymentTarget) -> ExecutionStrategy {
    match target.kind {
        TargetKind::Local => ExecutionStrategy::WasmtimeDirect,
        TargetKind::Docker | TargetKind::Kubernetes => ExecutionStrategy::Container,
        TargetKind::Ssh => ExecutionStrategy::RemoteSsh,
        TargetKind::Fly
        | TargetKind::Cloudflare
        | TargetKind::Ec2
        | TargetKind::Nomad
        | TargetKind::Smol => ExecutionStrategy::CloudApi,
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed_dev_spec() -> MachineSpec {
        let mut spec = developer_spec("d1-test");
        spec.seal();
        spec
    }

    fn local_with_resources(cpu: u32, mem: u64, net: bool) -> DeploymentTarget {
        DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements {
                cpu,
                memory_bytes: mem,
                storage_bytes: 2 * 1024 * 1024 * 1024,
                network: net,
            },
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        }
    }

    // ---- D1.1: target does not affect machine_id ----

    #[test]
    fn d1_1_target_does_not_affect_machine_id() {
        let spec = sealed_dev_spec();
        let policy = DeploymentPolicy::local_dev();

        let plan_local = plan_deployment(&spec, &local_target(), &policy);
        let plan_docker = plan_deployment(
            &spec,
            &DeploymentTarget {
                kind: TargetKind::Docker,
                resources: ResourceRequirements::developer(),
                trust_policy: TrustPolicy::standard(),
                placement: PlacementPolicy::default(),
                config: std::collections::BTreeMap::new(),
            },
            &policy,
        );

        assert_eq!(plan_local.machine_id, plan_docker.machine_id);
        assert_eq!(plan_local.machine_id, spec.machine_id);
    }

    // ---- D1.2: deployment requires verified MachineSpec ----

    #[test]
    fn d1_2_verified_spec_admitted() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Admitted);
    }

    #[test]
    fn d1_2_tampered_spec_denied() {
        let mut spec = sealed_dev_spec();
        spec.name = "tampered".into(); // change after seal

        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "spec_verified" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn d1_2_unsealed_denied_by_strict_policy() {
        let spec = developer_spec("unsealed"); // not sealed
        let target = cloud_target(TargetKind::Fly, "us-east-1");
        let policy = DeploymentPolicy::production(); // requires verified, supports Fly

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "spec_verified" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn d1_2_unsealed_warned_by_dev_policy() {
        let spec = developer_spec("unsealed");
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev(); // allows unverified

        let plan = plan_deployment(&spec, &target, &policy);
        // Should be admitted (not denied) but with a warning
        assert_eq!(plan.status, PlanStatus::Admitted);
        assert!(plan.decisions.iter().any(|d| d.check == "spec_verified" && d.result == DecisionResult::Warn));
    }

    // ---- D1.3: target capabilities must satisfy spec requirements ----

    #[test]
    fn d1_3_insufficient_memory_denied() {
        let spec = sealed_dev_spec(); // needs 256MB
        let target = local_with_resources(2, 32 * 1024 * 1024, true); // only 32MB
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "memory_sufficient" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn d1_3_insufficient_cpu_denied() {
        let mut spec = developer_spec("cpu-test");
        spec.capability_profile.cpus = 4;
        spec.seal();

        let target = local_with_resources(2, 512 * 1024 * 1024, true); // only 2 CPUs
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "cpu_sufficient" && d.result == DecisionResult::Deny));
    }

    // ---- D1.4: target policy may deny required resources ----

    #[test]
    fn d1_4_network_denied_by_target() {
        let spec = sealed_dev_spec(); // needs network
        let target = local_with_resources(2, 512 * 1024 * 1024, false); // no network
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "network_available" && d.result == DecisionResult::Deny));
    }

    #[test]
    fn d1_4_network_denied_by_policy() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let mut policy = DeploymentPolicy::local_dev();
        policy.allow_network = false;

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Denied);
        assert!(plan.decisions.iter().any(|d| d.check == "network_policy" && d.result == DecisionResult::Deny));
    }

    // ---- D1.5: deployment plan records exact artifact digests ----

    #[test]
    fn d1_5_plan_records_all_digests() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        let all_spec_digests = spec.all_digests();

        // Every spec digest appears in the plan
        for digest in &all_spec_digests {
            assert!(plan.required_artifacts.iter().any(|a| a.digest == *digest),
                "digest {} missing from plan", digest);
        }
        assert_eq!(plan.required_artifacts.len(), all_spec_digests.len());
    }

    #[test]
    fn d1_5_artifact_roles_correct() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);

        assert!(plan.required_artifacts.iter().any(|a| a.role == ArtifactRole::Kernel));
        assert!(plan.required_artifacts.iter().any(|a| a.role == ArtifactRole::Rootfs));
        assert!(plan.required_artifacts.iter().any(|a| a.role == ArtifactRole::Disk));
        assert!(plan.required_artifacts.iter().any(|a| a.role == ArtifactRole::Tool));
    }

    // ---- D1.6: plan distinguishes storage resolution from execution ----

    #[test]
    fn d1_6_local_uses_local_materialization() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.materialization, MaterializationStrategy::LocalOnly);
        assert_eq!(plan.execution, ExecutionStrategy::WasmtimeDirect);
    }

    #[test]
    fn d1_6_remote_uses_remote_materialization() {
        let spec = sealed_dev_spec();
        let target = ssh_target("host01");
        let mut policy = DeploymentPolicy::local_dev();
        policy.supported_targets.push(TargetKind::Ssh);

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.materialization, MaterializationStrategy::ResolveRemote);
        assert_eq!(plan.execution, ExecutionStrategy::RemoteSsh);
    }

    #[test]
    fn d1_6_cloud_uses_cloud_execution() {
        let spec = sealed_dev_spec();
        let target = cloud_target(TargetKind::Fly, "us-east-1");
        let mut policy = DeploymentPolicy::local_dev();
        policy.supported_targets.push(TargetKind::Fly);

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.execution, ExecutionStrategy::CloudApi);
    }

    // ---- D1.7: unsupported target fails before materialization ----

    #[test]
    fn d1_7_unsupported_target_fails() {
        let spec = sealed_dev_spec();
        let target = cloud_target(TargetKind::Cloudflare, "global");
        let policy = DeploymentPolicy::local_dev(); // only supports local + docker

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Unsupported);
        assert!(plan.decisions.iter().any(|d| d.check == "target_supported" && d.result == DecisionResult::Deny));
    }

    // ---- D1.8: same spec, different plans for different targets ----

    #[test]
    fn d1_8_different_targets_different_plans() {
        let spec = sealed_dev_spec();
        let mut policy = DeploymentPolicy::local_dev();
        policy.supported_targets.push(TargetKind::Ssh);
        policy.supported_targets.push(TargetKind::Fly);

        let plan_local = plan_deployment(&spec, &local_with_resources(2, 512 * 1024 * 1024, true), &policy);
        let plan_ssh = plan_deployment(&spec, &ssh_target("host01"), &policy);
        let plan_fly = plan_deployment(&spec, &cloud_target(TargetKind::Fly, "us-east-1"), &policy);

        // Same machine_id
        assert_eq!(plan_local.machine_id, plan_ssh.machine_id);
        assert_eq!(plan_ssh.machine_id, plan_fly.machine_id);

        // Different strategies
        assert_ne!(plan_local.execution, plan_ssh.execution);
        assert_ne!(plan_ssh.execution, plan_fly.execution);
        assert_ne!(plan_local.materialization, plan_ssh.materialization);
    }

    // ---- D1.9: plan is deterministic for same inputs ----

    #[test]
    fn d1_9_plan_deterministic() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let p1 = plan_deployment(&spec, &target, &policy);
        let p2 = plan_deployment(&spec, &target, &policy);

        let j1 = serde_json::to_string(&p1).unwrap();
        let j2 = serde_json::to_string(&p2).unwrap();
        assert_eq!(j1, j2);
    }

    // ---- JSON roundtrip ----

    #[test]
    fn plan_json_roundtrip() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        let json = serde_json::to_string_pretty(&plan).unwrap();
        let parsed: DeploymentPlan = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.machine_id, plan.machine_id);
        assert_eq!(parsed.status, PlanStatus::Admitted);
        assert_eq!(parsed.required_artifacts.len(), plan.required_artifacts.len());
    }

    // ---- Admitted plan has all passes ----

    #[test]
    fn admitted_plan_all_checks_pass() {
        let spec = sealed_dev_spec();
        let target = local_with_resources(2, 512 * 1024 * 1024, true);
        let policy = DeploymentPolicy::local_dev();

        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Admitted);

        let denials: Vec<_> = plan.decisions.iter()
            .filter(|d| d.result == DecisionResult::Deny)
            .collect();
        assert!(denials.is_empty(), "admitted plan has denials: {:?}", denials);
    }
}
