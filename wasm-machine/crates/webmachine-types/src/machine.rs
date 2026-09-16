//! Machine specification and network attachment types.

use crate::artifact::ArtifactRef;

// ================================================================
// Machine specification
// ================================================================

/// Complete machine specification — the root of machine identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineSpec {
    pub schema_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine_id: String,
    pub capability_profile: CapabilityProfile,
    pub kernel_ref: ArtifactRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rootfs_ref: Option<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disk_refs: Vec<DiskAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshot_refs: Vec<SnapshotRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_refs: Vec<ToolRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_policy: Option<RestorePolicy>,
    /// vTPM binding — the machine's cryptographic authority personality.
    /// vtpm_id is stable; keys are mutable state inside the vTPM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vtpm_binding: Option<crate::vtpm::VtpmBinding>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_attachments: Vec<NetworkAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_policy: Option<NetworkPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_ref: Option<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployment_hints: Vec<DeploymentHint>,
}

impl MachineSpec {
    pub fn compute_id(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        let hash = blake3::hash(json.as_bytes());
        format!("blake3:{}", hash.to_hex())
    }

    pub fn seal(&mut self) {
        self.machine_id = String::new();
        self.machine_id = self.compute_id();
    }

    pub fn verify_id(&self) -> bool {
        if self.machine_id.is_empty() { return false; }
        let mut check = self.clone();
        check.machine_id = String::new();
        self.machine_id == check.compute_id()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CapabilityProfile {
    pub trust_mode: String,
    pub filesystem: bool,
    pub network: bool,
    pub compute: bool,
    pub repository: bool,
    pub memory_bytes: u64,
    #[serde(default = "default_one")]
    pub cpus: u32,
}

fn default_one() -> u32 { 1 }

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiskAttachment {
    pub name: String,
    pub artifact: ArtifactRef,
    pub mode: DiskMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_point: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskMode { ReadOnly, ReadWrite, CopyOnWrite }

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SnapshotRef {
    pub name: String,
    pub artifact: ArtifactRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_digest: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolRef {
    pub name: String,
    pub version: String,
    pub artifact: ArtifactRef,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentHint {
    pub key: String,
    pub value: String,
}

// ================================================================
// Restore policy
// ================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RestorePolicy {
    pub mode: RestoreMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_ref: Option<SnapshotRef>,
    #[serde(default)]
    pub hydration: HydrationPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreMode { None, Checkpoint, Snapshot, JournalReplay, HydrateAndReplay }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HydrationPolicy { Eager, ActivationFirst, #[default] Tiered, Lazy }

// ================================================================
// Network attachments
// ================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkAttachment {
    pub name: String,
    pub backend: NetworkBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    pub authority: NetworkAuthority,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum NetworkBackend {
    WireguardVpn {
        peers: Vec<WireguardPeer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        private_key_ref: Option<SecretRef>,
    },
    HostNetwork,
    PacketNet { mode: String },
    WasiSockets,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WireguardPeer {
    pub name: String,
    pub public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_ips: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preshared_key_ref: Option<SecretRef>,
    #[serde(default)]
    pub keepalive: u16,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkAuthority {
    #[serde(default)]
    pub may_connect: bool,
    #[serde(default)]
    pub may_listen: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_route: Vec<String>,
    #[serde(default)]
    pub may_resolve_dns: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum SecretRef {
    SealedSecret { ref_id: String, #[serde(default, skip_serializing_if = "Option::is_none")] policy: Option<String> },
    EnvVar { name: String },
    FilePath { path: String },
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct NetworkPolicy {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub http_fetch: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tcp_connect: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub udp_send: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tun_cidrs: Vec<String>,
    #[serde(default)]
    pub allow_dns: bool,
    #[serde(default)]
    pub allow_icmp: bool,
}
