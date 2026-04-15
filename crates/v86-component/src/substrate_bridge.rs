//! Translation layer: device plane → execution substrate.
//!
//! Bridges the contract-registry view of attached devices and the
//! substrate's typed [`ResourceMap`] / [`AttachedDevice`] roster so
//! `main.rs` can build a real
//! [`crate::substrate::MachineInstantiationRequest`] from whatever
//! devices the current mode has registered.
//!
//! Two halves:
//!
//!   * [`build_attached_devices`] mirrors every contract diagnostic
//!     into an [`AttachedDevice`] record with
//!     `ready = (state == Ready)`.
//!   * [`build_resource_map`] aggregates every declared MMIO window
//!     and IRQ line into the substrate's [`ResourceMap`].  A firmware
//!     ROM window above 0xFF000000 is added for firmware-booting
//!     modes so the substrate can validate reset-vector and OVMF
//!     memory-segment placements.
//!
//! ## PIO vs MMIO classification
//!
//! The device plane's [`crate::device::MmioRange`] is a single type
//! used for every address-space declaration, but in x86 v1 every
//! declared range is actually port I/O under `0x10000`.  This
//! translator classifies each range by its base address: anything
//! strictly below `0x10000` is [`IoKind::Pio`], anything else is
//! [`IoKind::Mmio`].  Once a real MMIO device (LAPIC, PCI BAR) lands
//! in the device plane, the split becomes an explicit field on
//! [`crate::device::MmioRange`] and this heuristic is removed.

use crate::device::{ContractRegistry, LifecycleState as DeviceLifecycle};
use crate::substrate::{
    AttachedDevice, IoKind, IoRange, IrqBinding, MemoryRegion, MemoryRegionKind,
    ResourceMap,
};

/// Strict upper bound for x86 port I/O addresses.
pub const PIO_MAX: u64 = 0x10000;

/// Start of the high firmware / reset-vector shadow window.
///
/// `test`, `ovmf`, and `seabios` modes place memory segments above
/// this address (reset vector at `0xFFFFFFF0`, OVMF firmware around
/// `0xFFE00000`).  A 16 MiB ROM region covering
/// `0xFF000000..0x100000000` accommodates all three without creating
/// false-positive placement failures during substrate validation.
pub const FIRMWARE_SHADOW_BASE: u64 = 0xFF00_0000;
pub const FIRMWARE_SHADOW_SIZE: u64 = 0x0100_0000;

// ----------------------------------------------------------------
// Attached devices
// ----------------------------------------------------------------

/// Project the contract registry into the substrate's attached-
/// device roster.  Lexicographic device-id ordering matches the
/// diagnostics API so downstream consumers see a stable order.
pub fn build_attached_devices(
    registry: &ContractRegistry,
) -> Vec<AttachedDevice> {
    registry
        .diagnostics()
        .into_iter()
        .map(|d| AttachedDevice {
            device_id: d.device_id,
            device_class: d.device_class,
            ready: d.state == DeviceLifecycle::Ready,
        })
        .collect()
}

// ----------------------------------------------------------------
// Resource map
// ----------------------------------------------------------------

/// Build a [`ResourceMap`] sized to the host's guest memory budget,
/// populated from every contract registry entry's declared I/O and
/// IRQ resources.
///
/// Regions added:
///
///   * `[0, guest_memory_bytes)` — main RAM.
///   * If `include_firmware_window` — `[0xFF000000, 0x100000000)`
///     as ROM to cover reset-vector / OVMF placements.
///   * One [`IoRange`] per declared MMIO entry on every device,
///     classified as PIO when `base < 0x10000` and MMIO otherwise.
///   * One [`IrqBinding`] per declared IRQ line on every device.
pub fn build_resource_map(
    registry: &ContractRegistry,
    guest_memory_bytes: u64,
    include_firmware_window: bool,
) -> ResourceMap {
    let mut map = ResourceMap::new().with_memory_region(MemoryRegion::ram(
        0,
        guest_memory_bytes,
        "main RAM",
    ));

    if include_firmware_window {
        map = map.with_memory_region(MemoryRegion {
            base: FIRMWARE_SHADOW_BASE,
            size: FIRMWARE_SHADOW_SIZE,
            kind: MemoryRegionKind::Rom,
            label: "firmware shadow (reset vector / OVMF)".into(),
        });
    }

    for d in registry.diagnostics() {
        for r in &d.resources.mmio {
            let kind = if r.base < PIO_MAX {
                IoKind::Pio
            } else {
                IoKind::Mmio
            };
            map = map.with_io_range(IoRange {
                base: r.base,
                size: r.size,
                kind,
                device_id: d.device_id.clone(),
                label: r.label.to_string(),
            });
        }
        for l in &d.resources.irq {
            map = map.with_irq_binding(IrqBinding {
                irq: l.irq,
                device_id: d.device_id.clone(),
                level_triggered: l.level_triggered,
                label: l.label.to_string(),
            });
        }
    }

    map
}

