//! S3 — Unified attachment and binding model.
//!
//! An attachment is the universal primitive for connecting external
//! resources to a machine. Disk, NIC, and future resource classes
//! (external compute, filesystem mounts) all use the same model:
//!
//!   Attachment = resource_id + binding_spec + resolution_policy
//!
//! Resolution phases:
//!   1. Snapshot time: capture resource references
//!   2. Restore planning: resolve all bindings BEFORE execution
//!   3. Activation: attach devices with resolved bindings
//!
//! Binding states:
//!   Unbound → Resolving → Bound | Failed | Degraded

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Resource class
// ----------------------------------------------------------------

/// What kind of external resource this attachment refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceClass {
    /// Durable block storage (S1).
    BlockStorage,
    /// Network interface (S2).
    Network,
    /// External compute (future).
    Compute,
}

impl ResourceClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::BlockStorage => "block-storage",
            Self::Network => "network",
            Self::Compute => "compute",
        }
    }

    /// Whether this class represents durable state.
    pub fn is_durable(&self) -> bool {
        matches!(self, Self::BlockStorage)
    }

    /// Whether this class represents a live interaction surface.
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Network | Self::Compute)
    }
}

// ----------------------------------------------------------------
// Resolution policy
// ----------------------------------------------------------------

/// What to do when a binding cannot be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionPolicy {
    /// Must resolve or execution is refused.
    Required,
    /// Try to resolve; degrade gracefully if unavailable.
    Optional,
    /// Try to resolve; warn but continue regardless.
    BestEffort,
}

impl ResolutionPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::BestEffort => "best-effort",
        }
    }
}

// ----------------------------------------------------------------
// Binding spec
// ----------------------------------------------------------------

/// How to bind a resource — backend-specific parameters.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BindingSpec {
    /// Block storage: path to backing file, attach mode.
    BlockStorage {
        backing_path: String,
        mode: String,  // "rw", "ro", "cow"
    },
    /// Network: backend type + parameters.
    Network {
        backend: String,  // "off", "loopback", "responder", "gateway"
        bridge_ip: String,
    },
    /// External compute (future).
    Compute {
        endpoint: String,
        component: String,
    },
}

impl BindingSpec {
    pub fn class(&self) -> ResourceClass {
        match self {
            Self::BlockStorage { .. } => ResourceClass::BlockStorage,
            Self::Network { .. } => ResourceClass::Network,
            Self::Compute { .. } => ResourceClass::Compute,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::BlockStorage { backing_path, mode } =>
                format!("block:{} ({})", backing_path, mode),
            Self::Network { backend, bridge_ip } =>
                format!("net:{} ({})", backend, bridge_ip),
            Self::Compute { endpoint, component } =>
                format!("compute:{}:{}", endpoint, component),
        }
    }
}

// ----------------------------------------------------------------
// Binding state
// ----------------------------------------------------------------

/// Current resolution state of an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingState {
    /// Not yet resolved.
    Unbound,
    /// Resolution in progress.
    Resolving,
    /// Successfully bound to a resource.
    Bound,
    /// Resolution failed — resource unavailable.
    Failed,
    /// Partially resolved — operating in degraded mode.
    Degraded,
}

impl BindingState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unbound => "unbound",
            Self::Resolving => "resolving",
            Self::Bound => "bound",
            Self::Failed => "failed",
            Self::Degraded => "degraded",
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Bound | Self::Degraded)
    }
}

// ----------------------------------------------------------------
// Attachment
// ----------------------------------------------------------------

/// A single external resource attachment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    /// Stable resource identifier (disk-xxx, nic-xxx, etc.).
    pub resource_id: String,
    /// Human-friendly name.
    pub name: String,
    /// Resource class.
    pub class: ResourceClass,
    /// How to bind this resource.
    pub binding: BindingSpec,
    /// What to do on resolution failure.
    pub policy: ResolutionPolicy,
    /// Current binding state.
    pub state: BindingState,
    /// Guest-visible device hint ("sda", "eth0", etc.).
    pub guest_device: String,
    /// Resolution error detail (if Failed or Degraded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Attachment {
    pub fn report(&self) {
        eprintln!(
            "  {} [{}] {} policy={} state={} → {}",
            self.resource_id, self.name,
            self.class.name(), self.policy.name(), self.state.name(),
            self.binding.summary(),
        );
        if let Some(ref e) = self.error {
            eprintln!("    error: {}", e);
        }
    }
}

// ----------------------------------------------------------------
// AttachmentManifest — the set for a machine/snapshot
// ----------------------------------------------------------------

/// All attachments for a machine state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttachmentManifest {
    pub attachments: Vec<Attachment>,
}

