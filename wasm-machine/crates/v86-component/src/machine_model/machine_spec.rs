//! S1 — Machine specification: the root of machine identity.
//!
//! A MachineSpec is a content-addressed artifact graph. It names
//! every component of a machine — kernel, rootfs, disks, snapshots,
//! tools, policy — by digest. The spec itself has a digest.
//!
//! Key rule: the MachineSpec is the machine. Deployment targets
//! are merely places where that spec is realized.

use super::artifact_ref::*;

// ================================================================
// Machine specification
// ================================================================

/// Complete machine specification.
///
/// This is the root artifact. Everything a machine needs to exist
/// is referenced here by content address. Moving a MachineSpec to
/// a different store or deployment target does not change its
/// identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineSpec {
    /// Schema version.
    pub schema_version: String,
    /// Human-readable name.
    pub name: String,
    /// Content-derived machine ID (digest of the spec itself).
    /// Computed, not user-supplied.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine_id: String,

    /// Capability profile governing what this machine can do.
    pub capability_profile: CapabilityProfile,

    /// Kernel profile from the standard catalog (infrastructure, not identity).
    /// When present, declares what kind of kernel the machine needs.
    /// The actual kernel binary is resolved from the catalog or from kernel_ref.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_profile: Option<crate::kernel_gen::KernelProfileRef>,

    /// Kernel reference (bzImage).
    pub kernel_ref: ArtifactRef,
    /// Root filesystem / initrd reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rootfs_ref: Option<ArtifactRef>,
    /// Attached disk references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disk_refs: Vec<DiskAttachment>,
    /// Snapshot references (for resume).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshot_refs: Vec<SnapshotRef>,
    /// Installed tool package references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_refs: Vec<ToolRef>,

    /// Restore policy — how (and whether) this machine restores from a snapshot.
    /// None means cold boot. When present, restore is an admitted capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_policy: Option<RestorePolicy>,

    /// Network attachments — admitted network connectivity.
    /// Each attachment declares a reachability path with explicit authority.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_attachments: Vec<NetworkAttachment>,

    /// Network policy — what the machine can access.
    /// None means unrestricted (all allowed). When present, enforcement
    /// is at the PacketNet layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_policy: Option<NetworkPolicy>,

    /// Policy reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_ref: Option<ArtifactRef>,

    /// Deployment hints (non-binding suggestions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployment_hints: Vec<DeploymentHint>,
}

/// Machine capability profile.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CapabilityProfile {
    /// Trust mode (strict, trusted-local, permissive).
    pub trust_mode: String,
    /// Filesystem capabilities.
    pub filesystem: bool,
    /// Network capabilities.
    pub network: bool,
    /// Compute capabilities.
    pub compute: bool,
    /// Repository capabilities.
    pub repository: bool,
    /// Maximum memory in bytes.
    pub memory_bytes: u64,
    /// CPU count.
    #[serde(default = "default_one")]
    pub cpus: u32,
}

fn default_one() -> u32 { 1 }

/// A disk attached to the machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiskAttachment {
    /// Disk name (e.g., "rootdisk", "data").
    pub name: String,
    /// Artifact reference for the disk image.
    pub artifact: ArtifactRef,
    /// Mount mode.
    pub mode: DiskMode,
    /// Mount point in guest (if applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_point: Option<String>,
}

/// Disk mount mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskMode {
    ReadOnly,
    ReadWrite,
    CopyOnWrite,
}

/// A snapshot reference for machine resume.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SnapshotRef {
    /// Snapshot name/label.
    pub name: String,
    /// Artifact reference for the snapshot.
    pub artifact: ArtifactRef,
    /// Parent snapshot digest (for incremental chains).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_digest: Option<String>,
}

/// A tool package installed in the machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolRef {
    /// Tool name (e.g., "jq").
    pub name: String,
    /// Tool version.
    pub version: String,
    /// Artifact reference for the tool component.
    pub artifact: ArtifactRef,
}

/// Non-binding deployment hint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeploymentHint {
    pub key: String,
    pub value: String,
}

// ================================================================
// Restore policy — restore as an admitted capability
// ================================================================

/// How (and whether) a machine restores from a snapshot.
/// When absent from the spec, the machine cold-boots.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RestorePolicy {
    /// Restore strategy.
    pub mode: SpecRestoreMode,
    /// Snapshot to restore from (if mode requires it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_ref: Option<SnapshotRef>,
    /// How memory is hydrated during restore.
    #[serde(default)]
    pub hydration: HydrationPolicy,
}

/// Restore strategy at the spec level (what to do, not how much to trust).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpecRestoreMode {
    /// No restore — always cold boot.
    None,
    /// Restore from a point-in-time checkpoint.
    Checkpoint,
    /// Restore from a full memory/CPU/device snapshot.
    Snapshot,
    /// Replay a journal of operations on top of a base state.
    JournalReplay,
    /// Hydrate artifacts and replay to reach target state.
    HydrateAndReplay,
}