/// `true` when the given `V86_MODE` places memory segments above
/// `FIRMWARE_SHADOW_BASE` and therefore needs the firmware ROM
/// window in its resource map.
pub fn mode_needs_firmware_window(mode: &str) -> bool {
    matches!(mode, "test" | "ovmf" | "seabios" | "pcitest")
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::stubs::{
        IdeDevice, PciRootDevice, PitDevice, RtcDevice, UartDevice,
    };
    use crate::device::DeviceContract;
    use crate::profile::types::DeviceClass;

    fn populate_linux_registry() -> ContractRegistry {
        let mut reg = ContractRegistry::new();
        let devs: Vec<Box<dyn DeviceContract>> = vec![
            Box::new(PitDevice),
            Box::new(RtcDevice),
            Box::new(UartDevice),
            Box::new(IdeDevice),
            Box::new(PciRootDevice),
        ];
        for dev in devs {
            let id = dev.device_id().to_string();
            reg.register(dev).unwrap();
            reg.attach(&id).unwrap();
            reg.ready(&id).unwrap();
        }
        reg
    }

    #[test]
    fn attached_devices_mirror_registry_contents() {
        let reg = populate_linux_registry();
        let roster = build_attached_devices(&reg);
        assert_eq!(roster.len(), 5);
        assert!(roster.iter().all(|d| d.ready));
        assert!(roster.iter().any(|d| d.device_class == DeviceClass::Timer));
        assert!(roster.iter().any(|d| d.device_class == DeviceClass::Console));
        assert!(roster.iter().any(|d| d.device_class == DeviceClass::BlockDevice));
    }

    #[test]
    fn resource_map_covers_ram_and_pio_ranges() {
        let reg = populate_linux_registry();
        let map = build_resource_map(&reg, 64 * 1024 * 1024, false);
        assert_eq!(map.total_ram_bytes(), 64 * 1024 * 1024);
        // PIT, UART, IDE (two ranges), PCI root, RTC = 6 PIO ranges.
        assert_eq!(map.io_ranges.len(), 6);
        for r in &map.io_ranges {
            assert_eq!(r.kind, IoKind::Pio, "expected PIO for {}", r.label);
            assert!(r.base < PIO_MAX, "expected base < 0x10000 for {}", r.label);
        }
    }

    #[test]
    fn resource_map_binds_irqs_correctly() {
        let reg = populate_linux_registry();
        let map = build_resource_map(&reg, 64 * 1024 * 1024, false);
        // PIT (IRQ0), RTC (IRQ8), UART (IRQ4), IDE (IRQ14), no PCI root.
        assert_eq!(map.irq_bindings.len(), 4);
        let irqs: Vec<u8> = map.irq_bindings.iter().map(|b| b.irq).collect();
        assert!(irqs.contains(&0));
        assert!(irqs.contains(&8));
        assert!(irqs.contains(&4));
        assert!(irqs.contains(&14));
    }

    #[test]
    fn firmware_window_adds_rom_region_above_rfe() {
        let reg = populate_linux_registry();
        let map = build_resource_map(&reg, 64 * 1024 * 1024, true);
        // RAM + firmware shadow = 2 memory regions.
        assert_eq!(map.memory_regions.len(), 2);
        let rom = map
            .memory_regions
            .iter()
            .find(|r| r.kind == MemoryRegionKind::Rom)
            .expect("firmware shadow region present");
        assert_eq!(rom.base, FIRMWARE_SHADOW_BASE);
        assert_eq!(rom.size, FIRMWARE_SHADOW_SIZE);
        // Reset vector at 0xFFFFFFF0 must lie inside the ROM window.
        assert!(rom.contains(0xFFFF_FFF0));
    }

    #[test]
    fn firmware_window_absent_by_default() {
        let reg = populate_linux_registry();
        let map = build_resource_map(&reg, 64 * 1024 * 1024, false);
        assert_eq!(map.memory_regions.len(), 1);
        assert_eq!(map.memory_regions[0].kind, MemoryRegionKind::Ram);
    }

    #[test]
    fn mode_needs_firmware_window_covers_firmware_modes() {
        assert!(mode_needs_firmware_window("test"));
        assert!(mode_needs_firmware_window("ovmf"));
        assert!(mode_needs_firmware_window("seabios"));
        assert!(mode_needs_firmware_window("pcitest"));
        assert!(!mode_needs_firmware_window("linux"));
        assert!(!mode_needs_firmware_window("netboot"));
        assert!(!mode_needs_firmware_window("unknown"));
    }

    #[test]
    fn referenced_device_ids_match_attached_roster() {
        // Every device referenced by the resource map must be in the
        // attached roster — otherwise substrate instantiate would
        // reject us with SubstrateError::MissingDevice.
        let reg = populate_linux_registry();
        let map = build_resource_map(&reg, 64 * 1024 * 1024, false);
        let roster = build_attached_devices(&reg);
        let roster_ids: std::collections::HashSet<&str> =
            roster.iter().map(|d| d.device_id.as_str()).collect();
        for referenced in map.referenced_device_ids() {
            assert!(
                roster_ids.contains(referenced.as_str()),
                "device '{}' referenced by map but not in roster",
                referenced
            );
        }
    }
}
