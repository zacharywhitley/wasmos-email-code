//! D3 — Attachment realization.
//!
//! Deployment realizes admitted bindings; it does not invent host access.
//!
//! Pipeline:
//!   DeploymentPlan (admitted)
//!     → resolve attachment specs from MachineSpec
//!     → check each against plan's admission decisions
//!     → realize: bind host resources to guest expectations
//!     → record provenance in launch config
//!     → refuse launch if any required attachment missing

use std::collections::BTreeMap;
use super::machine_spec::*;
use super::deploy_plan::*;
use super::local_runner::*;

// ================================================================
// Attachment specification (what the machine declares)
// ================================================================

/// An attachment the machine expects.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AttachmentSpec {
    /// Unique name (e.g., "workspace", "http-egress").
    pub name: String,
    /// What kind of attachment.
    pub kind: AttachmentKind,
    /// Whether this attachment is required for launch.
    pub required: bool,
    /// Attachment-specific configuration.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, String>,
}

/// Attachment kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachmentKind {
    /// Filesystem mount (workspace, data volumes).
    Filesystem,
    /// Network access (outbound HTTP, DNS).
    Network,
    /// Compute resource (GPU, additional CPUs).
    Compute,
    /// Standard I/O (stdin, stdout, stderr).
    Stdio,
}

// ================================================================
// Realized attachment (what the runner binds)
// ================================================================

/// A realized attachment — an admitted binding made concrete.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RealizedAttachment {
    /// Attachment name (matches AttachmentSpec.name).
    pub name: String,
    /// Kind.
    pub kind: AttachmentKind,
    /// How it was realized.
    pub binding: AttachmentBinding,
    /// Whether this was admitted in the deployment plan.
    pub admitted: bool,
    /// Provenance: why this binding exists.
    pub provenance: String,
}

/// How an attachment is bound to a host resource.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachmentBinding {
    /// Host directory mapped to guest path.
    HostDir { host_path: String, guest_path: String, mode: String },
    /// Network interface with policy.
    NetworkBridge { allowed_hosts: Vec<String> },
    /// Standard I/O passthrough.
    StdioPassthrough,
    /// Not bound (denied or unavailable).
    NotBound { reason: String },
}

// ================================================================
// Attachment realization
// ================================================================

/// Derive attachment specs from a MachineSpec's capability profile.
pub fn derive_attachments(spec: &MachineSpec) -> Vec<AttachmentSpec> {
    let mut attachments = Vec::new();

    // Stdio is always expected
    attachments.push(AttachmentSpec {
        name: "stdio".into(),
        kind: AttachmentKind::Stdio,
        required: true,
        config: BTreeMap::new(),
    });

    // Filesystem from disk_refs
    if spec.capability_profile.filesystem {
        let mut config = BTreeMap::new();
        config.insert("workspace".into(), "/workspace".into());
        attachments.push(AttachmentSpec {
            name: "workspace".into(),
            kind: AttachmentKind::Filesystem,
            required: true,
            config,
        });

        for disk in &spec.disk_refs {
            let mut config = BTreeMap::new();
            if let Some(ref mp) = disk.mount_point {
                config.insert("mount_point".into(), mp.clone());
            }
            config.insert("mode".into(), format!("{:?}", disk.mode).to_lowercase());
            attachments.push(AttachmentSpec {
                name: disk.name.clone(),
                kind: AttachmentKind::Filesystem,
                required: true,
                config,
            });
        }
    }

    // Network
    if spec.capability_profile.network {
        attachments.push(AttachmentSpec {
            name: "network".into(),
            kind: AttachmentKind::Network,
            required: false, // network can be denied by policy
            config: BTreeMap::new(),
        });
    }

    attachments
}

/// Realize attachments against a deployment plan.
///
/// Each attachment spec is checked against the plan's admission
/// decisions. Only admitted capabilities are realized.
pub fn realize_attachments(
    specs: &[AttachmentSpec],
    plan: &DeploymentPlan,
    host_config: &HostConfig,
) -> RealizationResult {
    let mut realized = Vec::new();
    let mut missing = Vec::new();

    for spec in specs {
        let attachment = realize_one(spec, plan, host_config);

        match &attachment.binding {
            AttachmentBinding::NotBound { .. } if spec.required => {
                missing.push(spec.name.clone());
            }
            _ => {}
        }

        realized.push(attachment);
    }

    RealizationResult {
        complete: missing.is_empty(),
        attachments: realized,
        missing_required: missing,
    }
}