/// How memory is hydrated during snapshot restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HydrationPolicy {
    /// Load all memory before first instruction.
    Eager,
    /// Load activation set first, then immediate hot set.
    ActivationFirst,
    /// Tiered: T0 before first insn, T1 immediately, T2 during HLT.
    Tiered,
    /// Load only on demand (page fault driven).
    Lazy,
}

impl Default for HydrationPolicy {
    fn default() -> Self { Self::Tiered }
}

// ================================================================
// Network policy
// ================================================================

// ================================================================
// Network attachments — admitted network connectivity
// ================================================================

/// A network attachment — declared reachability with explicit authority.
///
/// The guest gets permitted network access. The VPN/tunnel/bridge is a
/// deployment/network realization detail, not guest-visible hardware.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkAttachment {
    /// Attachment name (e.g., "control-plane", "data-mesh").
    pub name: String,
    /// What kind of network backend realizes this attachment.
    pub backend: NetworkBackend,
    /// Interface name visible to the machine (e.g., "wg0", "tun0").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// IP addresses assigned to this attachment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// Authority: what this attachment may do.
    pub authority: NetworkAuthority,
}

/// Network backend — how the attachment is realized on the host.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum NetworkBackend {
    /// WireGuard VPN overlay.
    WireguardVpn {
        /// Peers in this VPN.
        peers: Vec<WireguardPeer>,
        /// Public key for this machine's VPN identity.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public_key: Option<String>,
        /// Reference to the private key (sealed secret, not embedded).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        private_key_ref: Option<SecretRef>,
    },
    /// Host-provided network (routing through host's network stack).
    HostNetwork,
    /// Direct packet-net attachment (TUN or TAP).
    PacketNet {
        /// TUN (L3 IP) or TAP (L2 Ethernet).
        mode: String,
    },
    /// WASI sockets only (no kernel NIC, component-level networking).
    WasiSockets,
}

/// A WireGuard peer in a VPN attachment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WireguardPeer {
    /// Human-readable peer name.
    pub name: String,
    /// Peer's static public key (base64-encoded).
    pub public_key: String,
    /// Endpoint address (host:port). None for peers that initiate to us.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// IP networks routed to this peer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_ips: Vec<String>,
    /// Optional preshared key reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preshared_key_ref: Option<SecretRef>,
    /// Persistent keepalive interval in seconds (0 = disabled).
    #[serde(default)]
    pub keepalive: u16,
}

/// Network authority — what operations this attachment admits.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NetworkAuthority {
    /// May establish outbound connections.
    #[serde(default)]
    pub may_connect: bool,
    /// May accept inbound connections.
    #[serde(default)]
    pub may_listen: bool,
    /// Routable destination CIDRs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_route: Vec<String>,
    /// Allowed DNS resolution.
    #[serde(default)]
    pub may_resolve_dns: bool,
}

/// Reference to a secret stored outside the spec.
/// The private key is NOT part of machine identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum SecretRef {
    /// Sealed secret — encrypted to a specific machine/target.
    SealedSecret {
        /// Ciphertext or reference identifier.
        ref_id: String,
        /// Policy constraints on when this secret may be unsealed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        policy: Option<String>,
    },
    /// Environment variable provided at deployment time.
    EnvVar {
        /// Environment variable name.
        name: String,
    },
    /// File path provided at deployment time.
    FilePath {
        /// Path to the secret file.
        path: String,
    },
}

impl SecretRef {
    /// Resolve the secret to its raw bytes at deployment time.
    ///
    /// - EnvVar: reads from environment
    /// - FilePath: reads from filesystem
    /// - SealedSecret: returns the ref_id (host must unseal externally)
    pub fn resolve(&self) -> Result<Vec<u8>, String> {
        match self {
            SecretRef::EnvVar { name } => {
                std::env::var(name)
                    .map(|v| v.into_bytes())
                    .map_err(|_| format!("env var '{}' not set", name))
            }
            SecretRef::FilePath { path } => {
                std::fs::read(path)
                    .map_err(|e| format!("cannot read secret file '{}': {}", path, e))
            }
            SecretRef::SealedSecret { ref_id, .. } => {
                // Sealed secrets require external unsealing by the host.
                // Return the ref_id as a placeholder — the host adapter
                // resolves this through its secret store.
                Err(format!("sealed secret '{}' requires host unsealing", ref_id))
            }
        }
    }
}

