//! Shared I/O handlers for the modern virtio common config
//! region (§4.1.4.3).  Used by both bridge.rs dispatch and the
//! device-specific read_config/write_config methods.

use super::queue::Virtqueue;
use super::types::VirtioDeviceConfig;

/// Read from the modern virtio common config region.
/// `offset` is relative to the start of the common config BAR region.
pub fn common_config_read(
    config: &VirtioDeviceConfig,
    queues: &[Virtqueue],
    offset: u16,
    width: u8,
) -> u32 {
    match (offset, width) {
        // device_feature_select
        (0x00, 4) => config.device_feature_select,
        // device_feature (depends on select)
        (0x04, 4) => {
            if config.device_feature_select == 0 {
                config.device_features as u32
            } else {
                (config.device_features >> 32) as u32
            }
        }
        // driver_feature_select
        (0x08, 4) => config.driver_feature_select,
        // driver_feature
        (0x0C, 4) => {
            if config.driver_feature_select == 0 {
                config.driver_features as u32
            } else {
                (config.driver_features >> 32) as u32
            }
        }
        // msix_config (no MSI-X support)
        (0x10, 2) => 0xFFFF,
        // num_queues
        (0x12, 2) => config.num_queues as u32,
        // device_status
        (0x14, 1) => config.device_status as u32,
        // config_generation
        (0x15, 1) => config.config_generation as u32,
        // queue_select
        (0x16, 2) => config.queue_select as u32,
        // queue_size
        (0x18, 2) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].size as u32 } else { 0 }
        }
        // queue_msix_vector
        (0x1A, 2) => 0xFFFF,
        // queue_enable
        (0x1C, 2) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].enabled as u32 } else { 0 }
        }
        // queue_notify_off
        (0x1E, 2) => config.queue_select as u32,
        // queue_desc low
        (0x20, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].desc_addr as u32 } else { 0 }
        }
        // queue_desc high
        (0x24, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { (queues[qi].desc_addr >> 32) as u32 } else { 0 }
        }
        // queue_avail low
        (0x28, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].avail_addr as u32 } else { 0 }
        }
        // queue_avail high
        (0x2C, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { (queues[qi].avail_addr >> 32) as u32 } else { 0 }
        }
        // queue_used low
        (0x30, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].used_addr as u32 } else { 0 }
        }
        // queue_used high
        (0x34, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { (queues[qi].used_addr >> 32) as u32 } else { 0 }
        }
        // byte-width reads for multi-byte fields
        (off, 1) => {
            let aligned = off & !3;
            let shift = ((off & 3) * 8) as u32;
            (common_config_read(config, queues, aligned, 4) >> shift) & 0xFF
        }
        (off, 2) if off & 1 == 0 => {
            let aligned = off & !3;
            let shift = ((off & 2) * 8) as u32;
            (common_config_read(config, queues, aligned, 4) >> shift) & 0xFFFF
        }
        _ => 0,
    }
}

/// Write to the modern virtio common config region.
pub fn common_config_write(
    config: &mut VirtioDeviceConfig,
    queues: &mut [Virtqueue],
    offset: u16,
    width: u8,
    value: u32,
) {
    match (offset, width) {
        (0x00, 4) => config.device_feature_select = value,
        (0x08, 4) => config.driver_feature_select = value,
        (0x0C, 4) => {
            if config.driver_feature_select == 0 {
                config.driver_features =
                    (config.driver_features & 0xFFFFFFFF_00000000) | value as u64;
            } else {
                config.driver_features =
                    (config.driver_features & 0x00000000_FFFFFFFF) | ((value as u64) << 32);
            }
        }
        (0x14, 1) => {
            if value == 0 {
                config.reset();
                for q in queues.iter_mut() { q.reset(); }
            } else {
                config.device_status = value as u8;
            }
        }
        (0x16, 2) => config.queue_select = value as u16,
        (0x1C, 2) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() { queues[qi].enabled = value != 0; }
        }
        (0x20, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].desc_addr = (queues[qi].desc_addr & !0xFFFFFFFF) | value as u64;
            }
        }
        (0x24, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].desc_addr = (queues[qi].desc_addr & 0xFFFFFFFF) | ((value as u64) << 32);
            }
        }
        (0x28, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].avail_addr = (queues[qi].avail_addr & !0xFFFFFFFF) | value as u64;
            }
        }
        (0x2C, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].avail_addr = (queues[qi].avail_addr & 0xFFFFFFFF) | ((value as u64) << 32);
            }
        }
        (0x30, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].used_addr = (queues[qi].used_addr & !0xFFFFFFFF) | value as u64;
            }
        }
        (0x34, 4) => {
            let qi = config.queue_select as usize;
            if qi < queues.len() {
                queues[qi].used_addr = (queues[qi].used_addr & 0xFFFFFFFF) | ((value as u64) << 32);
            }
        }
        _ => {}
    }
}