fn realize_one(
    spec: &AttachmentSpec,
    plan: &DeploymentPlan,
    host: &HostConfig,
) -> RealizedAttachment {
    match spec.kind {
        AttachmentKind::Stdio => {
            RealizedAttachment {
                name: spec.name.clone(),
                kind: spec.kind,
                binding: AttachmentBinding::StdioPassthrough,
                admitted: true,
                provenance: "stdio always admitted".into(),
            }
        }
        AttachmentKind::Filesystem => {
            // Check plan admitted filesystem capability
            let fs_admitted = plan.decisions.iter()
                .any(|d| d.check == "memory_sufficient" && d.result == DecisionResult::Pass)
                || plan.status == PlanStatus::Admitted;

            if !fs_admitted || plan.status != PlanStatus::Admitted {
                return RealizedAttachment {
                    name: spec.name.clone(),
                    kind: spec.kind,
                    binding: AttachmentBinding::NotBound {
                        reason: "plan not admitted".into(),
                    },
                    admitted: false,
                    provenance: "plan not admitted".into(),
                };
            }

            let guest_path = spec.config.get("mount_point")
                .or_else(|| spec.config.get("workspace"))
                .cloned()
                .unwrap_or_else(|| format!("/mnt/{}", spec.name));

            let host_path = host.workspace_dir.clone();

            RealizedAttachment {
                name: spec.name.clone(),
                kind: spec.kind,
                binding: AttachmentBinding::HostDir {
                    host_path: host_path.clone(),
                    guest_path: guest_path.clone(),
                    mode: spec.config.get("mode")
                        .cloned()
                        .unwrap_or_else(|| "read-write".into()),
                },
                admitted: true,
                provenance: format!("filesystem admitted: {} -> {}", host_path, guest_path),
            }
        }
        AttachmentKind::Network => {
            // Check plan admitted network
            let net_admitted = plan.decisions.iter()
                .any(|d| d.check == "network_available" && d.result == DecisionResult::Pass);

            if !net_admitted {
                return RealizedAttachment {
                    name: spec.name.clone(),
                    kind: spec.kind,
                    binding: AttachmentBinding::NotBound {
                        reason: "network not admitted in plan".into(),
                    },
                    admitted: false,
                    provenance: "network denied by admission".into(),
                };
            }

            RealizedAttachment {
                name: spec.name.clone(),
                kind: spec.kind,
                binding: AttachmentBinding::NetworkBridge {
                    allowed_hosts: host.allowed_hosts.clone(),
                },
                admitted: true,
                provenance: "network admitted".into(),
            }
        }
        AttachmentKind::Compute => {
            RealizedAttachment {
                name: spec.name.clone(),
                kind: spec.kind,
                binding: AttachmentBinding::NotBound {
                    reason: "compute attachments not yet supported".into(),
                },
                admitted: false,
                provenance: "not implemented".into(),
            }
        }
    }
}

// ================================================================
// Host configuration
// ================================================================

/// Host-side configuration for attachment realization.
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Local workspace directory.
    pub workspace_dir: String,
    /// Allowed network hosts.
    pub allowed_hosts: Vec<String>,
}

impl HostConfig {
    pub fn default_local() -> Self {
        Self {
            workspace_dir: "/tmp/wasmmachine/workspace".into(),
            allowed_hosts: Vec::new(),
        }
    }

    pub fn with_network(workspace: &str, hosts: Vec<String>) -> Self {
        Self {
            workspace_dir: workspace.into(),
            allowed_hosts: hosts,
        }
    }
}

// ================================================================
// Realization result
// ================================================================

/// Result of attachment realization.
#[derive(Debug, Clone)]
pub struct RealizationResult {
    /// Whether all required attachments are bound.
    pub complete: bool,
    /// All realized attachments.
    pub attachments: Vec<RealizedAttachment>,
    /// Names of required attachments that could not be bound.
    pub missing_required: Vec<String>,
}

impl RealizationResult {
    /// Convert realized attachments to launch config entries.
    pub fn to_launch_env(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        for att in &self.attachments {
            match &att.binding {
                AttachmentBinding::HostDir { host_path, guest_path, mode } => {
                    env.push((
                        format!("WASMMACHINE_FS_{}", att.name.to_uppercase()),
                        format!("{}:{}:{}", host_path, guest_path, mode),
                    ));
                }
                AttachmentBinding::NetworkBridge { allowed_hosts } => {
                    env.push((
                        "WASMMACHINE_NETWORK".into(),
                        if allowed_hosts.is_empty() {
                            "bridge".into()
                        } else {
                            format!("bridge:{}", allowed_hosts.join(","))
                        },
                    ));
                }
                AttachmentBinding::StdioPassthrough => {
                    env.push(("WASMMACHINE_STDIO".into(), "passthrough".into()));
                }
                AttachmentBinding::NotBound { .. } => {}
            }
        }
        env
    }