/// Network access policy — what destinations the machine can reach.
///
/// Declared in the MachineSpec and enforced at the PacketNet layer.
/// Policy is part of machine identity (included in the seal digest).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct NetworkPolicy {
    /// Allowed HTTP fetch domains (e.g., ["api.example.com", "*.cdn.net"]).
    /// Empty = no HTTP allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub http_fetch: Vec<String>,

    /// Allowed TCP connect targets (host:port or CIDR:port ranges).
    /// Empty = no TCP connect allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tcp_connect: Vec<String>,

    /// Allowed UDP destinations (host:port or CIDR:port ranges).
    /// Empty = no UDP allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub udp_send: Vec<String>,

    /// TUN mode policy: allowed destination CIDRs.
    /// Empty = no TUN access.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tun_cidrs: Vec<String>,

    /// Whether DNS resolution is allowed (UDP port 53).
    #[serde(default)]
    pub allow_dns: bool,

    /// Whether ICMP (ping) is allowed.
    #[serde(default)]
    pub allow_icmp: bool,
}

impl NetworkPolicy {
    /// Unrestricted policy — everything allowed.
    pub fn unrestricted() -> Self {
        Self {
            http_fetch: vec!["*".into()],
            tcp_connect: vec!["*:*".into()],
            udp_send: vec!["*:*".into()],
            tun_cidrs: vec!["0.0.0.0/0".into()],
            allow_dns: true,
            allow_icmp: true,
        }
    }

    /// Air-gapped policy — nothing allowed.
    pub fn air_gapped() -> Self {
        Self::default()
    }

    /// Check if a destination IP is allowed by a CIDR list.
    /// Simple prefix match for now — full CIDR parsing is a future enhancement.
    pub fn ip_allowed(&self, ip: [u8; 4], cidrs: &[String]) -> bool {
        if cidrs.is_empty() {
            return false;
        }
        for cidr in cidrs {
            if cidr == "*" || cidr == "0.0.0.0/0" {
                return true;
            }
            // Simple /24 match for common cases
            if let Some(prefix) = cidr.strip_suffix("/24") {
                if let Some(net) = parse_ipv4(prefix) {
                    if ip[0] == net[0] && ip[1] == net[1] && ip[2] == net[2] {
                        return true;
                    }
                }
            }
            // Exact IP match
            if let Some(exact) = parse_ipv4(cidr) {
                if ip == exact {
                    return true;
                }
            }
        }
        false
    }
}

impl NetworkAuthority {
    /// Build a PacketNet policy check from this attachment's authority.
    ///
    /// Enforces may_route CIDRs on transmitted packets.
    pub fn to_packet_check(&self) -> v86_devices::packet_net::PolicyCheck {
        let may_route = self.may_route.clone();
        let may_connect = self.may_connect;

        Box::new(move |data: &[u8], mode: v86_devices::packet_net::PacketMode| {
            use v86_devices::packet_net::{PacketMode, PacketNetError};
            if !may_connect {
                return Err(PacketNetError::PermissionDenied);
            }
            // Extract destination IP
            let dst_ip = match mode {
                PacketMode::Tun if data.len() >= 20 => {
                    [data[16], data[17], data[18], data[19]]
                }
                PacketMode::Tap if data.len() >= 34 => {
                    // Allow ARP
                    if data.len() >= 14 && u16::from_be_bytes([data[12], data[13]]) == 0x0806 {
                        return Ok(());
                    }
                    [data[30], data[31], data[32], data[33]]
                }
                _ => return Err(PacketNetError::PermissionDenied),
            };
            // Check against may_route CIDRs
            let policy = NetworkPolicy::default();
            if may_route.is_empty() || policy.ip_allowed(dst_ip, &may_route) {
                Ok(())
            } else {
                Err(PacketNetError::PermissionDenied)
            }
        })
    }
}

