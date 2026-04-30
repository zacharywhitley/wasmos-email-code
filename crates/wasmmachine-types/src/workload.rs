//! Workload specification — defines what a cell runs.
//!
//! WorkloadSpec is the generalized unit. MachineSpec is one kind.
//! A cell adopts a personality that determines runtime semantics.

use crate::artifact::ArtifactRef;
use crate::capability::CapabilityManifest;

// ================================================================
// Workload kind + personality
// ================================================================

/// What kind of workload this cell runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkloadKind {
    /// POSIX-like machine — filesystem, processes, networking.
    Machine,
    /// WASI CLI command — single execution, stdin/stdout, short-lived.
    Command,
    /// Network service — long-running, exposes ports, WireGuard IP.
    Service,
    /// WIT component — structured capability bindings.
    Component,
    /// Agent tool — specialized execution for AI agents.
    AgentTool,
}

/// Cell personality — determines runtime semantics.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum CellPersonality {
    /// Full POSIX-like environment (v86 + kernel + initramfs).
    Machine {
        /// Kernel profile name.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        kernel_profile: String,
    },
    /// WASI CLI command (single wasm component, run-to-completion).
    Command {
        /// Arguments to pass.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Working directory.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cwd: String,
    },
    /// Network service (long-running, exposes endpoints).
    Service {
        /// Ports this service listens on.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ports: Vec<ServicePort>,
        /// Health check path (e.g., "/health").
        #[serde(default, skip_serializing_if = "String::is_empty")]
        health_check: String,
    },
    /// WIT component with structured interfaces.
    Component {
        /// WIT world this component targets.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        wit_world: String,
    },
    /// Agent tool — invoked by an AI agent.
    AgentTool {
        /// Tool name.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        tool_name: String,
    },
}

/// A port exposed by a service cell.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServicePort {
    /// Port number.
    pub port: u16,
    /// Protocol (http, tcp, udp).
    pub protocol: String,
    /// Human-readable name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

// ================================================================
// Workload specification
// ================================================================

/// Workload specification — what a cell runs.
///
/// Generalizes MachineSpec. Machine is one kind; Command, Service,
/// and Component are the others.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkloadSpec {
    /// Unique workload identifier.
    pub workload_id: String,
    /// Human-readable name.
    pub name: String,
    /// What kind of workload.
    pub kind: WorkloadKind,
    /// Cell personality (runtime semantics).
    pub personality: CellPersonality,
    /// Primary artifact (wasm component, machine spec, etc.).
    pub artifact: ArtifactRef,
    /// Additional artifacts (filesystem payload, config, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Entrypoint (command name, function, etc.).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entrypoint: String,
    /// Declared capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilityManifest>,
    /// Resource limits.
    pub resource_limits: super::execution::CellResourceLimits,
    /// Network attachments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_attachments: Vec<String>,
    /// Environment variables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<(String, String)>,
}

impl WorkloadSpec {
    /// Compute content digest.
    pub fn compute_id(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        format!("blake3:{}", blake3::hash(json.as_bytes()).to_hex())
    }

    /// Build a Machine workload from a name and kernel profile.
    pub fn machine(name: &str, kernel_profile: &str, component: ArtifactRef) -> Self {
        Self {
            workload_id: String::new(),
            name: name.into(),
            kind: WorkloadKind::Machine,
            personality: CellPersonality::Machine { kernel_profile: kernel_profile.into() },
            artifact: component,
            artifacts: Vec::new(),
            entrypoint: String::new(),
            capabilities: None,
            resource_limits: super::execution::CellResourceLimits::default(),
            network_attachments: Vec::new(),
            environment: Vec::new(),
        }
    }

    /// Build a Command workload.
    pub fn command(name: &str, component: ArtifactRef, args: Vec<String>) -> Self {
        Self {
            workload_id: String::new(),
            name: name.into(),
            kind: WorkloadKind::Command,
            personality: CellPersonality::Command { args, cwd: String::new() },
            artifact: component,
            artifacts: Vec::new(),
            entrypoint: name.into(),
            capabilities: None,
            resource_limits: super::execution::CellResourceLimits::default(),
            network_attachments: Vec::new(),
            environment: Vec::new(),
        }
    }

    /// Build a Service workload.
    pub fn service(name: &str, component: ArtifactRef, ports: Vec<ServicePort>) -> Self {
        Self {
            workload_id: String::new(),
            name: name.into(),
            kind: WorkloadKind::Service,
            personality: CellPersonality::Service { ports, health_check: "/health".into() },
            artifact: component,
            artifacts: Vec::new(),
            entrypoint: name.into(),
            capabilities: None,
            resource_limits: super::execution::CellResourceLimits::default(),
            network_attachments: Vec::new(),
            environment: Vec::new(),
        }
    }
}

// ================================================================
// System cells — self-hosted infrastructure
// ================================================================

/// Cell priority class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CellPriority {
    /// System infrastructure (discovery, registry, DNS). Restarted always.
    Infrastructure,
    /// Normal user workload.
    Normal,
    /// Low priority (batch, background).
    Background,
}

/// Restart policy for a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    /// Always restart on exit.
    Always,
    /// Restart only on failure (non-zero exit).
    OnFailure,
    /// Never restart.
    Never,
}

