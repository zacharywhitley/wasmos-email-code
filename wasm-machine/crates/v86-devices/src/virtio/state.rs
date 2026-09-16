//! Virtio device state save/restore for snapshot support.
//!
//! Saves queue addresses, status, and indices so the host device
//! can resume processing after a snapshot restore without the
//! guest driver re-negotiating.

use super::queue::Virtqueue;
use super::types::VirtioDeviceConfig;

/// Serializable snapshot of one virtio device's state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VirtioDeviceState {
    pub device_type: u32,
    pub device_status: u8,
    pub driver_features: u64,
    pub queues: Vec<VirtqueueState>,
    /// virtio-fs only: the FUSE session tables. The guest holds live
    /// node-ids and file handles (e.g. the mmap'd init/busybox binary)
    /// across a snapshot; if the restored host device rebuilds these
    /// empty, the guest's first post-restore FUSE_READ targets an
    /// unknown node-id, the demand-page fails, and init dies of SIGBUS.
    /// `#[serde(default)]` keeps non-fs devices and old snapshots valid.
    #[serde(default)]
    pub fs_fuse: Option<FsFuseState>,
}

/// virtio-fs FUSE session tables (node-id/fh → host path), captured so
/// the guest's outstanding references resolve after a snapshot restore.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct FsFuseState {
    /// (node_id, host path, is_dir).
    pub inodes: Vec<(u64, String, bool)>,
    pub next_nodeid: u64,
    /// (fh, host path).
    pub handles: Vec<(u64, String)>,
    pub next_fh: u64,
}

/// Serializable snapshot of one virtqueue.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VirtqueueState {
    pub size: u16,
    pub desc_addr: u64,
    pub avail_addr: u64,
    pub used_addr: u64,
    pub last_avail_idx: u16,
    /// Device's used-ring producer index. MUST be saved alongside
    /// `last_avail_idx`: the guest's matching `last_used_idx` lives in
    /// guest RAM (restored), so if the device resumes with `used.idx`
    /// reset to 0 it pushes the next completion at the wrong slot and
    /// rewinds guest-visible `used->idx`. The guest then reads a stale
    /// used entry and panics ("requests.N:id 0 is not a head!").
    /// `#[serde(default)]` keeps pre-existing snapshots loadable (they
    /// must be re-captured to be restorable, since they predate this).
    #[serde(default)]
    pub used_idx: u16,
    pub enabled: bool,
}

/// Capture state from a device config + queues.
pub fn capture_state(config: &VirtioDeviceConfig, queues: &[Virtqueue]) -> VirtioDeviceState {
    VirtioDeviceState {
        device_type: config.device_type,
        device_status: config.device_status,
        driver_features: config.driver_features,
        queues: queues.iter().map(|q| VirtqueueState {
            size: q.size,
            desc_addr: q.desc_addr,
            avail_addr: q.avail_addr,
            used_addr: q.used_addr,
            last_avail_idx: q.last_avail_idx,
            used_idx: q.used.idx,
            enabled: q.enabled,
        }).collect(),
        // Device-specific FUSE tables are attached by the caller for
        // the virtio-fs device; other devices leave this None.
        fs_fuse: None,
    }
}

/// Restore state into a device config + queues.
pub fn restore_state(state: &VirtioDeviceState, config: &mut VirtioDeviceConfig, queues: &mut [Virtqueue]) {
    config.device_status = state.device_status;
    config.driver_features = state.driver_features;

    for (i, qs) in state.queues.iter().enumerate() {
        if i < queues.len() {
            queues[i].desc_addr = qs.desc_addr;
            queues[i].avail_addr = qs.avail_addr;
            queues[i].used_addr = qs.used_addr;
            queues[i].last_avail_idx = qs.last_avail_idx;
            queues[i].used.idx = qs.used_idx;
            queues[i].enabled = qs.enabled;
        }
    }
}

/// All virtio devices state combined.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AllVirtioState {
    pub devices: Vec<VirtioDeviceState>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtio::queue::Virtqueue;
    use crate::virtio::types::VirtioDeviceConfig;

    /// Capturing then restoring must preserve BOTH ring producer
    /// indices. Dropping `used.idx` was the root cause of the
    /// "requests.N:id 0 is not a head!" panic on snapshot restore.
    #[test]
    fn capture_restore_round_trips_both_indices() {
        let cfg = VirtioDeviceConfig::new(26 /* fs */, 2, 0);
        let mut src = Virtqueue::new(64);
        src.enabled = true;
        src.desc_addr = 0x1a2000;
        src.avail_addr = 0x1a2800;
        src.used_addr = 0x1a3000;
        // A quiescent queue that has processed 5 chains: every
        // available chain was consumed (last_avail) and completed
        // (used.idx), so the two indices match.
        src.last_avail_idx = 5;
        src.used.idx = 5;

        let state = capture_state(&cfg, std::slice::from_ref(&src));
        assert_eq!(state.queues[0].last_avail_idx, 5);
        assert_eq!(state.queues[0].used_idx, 5);

        // Restore into a fresh (zeroed) queue, as happens after a
        // snapshot load.
        let mut dst_cfg = VirtioDeviceConfig::new(26, 2, 0);
        let mut dst = [Virtqueue::new(64)];
        assert_eq!(dst[0].used.idx, 0, "fresh queue starts at 0");
        restore_state(&state, &mut dst_cfg, &mut dst);
        assert_eq!(dst[0].last_avail_idx, 5);
        assert_eq!(dst[0].used.idx, 5, "used.idx must survive restore");
    }

    /// Snapshots written before `used_idx` existed must still load
    /// (serde default), so restore never hard-fails on old files.
    #[test]
    fn legacy_state_without_used_idx_deserializes() {
        let json = r#"{"size":64,"desc_addr":0,"avail_addr":0,
            "used_addr":0,"last_avail_idx":3,"enabled":true}"#;
        let qs: VirtqueueState = serde_json::from_str(json).unwrap();
        assert_eq!(qs.last_avail_idx, 3);
        assert_eq!(qs.used_idx, 0);
    }
}
