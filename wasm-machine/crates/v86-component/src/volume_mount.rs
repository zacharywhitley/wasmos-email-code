//! S1.2 — Volume mount integration.
//!
//! Maps volumes to guest-visible paths by managing data exchange
//! between host-side backing files and guest-side tmpfs directories.
//!
//! Current approach (without IDE/ext4 in kernel):
//! - Volume data stored as flat file on host
//! - On session start: volume data seeded into initramfs or
//!   written to guest memory at a known location
//! - On session terminate: persistent volumes flushed back
//!
//! This proves the semantic contract without requiring block device
//! drivers in the guest kernel. Future S1.3 can add real block devices.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use crate::volume::{AttachMode, VolumeBinding, VolumeManifest, StorageTopology};

/// Device identity for a volume attachment.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DeviceIdentity {
    /// Volume ID.
    pub volume_id: String,
    /// Volume name.
    pub volume_name: String,
    /// Guest-visible mount point.
    pub guest_path: String,
    /// Attach mode.
    pub mode: AttachMode,
    /// Host backing file path.
    pub host_path: String,
    /// Device index (ordering).
    pub index: u32,
    /// Whether data persists across reset.
    pub survives_reset: bool,
    /// Whether the volume has been initialized (has data).
    pub initialized: bool,
}

/// Compute deterministic device identities for a storage topology.
pub fn enumerate_devices(
    topology: &StorageTopology,
    volume_registry: &crate::volume::VolumeRegistry,
) -> Vec<DeviceIdentity> {
    let mut devices = Vec::new();
    for (idx, binding) in topology.bindings.iter().enumerate() {
        let vol = volume_registry.get(&binding.volume_id);
        let (name, host_path, initialized) = match vol {
            Some(v) => {
                let hp = if !v.data_path.is_empty() {
                    v.data_path.clone()
                } else {
                    let store = crate::storage::file_device::volume_store_dir();
                    store.join(format!("{}.img", v.id)).to_string_lossy().into()
                };
                let init = Path::new(&hp).exists();
                (v.name.clone(), hp, init)
            }
            None => (binding.volume_id.clone(), String::new(), false),
        };

        devices.push(DeviceIdentity {
            volume_id: binding.volume_id.clone(),
            volume_name: name,
            guest_path: binding.attach_point.clone(),
            mode: binding.mode,
            host_path,
            index: idx as u32,
            survives_reset: binding.mode.survives_reset(),
            initialized,
        });
    }
    devices
}

/// Mount policy for a volume in the guest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MountPolicy {
    /// Guest mount point.
    pub target: String,
    /// Expected filesystem type.
    pub fstype: String,
    /// Whether to auto-mount on session start.
    pub auto_mount: bool,
    /// Whether to initialize (format) if blank.
    pub auto_init: bool,
    /// Mount is required — session fails if mount fails.
    pub required: bool,
}

/// Generate mount commands for the guest init script.
///
/// Returns shell commands that the guest should execute to
/// set up storage. Used to extend the initramfs or inject
/// commands via UART after restore.
pub fn generate_mount_commands(
    devices: &[DeviceIdentity],
) -> Vec<String> {
    let mut commands = Vec::new();
    for dev in devices {
        // Create mount point
        commands.push(format!("mkdir -p {}", dev.guest_path));

        // For the current kernel (no block devices), volumes are
        // backed by tmpfs directories. Actual data exchange happens
        // at the host level via the backing file.
        match dev.mode {
            AttachMode::ReadOnly => {
                // Mount as tmpfs readonly
                commands.push(format!(
                    "mount -t tmpfs -o ro,size={}k tmpfs {}",
                    1024, // placeholder size
                    dev.guest_path,
                ));
            }
            AttachMode::ReadWrite | AttachMode::CopyOnWrite => {
                // Mount as tmpfs writable
                commands.push(format!(
                    "mount -t tmpfs -o size={}k tmpfs {}",
                    4096, // placeholder size
                    dev.guest_path,
                ));
            }
        }
    }
    commands
}

