//! Virtio core data types — per the virtio 1.x specification.

// ----------------------------------------------------------------
// Device status bits (§2.1)
// ----------------------------------------------------------------

pub const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
pub const VIRTIO_STATUS_DRIVER: u8 = 2;
pub const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
pub const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
pub const VIRTIO_STATUS_DEVICE_NEEDS_RESET: u8 = 64;
pub const VIRTIO_STATUS_FAILED: u8 = 128;

// ----------------------------------------------------------------
// Device type IDs (§5)
// ----------------------------------------------------------------

pub const VIRTIO_DEVICE_NET: u32 = 1;
pub const VIRTIO_DEVICE_BLOCK: u32 = 2;
pub const VIRTIO_DEVICE_CONSOLE: u32 = 3;
pub const VIRTIO_DEVICE_FS: u32 = 26;

// ----------------------------------------------------------------
// Descriptor flags (§2.7.5)
// ----------------------------------------------------------------

pub const VIRTQ_DESC_F_NEXT: u16 = 1;
pub const VIRTQ_DESC_F_WRITE: u16 = 2;
pub const VIRTQ_DESC_F_INDIRECT: u16 = 4;

// ----------------------------------------------------------------
// VirtqDesc — split virtqueue descriptor (§2.7.5)
// ----------------------------------------------------------------

/// 16-byte descriptor in the descriptor table.  The guest driver
/// fills these to describe buffers; the device reads them to find
/// data.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct VirtqDesc {
    /// Guest-physical address of the buffer.
    pub addr: u64,
    /// Length of the buffer in bytes.
    pub len: u32,
    /// Descriptor flags (NEXT, WRITE, INDIRECT).
    pub flags: u16,
    /// Index of the next descriptor in the chain (if NEXT set).
    pub next: u16,
}

impl VirtqDesc {
    pub fn has_next(&self) -> bool {
        self.flags & VIRTQ_DESC_F_NEXT != 0
    }

    pub fn is_write(&self) -> bool {
        self.flags & VIRTQ_DESC_F_WRITE != 0
    }
}

// ----------------------------------------------------------------
// VirtqAvail — available ring (§2.7.6)
// ----------------------------------------------------------------

/// Available ring header.  The guest driver advances `idx` after
/// writing descriptor indices into the ring.  The device reads
/// ring entries up to `idx`.
#[derive(Debug, Clone)]
pub struct VirtqAvail {
    pub flags: u16,
    pub idx: u16,
    pub ring: Vec<u16>,
}

impl VirtqAvail {
    pub fn new(queue_size: u16) -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: vec![0; queue_size as usize],
        }
    }
}

// ----------------------------------------------------------------
// VirtqUsedElem — used ring element (§2.7.8)
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct VirtqUsedElem {
    /// Index of the head descriptor of the used chain.
    pub id: u32,
    /// Total bytes written to the descriptor chain by the device.
    pub len: u32,
}

// ----------------------------------------------------------------
// VirtqUsed — used ring (§2.7.8)
// ----------------------------------------------------------------

/// Used ring header.  The device advances `idx` after writing
/// used elements.  The guest driver reads entries up to `idx`.
#[derive(Debug, Clone)]
pub struct VirtqUsed {
    pub flags: u16,
    pub idx: u16,
    pub ring: Vec<VirtqUsedElem>,
}

impl VirtqUsed {
    pub fn new(queue_size: u16) -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: vec![VirtqUsedElem::default(); queue_size as usize],
        }
    }
}

// ----------------------------------------------------------------
// Feature bits (common, §6)
// ----------------------------------------------------------------

pub const VIRTIO_F_RING_INDIRECT_DESC: u64 = 1 << 28;
pub const VIRTIO_F_RING_EVENT_IDX: u64 = 1 << 29;
pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;

// ----------------------------------------------------------------
// PCI vendor/device IDs
// ----------------------------------------------------------------

pub const VIRTIO_PCI_VENDOR_ID: u16 = 0x1AF4;
pub const VIRTIO_PCI_DEVICE_ID_NET: u16 = 0x1041;
pub const VIRTIO_PCI_DEVICE_ID_BLOCK: u16 = 0x1042;
pub const VIRTIO_PCI_DEVICE_ID_CONSOLE: u16 = 0x1043;
pub const VIRTIO_PCI_DEVICE_ID_FS: u16 = 0x105A;

// ----------------------------------------------------------------
// VirtioDeviceConfig — common configuration (§4.1.4.3)
// ----------------------------------------------------------------

/// Device-side common configuration state.  Managed by the virtio
/// transport; concrete devices read/modify feature bits and
/// device-specific config.
#[derive(Debug, Clone)]
pub struct VirtioDeviceConfig {
    pub device_type: u32,
    pub device_status: u8,
    pub device_feature_select: u32,
    pub driver_feature_select: u32,
    pub device_features: u64,
    pub driver_features: u64,
    pub queue_select: u16,
    pub num_queues: u16,
    pub config_generation: u8,
}

impl VirtioDeviceConfig {
    pub fn new(device_type: u32, num_queues: u16, device_features: u64) -> Self {
        Self {
            device_type,
            device_status: 0,
            device_feature_select: 0,
            driver_feature_select: 0,
            device_features: device_features | VIRTIO_F_VERSION_1,
            driver_features: 0,
            queue_select: 0,
            num_queues,
            config_generation: 0,
        }
    }

    pub fn is_driver_ok(&self) -> bool {
        self.device_status & VIRTIO_STATUS_DRIVER_OK != 0
    }

    pub fn needs_reset(&self) -> bool {
        self.device_status & VIRTIO_STATUS_DEVICE_NEEDS_RESET != 0
    }

    pub fn reset(&mut self) {
        self.device_status = 0;
        self.driver_features = 0;
        self.queue_select = 0;
        self.config_generation = self.config_generation.wrapping_add(1);
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desc_flags() {
        let mut d = VirtqDesc::default();
        assert!(!d.has_next());
        assert!(!d.is_write());
        d.flags = VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE;
        assert!(d.has_next());
        assert!(d.is_write());
    }

    #[test]
    fn avail_ring_size() {
        let avail = VirtqAvail::new(256);
        assert_eq!(avail.ring.len(), 256);
    }

    #[test]
    fn used_ring_size() {
        let used = VirtqUsed::new(128);
        assert_eq!(used.ring.len(), 128);
    }

    #[test]
    fn device_config_new() {
        let cfg = VirtioDeviceConfig::new(
            VIRTIO_DEVICE_CONSOLE,
            2,
            0,
        );
        assert_eq!(cfg.device_type, VIRTIO_DEVICE_CONSOLE);
        assert_eq!(cfg.num_queues, 2);
        assert!(!cfg.is_driver_ok());
    }

    #[test]
    fn device_config_reset() {
        let mut cfg = VirtioDeviceConfig::new(VIRTIO_DEVICE_NET, 2, 0);
        cfg.device_status = VIRTIO_STATUS_DRIVER_OK;
        cfg.driver_features = 0xFF;
        let gen_before = cfg.config_generation;
        cfg.reset();
        assert_eq!(cfg.device_status, 0);
        assert_eq!(cfg.driver_features, 0);
        assert_eq!(cfg.config_generation, gen_before + 1);
    }

    #[test]
    fn pci_device_ids() {
        assert_eq!(VIRTIO_PCI_VENDOR_ID, 0x1AF4);
        assert_eq!(VIRTIO_PCI_DEVICE_ID_CONSOLE, 0x1043);
    }
}