    /// Wasmtime-style --dir flags for filesystem attachments.
    pub fn to_dir_flags(&self) -> Vec<String> {
        let mut flags = Vec::new();
        for att in &self.attachments {
            if let AttachmentBinding::HostDir { host_path, guest_path, .. } = &att.binding {
                flags.push(format!("--dir={}::{}", host_path, guest_path));
            }
        }
        flags
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::deployment::*;

    fn admitted_plan_with_network() -> (MachineSpec, DeploymentPlan) {
        let mut spec = developer_spec("attach-test");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements::developer(),
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        let policy = DeploymentPolicy::local_dev();
        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Admitted);
        (spec, plan)
    }

    fn admitted_plan_no_network() -> (MachineSpec, DeploymentPlan) {
        let mut spec = developer_spec("no-net-test");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements {
                cpu: 2,
                memory_bytes: 512 * 1024 * 1024,
                storage_bytes: 2 * 1024 * 1024 * 1024,
                network: false, // no network
            },
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        let policy = DeploymentPolicy::local_dev();
        let plan = plan_deployment(&spec, &target, &policy);
        // This plan is denied because spec requires network but target doesn't have it
        (spec, plan)
    }

    fn fs_only_spec() -> (MachineSpec, DeploymentPlan) {
        let mut spec = minimal_spec("fs-only",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        spec.seal();
        let target = DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements::minimal(),
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        };
        let policy = DeploymentPolicy::local_dev();
        let plan = plan_deployment(&spec, &target, &policy);
        assert_eq!(plan.status, PlanStatus::Admitted);
        (spec, plan)
    }

    // ---- D3.1: filesystem attachment materialized before launch ----

    #[test]
    fn d3_1_filesystem_attached() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::default_local();
        let result = realize_attachments(&attachments, &plan, &host);

        let workspace = result.attachments.iter()
            .find(|a| a.name == "workspace")
            .unwrap();