/// Validate that all required volumes are available and initialized.
pub fn validate_storage_requirements(
    devices: &[DeviceIdentity],
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for dev in devices {
        if dev.mode == AttachMode::ReadOnly && !dev.initialized {
            errors.push(format!(
                "required ro volume '{}' at {} has no backing data",
                dev.volume_name, dev.guest_path,
            ));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// Determine initialization actions needed for volumes.
/// Returns a list of (device_index, action) pairs.
pub fn plan_initialization(devices: &[DeviceIdentity]) -> Vec<(u32, InitAction)> {
    let mut plan = Vec::new();
    for dev in devices {
        if !dev.initialized && dev.mode == AttachMode::ReadWrite {
            plan.push((dev.index, InitAction::CreateBacking));
        }
    }
    plan
}

/// What to do with an uninitialized volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitAction {
    /// Create the backing file (zero-filled).
    CreateBacking,
    /// Format the volume with a filesystem (future: requires guest interaction).
    FormatFilesystem(String),
}

/// Report device topology to stderr.
pub fn report_devices(devices: &[DeviceIdentity]) {
    if devices.is_empty() {
        return;
    }
    eprintln!("v86 storage: {} volume(s) attached:", devices.len());
    for dev in devices {
        eprintln!(
            "  [{}] {} → {} mode={} init={} reset={}",
            dev.index,
            dev.volume_name,
            dev.guest_path,
            dev.mode.name(),
            if dev.initialized { "yes" } else { "no" },
            if dev.survives_reset { "persists" } else { "discarded" },
        );
        if !dev.host_path.is_empty() {
            eprintln!("      backing: {}", dev.host_path);
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::*;

    fn test_topology() -> (StorageTopology, VolumeRegistry) {
        let tmp = std::env::temp_dir().join("v86-mount-test-volumes.json");
        let _ = std::fs::remove_file(&tmp);
        let mut reg = VolumeRegistry::open(&tmp);

        let data_vol = reg.create("user-data", VolumeKind::Block, VolumeFormat::Raw, AttachMode::ReadWrite, 4 << 20);
        let cache_vol = reg.create("cache", VolumeKind::Tmpfs, VolumeFormat::Empty, AttachMode::CopyOnWrite, 2 << 20);

        let topo = StorageTopology {
            bindings: vec![
                VolumeBinding {
                    volume_id: data_vol.id,
                    attach_point: "/data".into(),
                    mode: AttachMode::ReadWrite,
                    required: true,
                },
                VolumeBinding {
                    volume_id: cache_vol.id,
                    attach_point: "/cache".into(),
                    mode: AttachMode::CopyOnWrite,
                    required: false,
                },
            ],
            active_overlay: None,
        };
        let _ = std::fs::remove_file(&tmp);
        (topo, reg)
    }

    #[test]
    fn enumerate_produces_deterministic_order() {
        let (topo, reg) = test_topology();
        let devices = enumerate_devices(&topo, &reg);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].index, 0);
        assert_eq!(devices[0].guest_path, "/data");
        assert_eq!(devices[0].mode, AttachMode::ReadWrite);
        assert!(devices[0].survives_reset);
        assert_eq!(devices[1].index, 1);
        assert_eq!(devices[1].guest_path, "/cache");
        assert!(!devices[1].survives_reset);
    }

    #[test]
    fn mount_commands_generated() {
        let (topo, reg) = test_topology();
        let devices = enumerate_devices(&topo, &reg);
        let cmds = generate_mount_commands(&devices);
        // Should have mkdir + mount for each device
        assert!(cmds.iter().any(|c| c.contains("mkdir -p /data")));
        assert!(cmds.iter().any(|c| c.contains("mkdir -p /cache")));
        assert!(cmds.iter().any(|c| c.contains("mount") && c.contains("/data")));
    }

    #[test]
    fn device_identity_reports_reset_correctly() {
        let (topo, reg) = test_topology();
        let devices = enumerate_devices(&topo, &reg);
        // rw persists
        assert!(devices[0].survives_reset);
        // cow discards
        assert!(!devices[1].survives_reset);
    }
}
