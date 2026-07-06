//! A1.0 — Agent manifest generation from machine capability model.
//!
//! The manifest is the runtime serialization of the admitted machine
//! contract. It is derived, not curated — generated from ResourceClass
//! set, realized bindings, effective policy, and tool exposure rules.
//!
//! Pipeline:
//!   ResourceClass set → realized bindings → effective capabilities
//!     → policy resolution → tool exposure → manifest
//!
//! Doctrine:
//!   - Manifest is derived from machine state, not hand-authored
//!   - Only emits capabilities that are actually usable
//!   - Policy is resolved and concrete, not theoretical
//!   - Tool names are stable across releases
//!   - Agent-legible: small, explicit, low-ambiguity fields
//!
//! Key statement:
//!   WebMachine is not exposing tools. It is exposing a
//!   capability-defined operating environment, where tools are
//!   simply the userland representation of those capabilities.

use std::collections::BTreeMap;
use crate::attachment::ResourceClass;

// ================================================================
// Schema version
// ================================================================

pub const MANIFEST_SCHEMA_VERSION: &str = "1.0";

// ================================================================
// Tool classification
// ================================================================

/// How a tool interacts with the machine boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolClass {
    /// Pure in-guest execution. No host interaction.
    Local,
    /// Backed by WebMachine projections. Auditable, policy-enforced.
    Projected,
    /// High-risk operations requiring policy gates or approval.
    Brokered,
}

impl ToolClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Projected => "projected",
            Self::Brokered => "brokered",
        }
    }
}

// ================================================================
// Effect classification
// ================================================================

/// What kind of external effect a tool may produce.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolEffect {
    FilesystemRead,
    FilesystemWrite,
    Network,
    ExternalWrite,
    SecretRead,
    RepoMutate,
    ProcessExec,
}

impl ToolEffect {
    pub fn name(&self) -> &'static str {
        match self {
            Self::FilesystemRead => "filesystem-read",
            Self::FilesystemWrite => "filesystem-write",
            Self::Network => "network",
            Self::ExternalWrite => "external-write",
            Self::SecretRead => "secret-read",
            Self::RepoMutate => "repo-mutate",
            Self::ProcessExec => "process-exec",
        }
    }
}

// ================================================================
// Tool entry
// ================================================================

/// A single tool exposed to the agent.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolEntry {
    pub name: String,
    pub class: ToolClass,
    pub summary: String,
    pub usage: String,
    pub effects: Vec<ToolEffect>,
    pub capability: String,
    pub resource_class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
    #[serde(default)]
    pub policy: ToolPolicy,
    #[serde(default)]
    pub audit: AuditConfig,
}

/// Policy metadata for a tool.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ToolPolicy {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub requires_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// Audit configuration for a tool.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AuditConfig {
    #[serde(default)]
    pub enabled: bool,
}

// ================================================================
// Capability entry
// ================================================================

/// A machine capability exposed in the manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CapabilityEntry {
    pub name: String,
    pub resource_class: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

// ================================================================
// Resource entry
// ================================================================

/// An attached resource visible to the agent.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceEntry {
    pub resource_class: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub mode: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, String>,
}

// ================================================================
// Filesystem section
// ================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FilesystemSection {
    pub workspace: String,
    pub mounts: Vec<MountEntry>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MountEntry {
    pub name: String,
    pub path: String,
    pub mode: String,
}

// ================================================================
// Network section
// ================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkSection {
    pub ambient: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projected: Vec<ProjectedNetwork>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectedNetwork {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
}

// ================================================================
// Policy section
// ================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PolicySection {
    pub trust_mode: String,
    pub host_exec: String,
    pub external_publish: String,
    pub secrets_access: String,
}

// ================================================================
// Machine manifest
// ================================================================

/// The complete agent-facing machine manifest.
///
/// This is the runtime serialization of the admitted machine contract.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentManifest {
    pub schema_version: String,
    pub machine: MachineSection,
    pub filesystem: FilesystemSection,
    pub network: NetworkSection,
    pub policy: PolicySection,
    pub capabilities: Vec<CapabilityEntry>,
    pub tools: Vec<ToolEntry>,
    pub resources: Vec<ResourceEntry>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineSection {
    pub id: String,
    pub trust_mode: String,
}

