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
}

/// Serializable snapshot of one virtqueue.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VirtqueueState {
    pub size: u16,
    pub desc_addr: u64,
    pub avail_addr: u64,
    pub used_addr: u64,
    pub last_avail_idx: u16,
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
            enabled: q.enabled,
        }).collect(),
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
            queues[i].enabled = qs.enabled;
        }
    }
}

/// All virtio devices state combined.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AllVirtioState {
    pub devices: Vec<VirtioDeviceState>,
}