/// System cell descriptor — self-hosted infrastructure service.
///
/// A SystemCell is a ServiceCell with lifecycle priority. Controld
/// admits it; execd runs it as infrastructure before user workloads.
///
/// Bootstrap order:
///   1. controld + execd start (host daemons)
///   2. execd starts SystemCells (discovery, registry, cache, DNS)
///   3. controld registers them as system services
///   4. user workloads depend on those services
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SystemCellSpec {
    /// System service name (e.g., "discovery", "artifact-cache", "dns").
    pub name: String,
    /// The underlying workload.
    pub workload: WorkloadSpec,
    /// Priority class.
    pub priority: CellPriority,
    /// Restart policy.
    pub restart_policy: RestartPolicy,
    /// Owner (always "system" for SystemCells).
    pub owner: String,
}

/// Well-known system service names.
pub mod system_services {
    pub const DISCOVERY_REGISTRY: &str = "system.discovery";
    pub const ARTIFACT_CACHE: &str = "system.artifact-cache";
    pub const ARTIFACT_REGISTRY: &str = "system.artifact-registry";
    pub const PACKAGE_INDEX: &str = "system.package-index";
    pub const SNAPSHOT_CATALOG: &str = "system.snapshot-catalog";
    pub const DNS: &str = "system.dns";
    pub const LOG_AGGREGATOR: &str = "system.logs";
    pub const METRICS: &str = "system.metrics";
    pub const SCHEDULER_HELPER: &str = "system.scheduler";
}

// ================================================================
// Discovery
// ================================================================

/// Node descriptor — how a node advertises itself.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NodeDescriptor {
    /// Node identifier.
    pub node_id: String,
    /// WireGuard IP on the data plane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wireguard_ip: Option<String>,
    /// Control plane endpoint.
    pub control_endpoint: String,
    /// Execution endpoint (if this node runs execd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_endpoint: Option<String>,
    /// Roles this node serves.
    pub roles: Vec<NodeRole>,
    /// Last heartbeat timestamp.
    pub last_seen_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NodeRole {
    /// Runs controld.
    Control,
    /// Runs execd (hosts cells).
    Execution,
    /// Browser node (constrained execd).
    Browser,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact::ArtifactRef;

    fn test_artifact() -> ArtifactRef {
        ArtifactRef {
            digest: "blake3:test".into(),
            size: 1024,
            media_type: "application/wasm".into(),
            sources: Vec::new(),
        }
    }

    #[test]
    fn machine_workload() {
        let w = WorkloadSpec::machine("devbox", "kernel-agent", test_artifact());
        assert_eq!(w.kind, WorkloadKind::Machine);
        match w.personality {
            CellPersonality::Machine { ref kernel_profile } => assert_eq!(kernel_profile, "kernel-agent"),
            _ => panic!("wrong personality"),
        }
    }

    #[test]
    fn command_workload() {
        let w = WorkloadSpec::command("ls", test_artifact(), vec!["-la".into()]);
        assert_eq!(w.kind, WorkloadKind::Command);
        match w.personality {
            CellPersonality::Command { ref args, .. } => assert_eq!(args, &["-la"]),
            _ => panic!("wrong personality"),
        }
    }

    #[test]
    fn service_workload() {
        let w = WorkloadSpec::service("api", test_artifact(), vec![
            ServicePort { port: 8080, protocol: "http".into(), name: "api".into() },
        ]);
        assert_eq!(w.kind, WorkloadKind::Service);
        match w.personality {
            CellPersonality::Service { ref ports, .. } => assert_eq!(ports[0].port, 8080),
            _ => panic!("wrong personality"),
        }
    }

    #[test]
    fn workload_serializable() {
        let w = WorkloadSpec::machine("test", "minimal", test_artifact());
        let json = serde_json::to_string(&w).unwrap();
        let parsed: WorkloadSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.kind, WorkloadKind::Machine);
    }

    #[test]
    fn node_descriptor() {
        let node = NodeDescriptor {
            node_id: "node-1".into(),
            wireguard_ip: Some("10.0.0.1".into()),
            control_endpoint: "http://node-1:9090".into(),
            execution_endpoint: Some("http://node-1:9091".into()),
            roles: vec![NodeRole::Control, NodeRole::Execution],
            last_seen_ms: 1000,
        };
        let json = serde_json::to_string(&node).unwrap();
        assert!(json.contains("node-1"));
        assert!(json.contains("control"));
        assert!(json.contains("execution"));
    }

    #[test]
    fn all_personalities_serialize() {
        let personalities = vec![
            CellPersonality::Machine { kernel_profile: "agent".into() },
            CellPersonality::Command { args: vec!["--help".into()], cwd: "/tmp".into() },
            CellPersonality::Service {
                ports: vec![ServicePort { port: 80, protocol: "http".into(), name: String::new() }],
                health_check: "/health".into(),
            },
            CellPersonality::Component { wit_world: "wasi:http/proxy".into() },
            CellPersonality::AgentTool { tool_name: "github".into() },
        ];
        for p in &personalities {
            let json = serde_json::to_string(p).unwrap();
            let _: CellPersonality = serde_json::from_str(&json).unwrap();
        }
    }
}