impl AgentManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("parse manifest: {}", e))
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    pub fn capability_count(&self) -> usize {
        self.capabilities.len()
    }

    pub fn find_tool(&self, name: &str) -> Option<&ToolEntry> {
        self.tools.iter().find(|t| t.name == name)
    }

    pub fn find_capability(&self, name: &str) -> Option<&CapabilityEntry> {
        self.capabilities.iter().find(|c| c.name == name)
    }

    pub fn tools_by_class(&self, class: ToolClass) -> Vec<&ToolEntry> {
        self.tools.iter().filter(|t| t.class == class).collect()
    }

    pub fn tools_with_effect(&self, effect: &ToolEffect) -> Vec<&ToolEntry> {
        self.tools.iter().filter(|t| t.effects.contains(effect)).collect()
    }

    pub fn tools_requiring_approval(&self) -> Vec<&ToolEntry> {
        self.tools.iter().filter(|t| t.policy.requires_approval).collect()
    }
}

// ================================================================
// Manifest generation
// ================================================================

/// Configuration for manifest generation.
#[derive(Debug, Clone)]
pub struct ManifestConfig {
    pub machine_id: String,
    pub trust_mode: String,
    pub workspace_path: String,
    pub resource_classes: Vec<ResourceClass>,
    pub mounts: Vec<(String, String, String)>, // (name, path, mode)
    pub allowed_hosts: Vec<String>,
    pub host_exec_enabled: bool,
    pub publish_requires_approval: bool,
    pub secrets_enabled: bool,
}

impl ManifestConfig {
    /// Minimal agent configuration.
    pub fn minimal(machine_id: &str) -> Self {
        Self {
            machine_id: machine_id.into(),
            trust_mode: "strict".into(),
            workspace_path: "/workspace".into(),
            resource_classes: vec![ResourceClass::Filesystem],
            mounts: vec![
                ("workspace".into(), "/workspace".into(), "read-write".into()),
            ],
            allowed_hosts: Vec::new(),
            host_exec_enabled: false,
            publish_requires_approval: true,
            secrets_enabled: false,
        }
    }

    /// Developer agent with network access.
    pub fn developer(machine_id: &str, allowed_hosts: Vec<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            trust_mode: "trusted-local".into(),
            workspace_path: "/workspace".into(),
            resource_classes: vec![
                ResourceClass::Filesystem,
                ResourceClass::Network,
                ResourceClass::Compute,
            ],
            mounts: vec![
                ("workspace".into(), "/workspace".into(), "read-write".into()),
                ("base".into(), "/mnt/base".into(), "read-only".into()),
            ],
            allowed_hosts,
            host_exec_enabled: false,
            publish_requires_approval: true,
            secrets_enabled: false,
        }
    }
}