impl AttachmentManifest {
    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty()
    }

    pub fn by_class(&self, class: ResourceClass) -> Vec<&Attachment> {
        self.attachments.iter().filter(|a| a.class == class).collect()
    }

    pub fn report(&self) {
        if self.attachments.is_empty() {
            eprintln!("v86 attachments: (none)");
            return;
        }
        eprintln!("v86 attachments: {} total", self.attachments.len());
        for a in &self.attachments {
            a.report();
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Resolver
// ----------------------------------------------------------------

/// Resolve all attachments: check that bindings can be satisfied.
/// Returns the manifest with updated binding states.
pub fn resolve_attachments(manifest: &mut AttachmentManifest) -> ResolveResult {
    let mut result = ResolveResult {
        total: manifest.attachments.len() as u32,
        bound: 0,
        degraded: 0,
        failed: 0,
        blocked: false,
    };

    for attachment in &mut manifest.attachments {
        attachment.state = BindingState::Resolving;

        let resolved = match &attachment.binding {
            BindingSpec::BlockStorage { backing_path, .. } => {
                if backing_path.is_empty() {
                    Err("no backing path specified".into())
                } else if std::path::Path::new(backing_path).exists() {
                    Ok(())
                } else {
                    Err(format!("backing file not found: {}", backing_path))
                }
            }
            BindingSpec::Network { backend, .. } => {
                // Network backends are always resolvable (off = valid).
                if backend == "gateway" {
                    // Gateway needs wasi:sockets — check env hint.
                    Ok(()) // Optimistic; runtime will degrade if unavailable.
                } else {
                    Ok(())
                }
            }
            BindingSpec::Compute { endpoint, .. } => {
                if endpoint.is_empty() {
                    Err("no compute endpoint specified".into())
                } else {
                    Ok(()) // Optimistic; actual connection deferred.
                }
            }
        };

        match resolved {
            Ok(()) => {
                attachment.state = BindingState::Bound;
                attachment.error = None;
                result.bound += 1;
            }
            Err(reason) => {
                match attachment.policy {
                    ResolutionPolicy::Required => {
                        attachment.state = BindingState::Failed;
                        attachment.error = Some(reason);
                        result.failed += 1;
                        result.blocked = true;
                    }
                    ResolutionPolicy::Optional => {
                        attachment.state = BindingState::Degraded;
                        attachment.error = Some(reason);
                        result.degraded += 1;
                    }
                    ResolutionPolicy::BestEffort => {
                        attachment.state = BindingState::Degraded;
                        attachment.error = Some(reason);
                        result.degraded += 1;
                    }
                }
            }
        }
    }

    result
}

/// Summary of a resolution pass.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ResolveResult {
    pub total: u32,
    pub bound: u32,
    pub degraded: u32,
    pub failed: u32,
    /// True if any required attachment failed — execution blocked.
    pub blocked: bool,
}

impl ResolveResult {
    pub fn report(&self) {
        eprintln!(
            "v86 resolve: {}/{} bound, {} degraded, {} failed{}",
            self.bound, self.total, self.degraded, self.failed,
            if self.blocked { " — BLOCKED" } else { "" },
        );
    }
}

// ----------------------------------------------------------------
// Conversion helpers — from S1/S2 types
// ----------------------------------------------------------------

/// Create an attachment from a DiskManifest.
pub fn from_disk(disk: &crate::disk::DiskManifest, policy: ResolutionPolicy) -> Attachment {
    Attachment {
        resource_id: disk.id.clone(),
        name: disk.name.clone(),
        class: ResourceClass::BlockStorage,
        binding: BindingSpec::BlockStorage {
            backing_path: disk.backing_path.clone(),
            mode: disk.mode.name().into(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: "sda".into(),
        error: None,
    }
}

/// Create an attachment from a NicManifest.
pub fn from_nic(nic: &crate::nic::NicManifest, policy: ResolutionPolicy) -> Attachment {
    Attachment {
        resource_id: nic.id.clone(),
        name: nic.name.clone(),
        class: ResourceClass::Network,
        binding: BindingSpec::Network {
            backend: nic.backend.name().into(),
            bridge_ip: nic.bridge_ip.clone(),
        },
        policy,
        state: BindingState::Unbound,
        guest_device: "eth0".into(),
        error: None,
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_class_properties() {
        assert!(ResourceClass::BlockStorage.is_durable());
        assert!(!ResourceClass::BlockStorage.is_live());
        assert!(!ResourceClass::Network.is_durable());
        assert!(ResourceClass::Network.is_live());
    }

    #[test]
    fn attachment_roundtrip() {
        let a = Attachment {
            resource_id: "disk-abc".into(),
            name: "data".into(),
            class: ResourceClass::BlockStorage,
            binding: BindingSpec::BlockStorage {
                backing_path: "/tmp/data.img".into(),
                mode: "rw".into(),
            },
            policy: ResolutionPolicy::Required,
            state: BindingState::Unbound,
            guest_device: "sda".into(),
            error: None,
        };
        let json = serde_json::to_string(&a).unwrap();
        let parsed: Attachment = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.resource_id, "disk-abc");
        assert_eq!(parsed.class, ResourceClass::BlockStorage);
    }

    #[test]
    fn resolve_required_missing_blocks() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-missing".into(),
                name: "data".into(),
                class: ResourceClass::BlockStorage,
                binding: BindingSpec::BlockStorage {
                    backing_path: "/nonexistent/path.img".into(),
                    mode: "rw".into(),
                },
                policy: ResolutionPolicy::Required,
                state: BindingState::Unbound,
                guest_device: "sda".into(),
                error: None,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(result.blocked);
        assert_eq!(result.failed, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Failed);
    }

    #[test]
    fn resolve_optional_missing_degrades() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "disk-opt".into(),
                name: "cache".into(),
                class: ResourceClass::BlockStorage,
                binding: BindingSpec::BlockStorage {
                    backing_path: "/nonexistent/cache.img".into(),
                    mode: "cow".into(),
                },
                policy: ResolutionPolicy::Optional,
                state: BindingState::Unbound,
                guest_device: "sdb".into(),
                error: None,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(!result.blocked);
        assert_eq!(result.degraded, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Degraded);
    }

    #[test]
    fn resolve_network_always_binds() {
        let mut manifest = AttachmentManifest {
            attachments: vec![Attachment {
                resource_id: "nic-eth0".into(),
                name: "eth0".into(),
                class: ResourceClass::Network,
                binding: BindingSpec::Network {
                    backend: "responder".into(),
                    bridge_ip: "10.0.0.1".into(),
                },
                policy: ResolutionPolicy::Optional,
                state: BindingState::Unbound,
                guest_device: "eth0".into(),
                error: None,
            }],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(!result.blocked);
        assert_eq!(result.bound, 1);
        assert_eq!(manifest.attachments[0].state, BindingState::Bound);
    }

    #[test]
    fn resolve_mixed_blocks_on_required_failure() {
        let tmp = std::env::temp_dir().join("v86-test-resolve.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut manifest = AttachmentManifest {
            attachments: vec![
                Attachment {
                    resource_id: "disk-ok".into(),
                    name: "data".into(),
                    class: ResourceClass::BlockStorage,
                    binding: BindingSpec::BlockStorage {
                        backing_path: tmp.to_string_lossy().into(),
                        mode: "rw".into(),
                    },
                    policy: ResolutionPolicy::Required,
                    state: BindingState::Unbound,
                    guest_device: "sda".into(),
                    error: None,
                },
                Attachment {
                    resource_id: "nic-ok".into(),
                    name: "eth0".into(),
                    class: ResourceClass::Network,
                    binding: BindingSpec::Network {
                        backend: "loopback".into(),
                        bridge_ip: String::new(),
                    },
                    policy: ResolutionPolicy::Optional,
                    state: BindingState::Unbound,
                    guest_device: "eth0".into(),
                    error: None,
                },
                Attachment {
                    resource_id: "disk-bad".into(),
                    name: "missing".into(),
                    class: ResourceClass::BlockStorage,
                    binding: BindingSpec::BlockStorage {
                        backing_path: "/no/such/file.img".into(),
                        mode: "rw".into(),
                    },
                    policy: ResolutionPolicy::Required,
                    state: BindingState::Unbound,
                    guest_device: "sdb".into(),
                    error: None,
                },
            ],
        };
        let result = resolve_attachments(&mut manifest);
        assert!(result.blocked);
        assert_eq!(result.bound, 2);  // disk-ok + nic-ok
        assert_eq!(result.failed, 1); // disk-bad
        assert_eq!(manifest.attachments[0].state, BindingState::Bound);
        assert_eq!(manifest.attachments[1].state, BindingState::Bound);
        assert_eq!(manifest.attachments[2].state, BindingState::Failed);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn from_disk_creates_attachment() {
        let disk = crate::disk::DiskManifest {
            id: "disk-test".into(),
            name: "data".into(),
            backing_path: "/tmp/data.img".into(),
            size_bytes: 4 << 20,
            bus: crate::disk::BusType::Ide,
            mode: crate::disk::DiskMode::ReadWrite,
            lifecycle: crate::disk::DiskLifecycle::External,
            content_digest: None,
            created_at: String::new(),
            metadata: BTreeMap::new(),
        };
        let a = from_disk(&disk, ResolutionPolicy::Required);
        assert_eq!(a.class, ResourceClass::BlockStorage);
        assert_eq!(a.policy, ResolutionPolicy::Required);
    }

    #[test]
    fn from_nic_creates_attachment() {
        let nic = crate::nic::default_ne2k();
        let a = from_nic(&nic, ResolutionPolicy::Optional);
        assert_eq!(a.class, ResourceClass::Network);
        assert_eq!(a.policy, ResolutionPolicy::Optional);
    }
}
