//! S1 — Deployment target model.
//!
//! A DeploymentTarget describes where a machine instance runs.
//! It is completely separate from machine identity and storage.
//!
//! Key rule: same MachineSpec + different DeploymentTarget =
//! same verification story.

// ================================================================
// Deployment target
// ================================================================

/// Where a machine instance is realized.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentTarget {
    /// Target kind.
    pub kind: TargetKind,
    /// Resource requirements.
    pub resources: ResourceRequirements,
    /// Trust policy for this deployment.
    pub trust_policy: TrustPolicy,
    /// Placement preferences (non-binding).
    #[serde(default)]
    pub placement: PlacementPolicy,
    /// Target-specific configuration.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub config: std::collections::BTreeMap<String, String>,
}

/// Deployment target kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetKind {
    Local,
    Ssh,
    Docker,
    Kubernetes,
    Fly,
    Cloudflare,
    Ec2,
    Nomad,
    Smol,
}

impl TargetKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ssh => "ssh",
            Self::Docker => "docker",
            Self::Kubernetes => "kubernetes",
            Self::Fly => "fly",
            Self::Cloudflare => "cloudflare",
            Self::Ec2 => "ec2",
            Self::Nomad => "nomad",
            Self::Smol => "smol",
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn is_remote(&self) -> bool {
        !self.is_local()
    }
}

/// Resource requirements for a deployment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceRequirements {
    /// CPU cores.
    pub cpu: u32,
    /// Memory in bytes.
    pub memory_bytes: u64,
    /// Storage in bytes.
    pub storage_bytes: u64,
    /// Whether network access is needed.
    pub network: bool,
}

impl ResourceRequirements {
    pub fn minimal() -> Self {
        Self {
            cpu: 1,
            memory_bytes: 64 * 1024 * 1024,
            storage_bytes: 512 * 1024 * 1024,
            network: false,
        }
    }

    pub fn developer() -> Self {
        Self {
            cpu: 2,
            memory_bytes: 256 * 1024 * 1024,
            storage_bytes: 2 * 1024 * 1024 * 1024,
            network: true,
        }
    }
}

/// Trust policy for deployment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrustPolicy {
    /// Verify artifact digests before running.
    pub verify_before_run: bool,
    /// Allow cached (previously verified) artifacts.
    pub allow_cached: bool,
    /// Require signed manifest.
    pub require_signed_manifest: bool,
}

impl TrustPolicy {
    pub fn strict() -> Self {
        Self {
            verify_before_run: true,
            allow_cached: false,
            require_signed_manifest: true,
        }
    }

    pub fn standard() -> Self {
        Self {
            verify_before_run: true,
            allow_cached: true,
            require_signed_manifest: false,
        }
    }

    pub fn development() -> Self {
        Self {
            verify_before_run: false,
            allow_cached: true,
            require_signed_manifest: false,
        }
    }
}

/// Placement preferences (non-binding).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PlacementPolicy {
    /// Preferred region (e.g., "us-east-1").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Latency preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency: Option<LatencyPreference>,
    /// Cost preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostPreference>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LatencyPreference {
    Low,
    Medium,
    BestEffort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CostPreference {
    Lowest,
    Balanced,
    Performance,
}

// ================================================================
// Deployment binding
// ================================================================

/// A binding between a machine spec and a deployment target.
///
/// This is the record of "this machine was deployed here."
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentBinding {
    /// Machine spec digest (identity).
    pub machine_id: String,
    /// Machine name (for display).
    pub machine_name: String,
    /// Target this machine is deployed to.
    pub target: DeploymentTarget,
    /// Status of the deployment.
    pub status: DeploymentStatus,
    /// Deployment-specific endpoint (if running).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeploymentStatus {
    Pending,
    Running,
    Stopped,
    Failed,
}

// ================================================================
// Builder helpers
// ================================================================

pub fn local_target() -> DeploymentTarget {
    DeploymentTarget {
        kind: TargetKind::Local,
        resources: ResourceRequirements::minimal(),
        trust_policy: TrustPolicy::development(),
        placement: PlacementPolicy::default(),
        config: std::collections::BTreeMap::new(),
    }
}

pub fn ssh_target(host: &str) -> DeploymentTarget {
    let mut config = std::collections::BTreeMap::new();
    config.insert("host".into(), host.into());
    DeploymentTarget {
        kind: TargetKind::Ssh,
        resources: ResourceRequirements::developer(),
        trust_policy: TrustPolicy::standard(),
        placement: PlacementPolicy::default(),
        config,
    }
}

/// Smol microVM target. `reference` is a `namespace/name:tag` or
/// `namespace/name@sha256:...` string that smolfleet pulls from an
/// OCI-conventions registry on machine creation.
///
/// See `docs/design/smol-target.md` for the full config schema (D4).
pub fn smol_target(reference: &str) -> DeploymentTarget {
    let mut config = std::collections::BTreeMap::new();
    config.insert("reference".into(), reference.into());
    DeploymentTarget {
        kind: TargetKind::Smol,
        resources: ResourceRequirements::developer(),
        trust_policy: TrustPolicy::standard(),
        placement: PlacementPolicy::default(),
        config,
    }
}