impl NetworkPolicy {
    /// Build a PacketNet policy check function from this policy.
    ///
    /// The returned closure checks destination IP of each transmitted
    /// packet against the policy's TUN CIDRs and ICMP/DNS flags.
    pub fn to_packet_check(&self) -> v86_devices::packet_net::PolicyCheck {
        let tun_cidrs = self.tun_cidrs.clone();
        let allow_icmp = self.allow_icmp;
        let allow_dns = self.allow_dns;
        let policy = self.clone();

        Box::new(move |data: &[u8], mode: v86_devices::packet_net::PacketMode| {
            use v86_devices::packet_net::{PacketMode, PacketNetError};
            match mode {
                PacketMode::Tun => {
                    // Extract destination IP from IPv4 header
                    if data.len() < 20 {
                        return Err(PacketNetError::PermissionDenied);
                    }
                    let dst_ip: [u8; 4] = [data[16], data[17], data[18], data[19]];
                    let protocol = data[9];

                    // Check ICMP (protocol 1)
                    if protocol == 1 && !allow_icmp {
                        return Err(PacketNetError::PermissionDenied);
                    }
                    // Check DNS (UDP port 53)
                    if protocol == 17 && data.len() >= 24 && allow_dns {
                        let dst_port = u16::from_be_bytes([data[22], data[23]]);
                        if dst_port == 53 {
                            return Ok(());
                        }
                    }
                    // Check against TUN CIDRs
                    if policy.ip_allowed(dst_ip, &tun_cidrs) {
                        Ok(())
                    } else {
                        Err(PacketNetError::PermissionDenied)
                    }
                }
                PacketMode::Tap => {
                    // TAP: extract IP from Ethernet frame (offset 14)
                    if data.len() < 34 {
                        return Err(PacketNetError::PermissionDenied);
                    }
                    let ethertype = u16::from_be_bytes([data[12], data[13]]);
                    if ethertype == 0x0806 {
                        return Ok(()); // Allow ARP
                    }
                    if ethertype != 0x0800 {
                        return Err(PacketNetError::PermissionDenied);
                    }
                    let dst_ip: [u8; 4] = [data[30], data[31], data[32], data[33]];
                    if policy.ip_allowed(dst_ip, &tun_cidrs) {
                        Ok(())
                    } else {
                        Err(PacketNetError::PermissionDenied)
                    }
                }
            }
        })
    }
}

fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    Some([
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
        parts[3].parse().ok()?,
    ])
}

// ================================================================
// W3: Per-machine VPN identity
// ================================================================

/// Generate a WireGuard VPN identity for a machine.
///
/// Returns (private_key_bytes, public_key_base64, attachment).
/// The private key is NOT stored in the spec — the caller must
/// persist it through a SecretRef.
pub fn generate_vpn_identity(
    attachment_name: &str,
    address: &str,
    peers: Vec<WireguardPeer>,
    allowed_routes: Vec<String>,
) -> (Vec<u8>, String, NetworkAttachment) {
    use wireguard_core::x25519_dalek::{StaticSecret, PublicKey};
    use rand_core::OsRng;

    let private = StaticSecret::random_from_rng(OsRng);
    let public = PublicKey::from(&private);

    let private_bytes = private.to_bytes().to_vec();
    let public_b64 = base64_encode(&public.to_bytes());

    let attachment = NetworkAttachment {
        name: attachment_name.into(),
        backend: NetworkBackend::WireguardVpn {
            peers,
            public_key: Some(public_b64.clone()),
            private_key_ref: None, // Caller must set this
        },
        interface: Some("wg0".into()),
        addresses: vec![address.into()],
        authority: NetworkAuthority {
            may_connect: true,
            may_listen: false,
            may_route: allowed_routes,
            may_resolve_dns: true,
        },
    };

    (private_bytes, public_b64, attachment)
}