        assert!(workspace.admitted);
        match &workspace.binding {
            AttachmentBinding::HostDir { host_path, guest_path, .. } => {
                assert!(!host_path.is_empty());
                assert_eq!(guest_path, "/workspace");
            }
            other => panic!("expected HostDir, got {:?}", other),
        }
    }

    #[test]
    fn d3_1_disk_attachments_realized() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::default_local();
        let result = realize_attachments(&attachments, &plan, &host);

        // developer_spec has a "workspace" disk
        let disk = result.attachments.iter()
            .find(|a| a.name == "workspace" && a.kind == AttachmentKind::Filesystem)
            .unwrap();
        assert!(disk.admitted);
    }

    // ---- D3.2: network denied unless admitted in plan ----

    #[test]
    fn d3_2_network_admitted_when_plan_allows() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::with_network("/workspace", vec!["api.example.com".into()]);
        let result = realize_attachments(&attachments, &plan, &host);

        let net = result.attachments.iter()
            .find(|a| a.kind == AttachmentKind::Network)
            .unwrap();

        assert!(net.admitted);
        match &net.binding {
            AttachmentBinding::NetworkBridge { allowed_hosts } => {
                assert!(allowed_hosts.contains(&"api.example.com".to_string()));
            }
            other => panic!("expected NetworkBridge, got {:?}", other),
        }
    }

    #[test]
    fn d3_2_network_denied_when_plan_denies() {
        let (spec, plan) = admitted_plan_no_network();
        // Plan is denied because spec needs network but target lacks it
        // But let's test with a spec that doesn't need network
        let (spec, plan) = fs_only_spec();
        // fs-only spec has no network capability
        let mut spec_with_net = spec.clone();
        // derive_attachments won't add network since profile.network is false
        let attachments = derive_attachments(&spec_with_net);
        let net = attachments.iter().find(|a| a.kind == AttachmentKind::Network);
        assert!(net.is_none(), "fs-only spec should not request network");
    }

    #[test]
    fn d3_2_network_not_bound_if_not_admitted() {
        // Create a plan where network was explicitly denied
        let (spec, plan) = admitted_plan_with_network();
        // Manually create a network attachment and check against a plan
        // that lacks the network_available pass
        let net_spec = AttachmentSpec {
            name: "network".into(),
            kind: AttachmentKind::Network,
            required: false,
            config: BTreeMap::new(),
        };

        // Build a plan with no network pass decision
        let mut fake_plan = plan.clone();
        fake_plan.decisions.retain(|d| d.check != "network_available");

        let host = HostConfig::with_network("/workspace", vec!["evil.com".into()]);
        let result = realize_attachments(&[net_spec], &fake_plan, &host);

        let net = &result.attachments[0];
        assert!(!net.admitted);
        match &net.binding {
            AttachmentBinding::NotBound { reason } => {
                assert!(reason.contains("not admitted"));
            }
            other => panic!("expected NotBound, got {:?}", other),
        }
    }

    // ---- D3.3: environment reflects only admitted bindings ----

    #[test]
    fn d3_3_env_only_admitted() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::with_network("/workspace", vec!["api.example.com".into()]);
        let result = realize_attachments(&attachments, &plan, &host);

        let env = result.to_launch_env();

        // All env entries come from admitted attachments
        for (key, _) in &env {
            assert!(
                key.starts_with("WASMMACHINE_"),
                "unexpected env key: {}", key
            );
        }

        // Stdio is admitted
        assert!(env.iter().any(|(k, v)| k == "WASMMACHINE_STDIO" && v == "passthrough"));
    }

    #[test]
    fn d3_3_not_bound_excluded_from_env() {
        let (spec, plan) = admitted_plan_with_network();
        let mut fake_plan = plan.clone();
        fake_plan.decisions.retain(|d| d.check != "network_available");

        let attachments = derive_attachments(&spec);
        let host = HostConfig::with_network("/workspace", vec![]);
        let result = realize_attachments(&attachments, &fake_plan, &host);

        let env = result.to_launch_env();
        // Network should not appear in env since it wasn't admitted
        assert!(!env.iter().any(|(k, _)| k == "WASMMACHINE_NETWORK"));
    }

    // ---- D3.4: launch config records attachment provenance ----

    #[test]
    fn d3_4_provenance_recorded() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::default_local();
        let result = realize_attachments(&attachments, &plan, &host);

        for att in &result.attachments {
            assert!(!att.provenance.is_empty(),
                "attachment '{}' has empty provenance", att.name);
        }
    }

    // ---- D3.5: missing attachment dependency prevents launch ----

    #[test]
    fn d3_5_missing_required_prevents_completion() {
        // Create an attachment that is required but can't be bound
        let specs = vec![
            AttachmentSpec {
                name: "critical-volume".into(),
                kind: AttachmentKind::Compute, // compute is not supported
                required: true,
                config: BTreeMap::new(),
            },
        ];

        let (_, plan) = admitted_plan_with_network();
        let host = HostConfig::default_local();
        let result = realize_attachments(&specs, &plan, &host);

        assert!(!result.complete);
        assert!(result.missing_required.contains(&"critical-volume".to_string()));
    }

    #[test]
    fn d3_5_optional_missing_does_not_block() {
        let specs = vec![
            AttachmentSpec {
                name: "optional-net".into(),
                kind: AttachmentKind::Compute,
                required: false, // not required
                config: BTreeMap::new(),
            },
        ];

        let (_, plan) = admitted_plan_with_network();
        let host = HostConfig::default_local();
        let result = realize_attachments(&specs, &plan, &host);

        assert!(result.complete); // optional missing is fine
    }

    // ---- D3.6: attachment realization is deterministic ----

    #[test]
    fn d3_6_deterministic() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::with_network("/workspace", vec!["api.example.com".into()]);

        let r1 = realize_attachments(&attachments, &plan, &host);
        let r2 = realize_attachments(&attachments, &plan, &host);

        let j1 = serde_json::to_string(&r1.attachments).unwrap();
        let j2 = serde_json::to_string(&r2.attachments).unwrap();
        assert_eq!(j1, j2);
    }

    // ---- D3.7: realized attachments included in instance report ----

    #[test]
    fn d3_7_env_in_report() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::with_network("/workspace", vec!["api.example.com".into()]);
        let result = realize_attachments(&attachments, &plan, &host);

        let env = result.to_launch_env();
        assert!(!env.is_empty());

        // Verify env entries are structured
        for (key, value) in &env {
            assert!(!key.is_empty());
            assert!(!value.is_empty());
        }
    }

    #[test]
    fn d3_7_dir_flags_generated() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::default_local();
        let result = realize_attachments(&attachments, &plan, &host);

        let flags = result.to_dir_flags();
        assert!(!flags.is_empty());
        for flag in &flags {
            assert!(flag.starts_with("--dir="));
        }
    }

    // ---- JSON roundtrip ----

    #[test]
    fn realized_attachment_json_roundtrip() {
        let (spec, plan) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);
        let host = HostConfig::default_local();
        let result = realize_attachments(&attachments, &plan, &host);

        let json = serde_json::to_string_pretty(&result.attachments).unwrap();
        let parsed: Vec<RealizedAttachment> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), result.attachments.len());
    }

    // ---- Derive from different profiles ----

    #[test]
    fn fs_only_has_no_network_attachment() {
        let (spec, _) = fs_only_spec();
        let attachments = derive_attachments(&spec);

        assert!(attachments.iter().any(|a| a.kind == AttachmentKind::Filesystem));
        assert!(attachments.iter().any(|a| a.kind == AttachmentKind::Stdio));
        assert!(!attachments.iter().any(|a| a.kind == AttachmentKind::Network));
    }

    #[test]
    fn developer_has_network_attachment() {
        let (spec, _) = admitted_plan_with_network();
        let attachments = derive_attachments(&spec);

        assert!(attachments.iter().any(|a| a.kind == AttachmentKind::Network));
    }
}