pub fn cloud_target(kind: TargetKind, region: &str) -> DeploymentTarget {
    DeploymentTarget {
        kind,
        resources: ResourceRequirements::developer(),
        trust_policy: TrustPolicy::strict(),
        placement: PlacementPolicy {
            region: Some(region.into()),
            latency: Some(LatencyPreference::Low),
            cost: Some(CostPreference::Balanced),
        },
        config: std::collections::BTreeMap::new(),
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_target_is_local() {
        let t = local_target();
        assert!(t.kind.is_local());
        assert!(!t.kind.is_remote());
        assert_eq!(t.kind.name(), "local");
    }

    #[test]
    fn ssh_target_is_remote() {
        let t = ssh_target("host01");
        assert!(t.kind.is_remote());
        assert_eq!(t.config.get("host").unwrap(), "host01");
    }

    #[test]
    fn cloud_target_has_placement() {
        let t = cloud_target(TargetKind::Fly, "us-east-1");
        assert_eq!(t.kind, TargetKind::Fly);
        assert_eq!(t.placement.region.as_deref(), Some("us-east-1"));
        assert_eq!(t.placement.latency, Some(LatencyPreference::Low));
    }

    #[test]
    fn strict_trust_verifies() {
        let policy = TrustPolicy::strict();
        assert!(policy.verify_before_run);
        assert!(!policy.allow_cached);
        assert!(policy.require_signed_manifest);
    }

    #[test]
    fn dev_trust_relaxed() {
        let policy = TrustPolicy::development();
        assert!(!policy.verify_before_run);
        assert!(policy.allow_cached);
    }

    #[test]
    fn deployment_binding_json_roundtrip() {
        let binding = DeploymentBinding {
            machine_id: "blake3:abc123".into(),
            machine_name: "test-machine".into(),
            target: local_target(),
            status: DeploymentStatus::Running,
            endpoint: Some("localhost:8080".into()),
        };

        let json = serde_json::to_string_pretty(&binding).unwrap();
        let parsed: DeploymentBinding = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.machine_id, "blake3:abc123");
        assert_eq!(parsed.status, DeploymentStatus::Running);
        assert_eq!(parsed.endpoint.as_deref(), Some("localhost:8080"));
    }

    #[test]
    fn all_target_kinds() {
        let kinds = [
            TargetKind::Local, TargetKind::Ssh, TargetKind::Docker,
            TargetKind::Kubernetes, TargetKind::Fly, TargetKind::Cloudflare,
            TargetKind::Ec2, TargetKind::Nomad, TargetKind::Smol,
        ];
        for kind in &kinds {
            assert!(!kind.name().is_empty());
        }
        assert_eq!(kinds.len(), 9);
    }

    #[test]
    fn smol_target_carries_reference() {
        let t = smol_target("library/go:latest");
        assert_eq!(t.kind, TargetKind::Smol);
        assert_eq!(t.kind.name(), "smol");
        assert!(t.kind.is_remote());
        assert_eq!(t.config.get("reference").unwrap(), "library/go:latest");
    }

    // C.3 — serde round-trip for the wire form (confirms the
    // `rename_all = "lowercase"` on TargetKind lets the smol kind
    // ride through the controld / webmachine-daemon wire as the
    // JSON string `"smol"`).
    #[test]
    fn target_kind_smol_serializes_as_lowercase_string() {
        let json = serde_json::to_string(&TargetKind::Smol).unwrap();
        assert_eq!(json, "\"smol\"");
        let parsed: TargetKind = serde_json::from_str("\"smol\"").unwrap();
        assert_eq!(parsed, TargetKind::Smol);
    }

    #[test]
    fn smol_deployment_target_full_json_roundtrip() {
        let t = smol_target("library/go:latest");
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains("\"kind\":\"smol\""), "kind wire form: {json}");
        assert!(json.contains("\"reference\""), "config carried: {json}");
        let parsed: DeploymentTarget = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.kind, TargetKind::Smol);
        assert_eq!(parsed.config.get("reference").unwrap(), "library/go:latest");
    }

    #[test]
    fn resource_requirements_json_roundtrip() {
        let r = ResourceRequirements::developer();
        let json = serde_json::to_string(&r).unwrap();
        let parsed: ResourceRequirements = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.cpu, 2);
        assert!(parsed.network);
    }

    #[test]
    fn same_spec_different_targets() {
        // This test proves the key invariant: same machine identity
        // can be deployed to different targets
        let machine_id = "blake3:abc123def456";

        let local = DeploymentBinding {
            machine_id: machine_id.into(),
            machine_name: "my-machine".into(),
            target: local_target(),
            status: DeploymentStatus::Running,
            endpoint: None,
        };

        let cloud = DeploymentBinding {
            machine_id: machine_id.into(),
            machine_name: "my-machine".into(),
            target: cloud_target(TargetKind::Fly, "us-east-1"),
            status: DeploymentStatus::Pending,
            endpoint: None,
        };

        // Same machine identity, different targets
        assert_eq!(local.machine_id, cloud.machine_id);
        assert_ne!(local.target.kind, cloud.target.kind);
    }
}