fn base64_encode(data: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        result.push(CHARS[((triple >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            result.push(CHARS[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
        if chunk.len() > 2 {
            result.push(CHARS[(triple & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
    }
    result
}

// ================================================================
// Spec schema version
// ================================================================

pub const SPEC_SCHEMA_VERSION: &str = "1.0";

// ================================================================
// Validation
// ================================================================

impl MachineSpec {
    /// Validate the machine spec.
    pub fn validate(&self) -> SpecValidation {
        let mut errors = Vec::new();

        if self.schema_version != SPEC_SCHEMA_VERSION {
            errors.push(format!("unsupported schema_version: {}", self.schema_version));
        }
        if self.name.is_empty() {
            errors.push("name is required".into());
        }

        // Kernel is required
        let kv = self.kernel_ref.validate();
        if !kv.valid {
            for e in kv.errors {
                errors.push(format!("kernel_ref: {}", e));
            }
        }

        // Validate optional refs
        if let Some(ref rootfs) = self.rootfs_ref {
            let rv = rootfs.validate();
            if !rv.valid {
                for e in rv.errors {
                    errors.push(format!("rootfs_ref: {}", e));
                }
            }
        }
        for (i, disk) in self.disk_refs.iter().enumerate() {
            let dv = disk.artifact.validate();
            if !dv.valid {
                for e in dv.errors {
                    errors.push(format!("disk_refs[{}]: {}", i, e));
                }
            }
        }
        for (i, snap) in self.snapshot_refs.iter().enumerate() {
            let sv = snap.artifact.validate();
            if !sv.valid {
                for e in sv.errors {
                    errors.push(format!("snapshot_refs[{}]: {}", i, e));
                }
            }
        }
        for (i, tool) in self.tool_refs.iter().enumerate() {
            let tv = tool.artifact.validate();
            if !tv.valid {
                for e in tv.errors {
                    errors.push(format!("tool_refs[{}]: {}", i, e));
                }
            }
        }

        // W6: Validate network attachments
        for (i, att) in self.network_attachments.iter().enumerate() {
            if att.name.is_empty() {
                errors.push(format!("network_attachments[{}]: name is required", i));
            }
            match &att.backend {
                NetworkBackend::WireguardVpn { public_key, peers, .. } => {
                    if public_key.is_none() {
                        errors.push(format!(
                            "network_attachments[{}]: WireGuard attachment requires public_key",
                            i,
                        ));
                    }
                    if peers.is_empty() {
                        errors.push(format!(
                            "network_attachments[{}]: WireGuard attachment has no peers",
                            i,
                        ));
                    }
                    for (j, peer) in peers.iter().enumerate() {
                        if peer.public_key.is_empty() {
                            errors.push(format!(
                                "network_attachments[{}].peers[{}]: public_key is required",
                                i, j,
                            ));
                        }
                    }
                }
                _ => {}
            }
            if att.authority.may_route.is_empty() && att.authority.may_connect {
                // Warn: connectable but no routes — probably a mistake
                errors.push(format!(
                    "network_attachments[{}]: may_connect=true but may_route is empty",
                    i,
                ));
            }
        }

        SpecValidation {
            valid: errors.is_empty(),
            errors,
        }
    }

    /// Compute the machine ID (digest of the spec JSON).
    pub fn compute_id(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        format!("blake3:{}", blake3_hex(&json))
    }

    /// Set machine_id to the computed digest.
    pub fn seal(&mut self) {
        // Clear machine_id first so it doesn't affect the digest
        self.machine_id = String::new();
        self.machine_id = self.compute_id();
    }

    /// Verify that machine_id matches the spec content.
    pub fn verify_id(&self) -> bool {
        if self.machine_id.is_empty() {
            return false;
        }
        let mut check = self.clone();
        check.machine_id = String::new();
        let expected = check.compute_id();
        self.machine_id == expected
    }

    /// Collect all artifact digests referenced by this spec.
    pub fn all_digests(&self) -> Vec<&str> {
        let mut digests = vec![self.kernel_ref.digest.as_str()];
        if let Some(ref rootfs) = self.rootfs_ref {
            digests.push(&rootfs.digest);
        }
        for disk in &self.disk_refs {
            digests.push(&disk.artifact.digest);
        }
        for snap in &self.snapshot_refs {
            digests.push(&snap.artifact.digest);
        }
        for tool in &self.tool_refs {
            digests.push(&tool.artifact.digest);
        }
        if let Some(ref policy) = self.policy_ref {
            digests.push(&policy.digest);
        }
        digests
    }

    /// Total size of all referenced artifacts.
    pub fn total_size(&self) -> u64 {
        let mut total = self.kernel_ref.size;
        if let Some(ref rootfs) = self.rootfs_ref {
            total += rootfs.size;
        }
        for disk in &self.disk_refs {
            total += disk.artifact.size;
        }
        for snap in &self.snapshot_refs {
            total += snap.artifact.size;
        }
        for tool in &self.tool_refs {
            total += tool.artifact.size;
        }
        if let Some(ref policy) = self.policy_ref {
            total += policy.size;
        }
        total
    }

    /// Collect all artifact refs in the spec (for materialization).
    pub fn all_artifact_refs(&self) -> Vec<&ArtifactRef> {
        let mut refs = vec![&self.kernel_ref];
        if let Some(ref rootfs) = self.rootfs_ref {
            refs.push(rootfs);
        }
        for disk in &self.disk_refs {
            refs.push(&disk.artifact);
        }
        for snap in &self.snapshot_refs {
            refs.push(&snap.artifact);
        }
        for tool in &self.tool_refs {
            refs.push(&tool.artifact);
        }
        if let Some(ref policy) = self.policy_ref {
            refs.push(policy);
        }
        refs
    }

    /// Canonical JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("parse spec: {}", e))
    }
}

#[derive(Debug, Clone)]
pub struct SpecValidation {
    pub valid: bool,
    pub errors: Vec<String>,
}

// ================================================================
// Digest helper (FNV-1a for now, blake3 for production)
// ================================================================

fn blake3_hex(content: &str) -> String {
    // Use actual blake3 if available, FNV-1a placeholder for schema tests
    let mut h: u64 = 0xcbf29ce484222325;
    for b in content.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

// ================================================================
// Builder helpers
// ================================================================

/// Build a minimal MachineSpec for testing.
pub fn minimal_spec(name: &str, kernel_digest: &str) -> MachineSpec {
    MachineSpec {
        schema_version: SPEC_SCHEMA_VERSION.into(),
        name: name.into(),
        machine_id: String::new(),
        capability_profile: CapabilityProfile {
            trust_mode: "strict".into(),
            filesystem: true,
            network: false,
            compute: false,
            repository: false,
            memory_bytes: 64 * 1024 * 1024,
            cpus: 1,
        },
        kernel_profile: None,
        kernel_ref: artifact_ref(kernel_digest, 4_000_000, MEDIA_BZIMAGE),
        rootfs_ref: None,
        disk_refs: Vec::new(),
        snapshot_refs: Vec::new(),
        tool_refs: Vec::new(),
        restore_policy: None,
        network_attachments: Vec::new(),
        network_policy: None,
        policy_ref: None,
        deployment_hints: Vec::new(),
    }
}

/// Build a developer MachineSpec with tools and network.
pub fn developer_spec(name: &str) -> MachineSpec {
    let kernel_digest = "blake3:0000111122223333444455556666777788889999aaaabbbbccccddddeeeeffff";
    let mut spec = minimal_spec(name, kernel_digest);

    spec.capability_profile.network = true;
    spec.capability_profile.compute = true;
    spec.capability_profile.repository = true;
    spec.capability_profile.memory_bytes = 256 * 1024 * 1024;

    spec.rootfs_ref = Some(artifact_ref(
        "blake3:aaaa0000bbbb1111cccc2222dddd3333eeee4444ffff5555aaaa6666bbbb7777",
        16_000_000,
        MEDIA_INITRD,
    ));

    spec.disk_refs.push(DiskAttachment {
        name: "workspace".into(),
        artifact: artifact_ref(
            "blake3:1111aaaa2222bbbb3333cccc4444dddd5555eeee6666ffff7777000088889999",
            512_000_000,
            MEDIA_DISK_RAW,
        ),
        mode: DiskMode::ReadWrite,
        mount_point: Some("/workspace".into()),
    });

    spec.tool_refs.push(ToolRef {
        name: "jq".into(),
        version: "1.7.1".into(),
        artifact: artifact_ref(
            "blake3:aa110000bb221111aa332222bb443333aa554444bb665555aa776666bb887777",
            134_000,
            MEDIA_TOOL_PACKAGE,
        ),
    });

    spec.tool_refs.push(ToolRef {
        name: "coreutils".into(),
        version: "9.5.0".into(),
        artifact: artifact_ref(
            "blake3:cc000000dd001111ee002222ff003333aa004444bb005555cc006666dd007777",
            500_000,
            MEDIA_TOOL_PACKAGE,
        ),
    });

    spec.deployment_hints.push(DeploymentHint {
        key: "preferred_target".into(),
        value: "local".into(),
    });

    spec
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_spec_valid() {
        let spec = minimal_spec("test-machine",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        let v = spec.validate();
        assert!(v.valid, "errors: {:?}", v.errors);
    }

    #[test]
    fn developer_spec_valid() {
        let spec = developer_spec("dev-machine");
        let v = spec.validate();
        assert!(v.valid, "errors: {:?}", v.errors);
    }

    #[test]
    fn empty_name_rejected() {
        let mut spec = minimal_spec("",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        assert!(!spec.validate().valid);
    }

    #[test]
    fn bad_kernel_ref_rejected() {
        let spec = minimal_spec("test", "bad-digest");
        assert!(!spec.validate().valid);
    }

    #[test]
    fn seal_and_verify() {
        let mut spec = developer_spec("sealed-machine");
        spec.seal();

        assert!(!spec.machine_id.is_empty());
        assert!(spec.machine_id.starts_with("blake3:"));
        assert!(spec.verify_id());
    }

    #[test]
    fn modified_spec_fails_verify() {
        let mut spec = developer_spec("tamper-test");
        spec.seal();
        assert!(spec.verify_id());

        // Tamper with the spec
        spec.name = "tampered".into();
        assert!(!spec.verify_id());
    }

    #[test]
    fn unsealed_spec_fails_verify() {
        let spec = developer_spec("unsealed");
        assert!(!spec.verify_id());
    }

    #[test]
    fn all_digests_collected() {
        let spec = developer_spec("digest-test");
        let digests = spec.all_digests();

        // kernel + rootfs + 1 disk + 2 tools = 5
        assert_eq!(digests.len(), 5);
        assert!(digests.contains(&spec.kernel_ref.digest.as_str()));
    }

    #[test]
    fn total_size_computed() {
        let spec = developer_spec("size-test");
        let total = spec.total_size();

        // kernel (4M) + rootfs (16M) + disk (512M) + jq (134K) + coreutils (500K)
        assert!(total > 500_000_000);
    }

    #[test]
    fn seal_is_deterministic() {
        let mut s1 = developer_spec("det-test");
        let mut s2 = developer_spec("det-test");
        s1.seal();
        s2.seal();
        assert_eq!(s1.machine_id, s2.machine_id);
    }

    #[test]
    fn different_specs_different_ids() {
        let mut s1 = minimal_spec("machine-a",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        let mut s2 = minimal_spec("machine-b",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        s1.seal();
        s2.seal();
        assert_ne!(s1.machine_id, s2.machine_id);
    }

    #[test]
    fn json_roundtrip() {
        let mut spec = developer_spec("roundtrip");
        spec.seal();
        let json = spec.to_json();
        let parsed = MachineSpec::from_json(&json).unwrap();
        assert_eq!(parsed.name, "roundtrip");
        assert_eq!(parsed.machine_id, spec.machine_id);
        assert_eq!(parsed.tool_refs.len(), 2);
        assert_eq!(parsed.disk_refs.len(), 1);
    }

    #[test]
    fn json_deterministic() {
        let j1 = developer_spec("det").to_json();
        let j2 = developer_spec("det").to_json();
        assert_eq!(j1, j2);
    }

    #[test]
    fn network_policy_unrestricted() {
        let p = NetworkPolicy::unrestricted();
        assert!(p.allow_dns);
        assert!(p.allow_icmp);
        assert!(p.ip_allowed([10, 0, 0, 1], &p.tun_cidrs));
    }

    #[test]
    fn network_policy_air_gapped() {
        let p = NetworkPolicy::air_gapped();
        assert!(!p.allow_dns);
        assert!(!p.allow_icmp);
        assert!(p.http_fetch.is_empty());
        assert!(!p.ip_allowed([10, 0, 0, 1], &p.tun_cidrs));
    }

    #[test]
    fn network_policy_cidr_match() {
        let p = NetworkPolicy::default();
        let cidrs = vec!["10.0.0.0/24".into(), "192.168.1.42".into()];
        assert!(p.ip_allowed([10, 0, 0, 5], &cidrs));
        assert!(p.ip_allowed([10, 0, 0, 255], &cidrs));
        assert!(!p.ip_allowed([10, 0, 1, 1], &cidrs));
        assert!(p.ip_allowed([192, 168, 1, 42], &cidrs));
        assert!(!p.ip_allowed([192, 168, 1, 43], &cidrs));
    }

    #[test]
    fn network_policy_serializable() {
        let p = NetworkPolicy::unrestricted();
        let json = serde_json::to_string(&p).unwrap();
        let parsed: NetworkPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.allow_dns, true);
        assert_eq!(parsed.http_fetch, vec!["*"]);
    }

    #[test]
    fn spec_with_network_policy_seals() {
        let mut spec = minimal_spec("policy-test", "blake3:abc123");
        spec.network_policy = Some(NetworkPolicy::unrestricted());
        spec.seal();
        assert!(spec.verify_id());

        // Changing policy changes the seal
        let id_with_policy = spec.machine_id.clone();
        spec.network_policy = Some(NetworkPolicy::air_gapped());
        spec.seal();
        assert_ne!(spec.machine_id, id_with_policy);
    }

    #[test]
    fn wireguard_attachment_serializable() {
        let attachment = NetworkAttachment {
            name: "control-plane".into(),
            backend: NetworkBackend::WireguardVpn {
                peers: vec![WireguardPeer {
                    name: "coordinator".into(),
                    public_key: "dGVzdC1wdWJsaWMta2V5".into(),
                    endpoint: Some("vpn.example.com:51820".into()),
                    allowed_ips: vec!["10.88.0.0/24".into()],
                    preshared_key_ref: None,
                    keepalive: 25,
                }],
                public_key: Some("bXktcHVibGljLWtleQ==".into()),
                private_key_ref: Some(SecretRef::EnvVar {
                    name: "WG_PRIVATE_KEY".into(),
                }),
            },
            interface: Some("wg0".into()),
            addresses: vec!["10.88.0.12/32".into()],
            authority: NetworkAuthority {
                may_connect: true,
                may_listen: false,
                may_route: vec!["10.88.0.0/24".into()],
                may_resolve_dns: true,
            },
        };

        let json = serde_json::to_string_pretty(&attachment).unwrap();
        let parsed: NetworkAttachment = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "control-plane");
        assert!(json.contains("wireguard-vpn"));
        assert!(json.contains("coordinator"));
    }

    #[test]
    fn vpn_identity_generation() {
        let (private_key, public_b64, attachment) = generate_vpn_identity(
            "test-vpn",
            "10.88.0.42/32",
            vec![WireguardPeer {
                name: "coordinator".into(),
                public_key: "dGVzdC1wdWJsaWMta2V5".into(),
                endpoint: Some("vpn.example.com:51820".into()),
                allowed_ips: vec!["10.88.0.0/24".into()],
                preshared_key_ref: None,
                keepalive: 25,
            }],
            vec!["10.88.0.0/24".into()],
        );

        // Private key is 32 bytes
        assert_eq!(private_key.len(), 32);
        // Public key is base64-encoded (44 chars for 32 bytes)
        assert_eq!(public_b64.len(), 44);
        // Attachment has the public key
        match &attachment.backend {
            NetworkBackend::WireguardVpn { public_key, .. } => {
                assert_eq!(public_key.as_deref(), Some(public_b64.as_str()));
            }
            _ => panic!("expected WireguardVpn backend"),
        }
        // Private key is NOT in the attachment
        let json = serde_json::to_string(&attachment).unwrap();
        assert!(!json.contains(&hex::encode(&private_key)));
        // Address is set
        assert_eq!(attachment.addresses, vec!["10.88.0.42/32"]);
    }

    #[test]
    fn authority_policy_enforcement() {
        use v86_devices::packet_net::PacketMode;

        let authority = NetworkAuthority {
            may_connect: true,
            may_listen: false,
            may_route: vec!["10.88.0.0/24".into()],
            may_resolve_dns: false,
        };
        let check = authority.to_packet_check();

        // Allowed destination (10.88.0.1)
        let mut pkt = [0u8; 20];
        pkt[0] = 0x45;
        pkt[16..20].copy_from_slice(&[10, 88, 0, 1]);
        assert!(check(&pkt, PacketMode::Tun).is_ok());

        // Denied destination (10.99.0.1)
        pkt[16..20].copy_from_slice(&[10, 99, 0, 1]);
        assert!(check(&pkt, PacketMode::Tun).is_err());
    }

    #[test]
    fn wireguard_attachment_validation() {
        let mut spec = minimal_spec("wg-valid", "blake3:abc123");
        spec.network_attachments.push(NetworkAttachment {
            name: "vpn".into(),
            backend: NetworkBackend::WireguardVpn {
                peers: vec![WireguardPeer {
                    name: "peer1".into(),
                    public_key: "abc123".into(),
                    endpoint: None,
                    allowed_ips: vec!["10.0.0.0/24".into()],
                    preshared_key_ref: None,
                    keepalive: 0,
                }],
                public_key: Some("mypubkey".into()),
                private_key_ref: None,
            },
            interface: None,
            addresses: vec!["10.0.0.1/32".into()],
            authority: NetworkAuthority {
                may_connect: true,
                may_listen: false,
                may_route: vec!["10.0.0.0/24".into()],
                may_resolve_dns: false,
            },
        });
        let v = spec.validate();
        assert!(v.valid, "valid WG attachment: {:?}", v.errors);
    }

    #[test]
    fn wireguard_attachment_rejects_missing_pubkey() {
        let mut spec = minimal_spec("wg-invalid", "blake3:abc123");
        spec.network_attachments.push(NetworkAttachment {
            name: "vpn".into(),
            backend: NetworkBackend::WireguardVpn {
                peers: vec![],
                public_key: None,
                private_key_ref: None,
            },
            interface: None,
            addresses: vec![],
            authority: NetworkAuthority {
                may_connect: false,
                may_listen: false,
                may_route: vec![],
                may_resolve_dns: false,
            },
        });
        let v = spec.validate();
        assert!(!v.valid);
        assert!(v.errors.iter().any(|e| e.contains("public_key")));
        assert!(v.errors.iter().any(|e| e.contains("no peers")));
    }

    #[test]
    fn authority_denies_when_not_connectable() {
        use v86_devices::packet_net::PacketMode;

        let authority = NetworkAuthority {
            may_connect: false,
            may_listen: false,
            may_route: vec!["0.0.0.0/0".into()],
            may_resolve_dns: false,
        };
        let check = authority.to_packet_check();

        let mut pkt = [0u8; 20];
        pkt[0] = 0x45;
        pkt[16..20].copy_from_slice(&[10, 0, 0, 1]);
        assert!(check(&pkt, PacketMode::Tun).is_err(), "may_connect=false blocks all");
    }

    #[test]
    fn vpn_identity_unique_per_call() {
        let (k1, pub1, _) = generate_vpn_identity("a", "10.0.0.1/32", vec![], vec![]);
        let (k2, pub2, _) = generate_vpn_identity("b", "10.0.0.2/32", vec![], vec![]);
        assert_ne!(k1, k2, "different calls produce different keys");
        assert_ne!(pub1, pub2);
    }

    #[test]
    fn attachment_in_spec_affects_seal() {
        let mut spec = minimal_spec("attach-test", "blake3:abc123");
        spec.seal();
        let id_without = spec.machine_id.clone();

        spec.network_attachments.push(NetworkAttachment {
            name: "vpn".into(),
            backend: NetworkBackend::WasiSockets,
            interface: None,
            addresses: Vec::new(),
            authority: NetworkAuthority {
                may_connect: true,
                may_listen: false,
                may_route: Vec::new(),
                may_resolve_dns: false,
            },
        });
        spec.seal();
        assert_ne!(spec.machine_id, id_without, "attachment changes seal");
    }
}