/// Generate a complete agent manifest from configuration.
///
/// This is the derivation pipeline:
///   config → filesystem → network → policy → capabilities → tools → manifest
pub fn generate_manifest(config: &ManifestConfig) -> AgentManifest {
    let has_network = config.resource_classes.contains(&ResourceClass::Network)
        || config.resource_classes.contains(&ResourceClass::Projection);
    let has_compute = config.resource_classes.contains(&ResourceClass::Compute);
    let has_filesystem = config.resource_classes.contains(&ResourceClass::Filesystem);
    let has_ipc = config.resource_classes.contains(&ResourceClass::Ipc);
    let has_webauthn = config.resource_classes.contains(&ResourceClass::Webauthn);

    // Stage 1: Filesystem
    let filesystem = FilesystemSection {
        workspace: config.workspace_path.clone(),
        mounts: config.mounts.iter().map(|(n, p, m)| MountEntry {
            name: n.clone(), path: p.clone(), mode: m.clone(),
        }).collect(),
    };

    // Stage 2: Network
    let network = if has_network && !config.allowed_hosts.is_empty() {
        NetworkSection {
            ambient: "disabled".into(),
            projected: vec![ProjectedNetwork {
                name: "http-egress".into(),
                allowed_hosts: config.allowed_hosts.clone(),
            }],
        }
    } else if has_network {
        NetworkSection {
            ambient: "disabled".into(),
            projected: vec![ProjectedNetwork {
                name: "http-egress".into(),
                allowed_hosts: Vec::new(),
            }],
        }
    } else {
        NetworkSection {
            ambient: "disabled".into(),
            projected: Vec::new(),
        }
    };

    // Stage 3: Policy
    let policy = PolicySection {
        trust_mode: config.trust_mode.clone(),
        host_exec: if config.host_exec_enabled { "enabled" } else { "disabled" }.into(),
        external_publish: if config.publish_requires_approval {
            "approval-required"
        } else {
            "enabled"
        }.into(),
        secrets_access: if config.secrets_enabled { "enabled" } else { "disabled" }.into(),
    };

    // Stage 4: Capabilities
    let mut capabilities = Vec::new();
    if has_filesystem {
        capabilities.push(CapabilityEntry {
            name: "filesystem/workspace".into(),
            resource_class: "Filesystem".into(),
            mode: "enabled".into(),
            tools: Vec::new(),
        });
    }
    if has_network {
        capabilities.push(CapabilityEntry {
            name: "network/http-egress".into(),
            resource_class: "Network".into(),
            mode: "brokered".into(),
            tools: vec!["wm-http".into()],
        });
    }
    if has_compute {
        capabilities.push(CapabilityEntry {
            name: "artifact/publish".into(),
            resource_class: "Compute".into(),
            mode: if config.publish_requires_approval {
                "approval-required"
            } else {
                "enabled"
            }.into(),
            tools: vec!["wm-publish".into()],
        });
    }
    if has_ipc {
        capabilities.push(CapabilityEntry {
            name: "ipc/control".into(),
            resource_class: "Ipc".into(),
            mode: "enabled".into(),
            tools: Vec::new(),
        });
    }
    if has_webauthn {
        capabilities.push(CapabilityEntry {
            name: "webauthn/assert".into(),
            resource_class: "Webauthn".into(),
            mode: "brokered".into(),
            tools: Vec::new(),
        });
    }

    // Stage 5: Tools
    let mut tools = Vec::new();

    // Class A: Local tools (always present)
    tools.push(ToolEntry {
        name: "grep".into(),
        class: ToolClass::Local,
        summary: "Search file contents".into(),
        usage: "grep <pattern> <file>".into(),
        effects: vec![ToolEffect::FilesystemRead],
        capability: "filesystem/workspace".into(),
        resource_class: "Filesystem".into(),
        projection: None,
        policy: ToolPolicy::default(),
        audit: AuditConfig { enabled: false },
    });
    tools.push(ToolEntry {
        name: "python".into(),
        class: ToolClass::Local,
        summary: "Run Python against local workspace".into(),
        usage: "python <script>".into(),
        effects: vec![ToolEffect::FilesystemRead, ToolEffect::FilesystemWrite],
        capability: "filesystem/workspace".into(),
        resource_class: "Filesystem".into(),
        projection: None,
        policy: ToolPolicy::default(),
        audit: AuditConfig { enabled: false },
    });

    // Class B: Projected tools
    if has_network {
        tools.push(ToolEntry {
            name: "wm-http".into(),
            class: ToolClass::Projected,
            summary: "HTTP access via policy-controlled projection".into(),
            usage: "wm-http <METHOD> <URL> [--header K:V] [--body FILE]".into(),
            effects: vec![ToolEffect::Network],
            capability: "network/http-egress".into(),
            resource_class: "Network".into(),
            projection: Some("wasi-sockets-bridge".into()),
            policy: ToolPolicy {
                allowed_hosts: config.allowed_hosts.clone(),
                requires_approval: false,
                mode: Some("brokered".into()),
            },
            audit: AuditConfig { enabled: true },
        });
    }
    if has_filesystem {
        tools.push(ToolEntry {
            name: "wm-git".into(),
            class: ToolClass::Projected,
            summary: "Git operations over attached repository capability".into(),
            usage: "wm-git <command> [args]".into(),
            effects: vec![ToolEffect::FilesystemRead, ToolEffect::FilesystemWrite, ToolEffect::RepoMutate],
            capability: "repo/git".into(),
            resource_class: "Filesystem".into(),
            projection: Some("repo-projection".into()),
            policy: ToolPolicy::default(),
            audit: AuditConfig { enabled: true },
        });
    }

    // Class C: Brokered tools
    if has_compute {
        tools.push(ToolEntry {
            name: "wm-publish".into(),
            class: ToolClass::Brokered,
            summary: "Publish artifacts through brokered capability".into(),
            usage: "wm-publish <artifact>".into(),
            effects: vec![ToolEffect::ExternalWrite],
            capability: "artifact/publish".into(),
            resource_class: "Compute".into(),
            projection: None,
            policy: ToolPolicy {
                requires_approval: config.publish_requires_approval,
                mode: Some("brokered".into()),
                ..Default::default()
            },
            audit: AuditConfig { enabled: true },
        });
    }

    // Stage 6: Resources
    let mut resources = Vec::new();
    for (name, path, mode) in &config.mounts {
        resources.push(ResourceEntry {
            resource_class: "Filesystem".into(),
            name: name.clone(),
            path: Some(path.clone()),
            mode: mode.clone(),
            details: BTreeMap::new(),
        });
    }
    if has_network {
        let mut details = BTreeMap::new();
        if !config.allowed_hosts.is_empty() {
            details.insert("allowed_hosts".into(), config.allowed_hosts.join(", "));
        }
        resources.push(ResourceEntry {
            resource_class: "Network".into(),
            name: "http-egress".into(),
            path: None,
            mode: "projected".into(),
            details,
        });
    }

    // Stage 7: Assemble
    AgentManifest {
        schema_version: MANIFEST_SCHEMA_VERSION.into(),
        machine: MachineSection {
            id: config.machine_id.clone(),
            trust_mode: config.trust_mode.clone(),
        },
        filesystem,
        network,
        policy,
        capabilities,
        tools,
        resources,
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // -- Generation --

    #[test]
    fn minimal_manifest_has_local_tools() {
        let config = ManifestConfig::minimal("test-agent");
        let manifest = generate_manifest(&config);

        assert_eq!(manifest.schema_version, "1.0");
        assert_eq!(manifest.machine.id, "test-agent");
        assert_eq!(manifest.machine.trust_mode, "strict");
        assert!(manifest.tool_count() >= 2); // grep, python at minimum
        assert!(manifest.find_tool("grep").is_some());
        assert_eq!(manifest.find_tool("grep").unwrap().class, ToolClass::Local);
    }

    #[test]
    fn minimal_manifest_no_network_tools() {
        let config = ManifestConfig::minimal("test-agent");
        let manifest = generate_manifest(&config);

        assert!(manifest.find_tool("wm-http").is_none());
        assert!(manifest.find_tool("wm-publish").is_none());
        assert!(manifest.network.projected.is_empty());
    }

    #[test]
    fn developer_manifest_has_projected_tools() {
        let config = ManifestConfig::developer(
            "dev-agent",
            vec!["api.example.com".into(), "github.com".into()],
        );
        let manifest = generate_manifest(&config);

        let http = manifest.find_tool("wm-http").unwrap();
        assert_eq!(http.class, ToolClass::Projected);
        assert!(http.effects.contains(&ToolEffect::Network));
        assert_eq!(http.policy.allowed_hosts.len(), 2);
        assert!(http.audit.enabled);
    }

    #[test]
    fn developer_manifest_has_brokered_publish() {
        let config = ManifestConfig::developer("dev-agent", vec![]);
        let manifest = generate_manifest(&config);

        let publish = manifest.find_tool("wm-publish").unwrap();
        assert_eq!(publish.class, ToolClass::Brokered);
        assert!(publish.policy.requires_approval);
        assert!(publish.effects.contains(&ToolEffect::ExternalWrite));
    }

    #[test]
    fn network_disabled_without_resource_class() {
        let config = ManifestConfig::minimal("test");
        let manifest = generate_manifest(&config);

        assert_eq!(manifest.network.ambient, "disabled");
        assert!(manifest.network.projected.is_empty());
    }

    // -- Capabilities --

    #[test]
    fn capabilities_match_resource_classes() {
        let config = ManifestConfig::developer("test", vec!["api.example.com".into()]);
        let manifest = generate_manifest(&config);

        assert!(manifest.find_capability("filesystem/workspace").is_some());
        assert!(manifest.find_capability("network/http-egress").is_some());
        assert!(manifest.find_capability("artifact/publish").is_some());
    }

    #[test]
    fn capability_links_to_tools() {
        let config = ManifestConfig::developer("test", vec![]);
        let manifest = generate_manifest(&config);

        let net_cap = manifest.find_capability("network/http-egress").unwrap();
        assert!(net_cap.tools.contains(&"wm-http".to_string()));
    }

    // -- Policy --

    #[test]
    fn policy_reflects_config() {
        let config = ManifestConfig::minimal("test");
        let manifest = generate_manifest(&config);

        assert_eq!(manifest.policy.trust_mode, "strict");
        assert_eq!(manifest.policy.host_exec, "disabled");
        assert_eq!(manifest.policy.external_publish, "approval-required");
        assert_eq!(manifest.policy.secrets_access, "disabled");
    }

    // -- Tool queries --

    #[test]
    fn tools_by_class() {
        let config = ManifestConfig::developer("test", vec!["x.com".into()]);
        let manifest = generate_manifest(&config);

        let local = manifest.tools_by_class(ToolClass::Local);
        assert!(local.len() >= 2);
        for t in &local {
            assert_eq!(t.class, ToolClass::Local);
        }

        let projected = manifest.tools_by_class(ToolClass::Projected);
        assert!(!projected.is_empty());

        let brokered = manifest.tools_by_class(ToolClass::Brokered);
        assert!(!brokered.is_empty());
    }

    #[test]
    fn tools_with_network_effect() {
        let config = ManifestConfig::developer("test", vec!["x.com".into()]);
        let manifest = generate_manifest(&config);

        let net_tools = manifest.tools_with_effect(&ToolEffect::Network);
        assert_eq!(net_tools.len(), 1);
        assert_eq!(net_tools[0].name, "wm-http");
    }

    #[test]
    fn tools_requiring_approval() {
        let config = ManifestConfig::developer("test", vec![]);
        let manifest = generate_manifest(&config);

        let approval = manifest.tools_requiring_approval();
        assert_eq!(approval.len(), 1);
        assert_eq!(approval[0].name, "wm-publish");
    }

    // -- Resources --

    #[test]
    fn resources_reflect_mounts() {
        let config = ManifestConfig::developer("test", vec!["x.com".into()]);
        let manifest = generate_manifest(&config);

        let workspace = manifest.resources.iter()
            .find(|r| r.name == "workspace").unwrap();
        assert_eq!(workspace.path.as_deref(), Some("/workspace"));
        assert_eq!(workspace.mode, "read-write");

        let net = manifest.resources.iter()
            .find(|r| r.name == "http-egress").unwrap();
        assert_eq!(net.mode, "projected");
    }

    // -- Filesystem section --

    #[test]
    fn filesystem_section_populated() {
        let config = ManifestConfig::developer("test", vec![]);
        let manifest = generate_manifest(&config);

        assert_eq!(manifest.filesystem.workspace, "/workspace");
        assert_eq!(manifest.filesystem.mounts.len(), 2);
        assert_eq!(manifest.filesystem.mounts[0].name, "workspace");
        assert_eq!(manifest.filesystem.mounts[1].name, "base");
    }

    // -- JSON roundtrip --

    #[test]
    fn manifest_json_roundtrip() {
        let config = ManifestConfig::developer(
            "roundtrip-test",
            vec!["api.example.com".into()],
        );
        let manifest = generate_manifest(&config);
        let json = manifest.to_json();
        let parsed = AgentManifest::from_json(&json).unwrap();

        assert_eq!(parsed.schema_version, "1.0");
        assert_eq!(parsed.machine.id, "roundtrip-test");
        assert_eq!(parsed.tool_count(), manifest.tool_count());
        assert!(parsed.find_tool("wm-http").is_some());
    }

    // -- Derived, not curated --

    #[test]
    fn manifest_is_deterministic() {
        let config = ManifestConfig::developer("test", vec!["api.example.com".into()]);
        let m1 = generate_manifest(&config);
        let m2 = generate_manifest(&config);
        assert_eq!(m1.to_json(), m2.to_json());
    }

    #[test]
    fn only_usable_capabilities_emitted() {
        // No network class → no network capability or tool
        let config = ManifestConfig::minimal("test");
        let manifest = generate_manifest(&config);

        assert!(manifest.find_capability("network/http-egress").is_none());
        assert!(manifest.find_tool("wm-http").is_none());
    }

    // -- Effect classification --

    #[test]
    fn local_tools_have_filesystem_effects_only() {
        let config = ManifestConfig::minimal("test");
        let manifest = generate_manifest(&config);

        for tool in manifest.tools_by_class(ToolClass::Local) {
            for effect in &tool.effects {
                assert!(
                    matches!(effect, ToolEffect::FilesystemRead | ToolEffect::FilesystemWrite),
                    "local tool {} has non-filesystem effect {:?}",
                    tool.name, effect,
                );
            }
        }
    }

    #[test]
    fn brokered_tools_are_audited() {
        let config = ManifestConfig::developer("test", vec![]);
        let manifest = generate_manifest(&config);

        for tool in manifest.tools_by_class(ToolClass::Brokered) {
            assert!(tool.audit.enabled, "brokered tool {} not audited", tool.name);
        }
    }

    #[test]
    fn projected_tools_are_audited() {
        let config = ManifestConfig::developer("test", vec!["x.com".into()]);
        let manifest = generate_manifest(&config);

        for tool in manifest.tools_by_class(ToolClass::Projected) {
            assert!(tool.audit.enabled, "projected tool {} not audited", tool.name);
        }
    }
}
