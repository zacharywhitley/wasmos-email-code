//! Resource map — the substrate's normalized view of the machine's
//! address-space layout.
//!
//! Produced from the device plane's per-device
//! [`crate::device::ResourceDeclaration`]s plus substrate-provided
//! memory regions, and consumed by the execution substrate to:
//!
//!   * size and populate guest RAM
//!   * route MMIO / PIO reads and writes to the correct device
//!   * deliver IRQs from devices into the execution core
//!   * diagnose invalid / unmapped accesses
//!
//! Per §21.2 Q&A lock-in, **PIO is first-class and treated at parity
//! with MMIO** — every current device (PIT, UART, IDE, PCI config,
//! NE2000) is reached via x86 port I/O, so the substrate must model
//! both [`IoKind::Mmio`] and [`IoKind::Pio`] uniformly.

use std::collections::HashSet;

// ----------------------------------------------------------------
// Memory regions
// ----------------------------------------------------------------

/// Category of a guest physical memory region.  See §9.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryRegionKind {
    /// Normal read/write RAM backed by the substrate's `Vec<u8>`.
    Ram,
    /// Read-only firmware/ROM window.  Writes are silently dropped
    /// or raise an `InvalidMemoryAccess` fault depending on backend.
    Rom,
    /// Region whose reads/writes route to a device dispatch handler
    /// rather than the RAM backing store.
    MmioBacked,
    /// Reserved region — not directly accessible to the guest.
    /// Reads return zero / writes are ignored; used to carve holes
    /// in RAM for BIOS shadow areas, EBDA, etc.
    Reserved,
    /// Memory region holding boot-placed data (kernel, initrd,
    /// firmware image).  Typically writable RAM for Linux boot and
    /// read-only ROM for firmware boot.
    BootData,
}

impl MemoryRegionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            MemoryRegionKind::Ram => "ram",
            MemoryRegionKind::Rom => "rom",
            MemoryRegionKind::MmioBacked => "mmio-backed",
            MemoryRegionKind::Reserved => "reserved",
            MemoryRegionKind::BootData => "boot-data",
        }
    }
}

/// A contiguous region of guest physical address space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Start address (guest physical).
    pub base: u64,
    /// Length in bytes.
    pub size: u64,
    pub kind: MemoryRegionKind,
    /// Human-readable label, e.g. `"main RAM"` / `"OVMF shadow"`.
    pub label: String,
}

impl MemoryRegion {
    pub fn ram(base: u64, size: u64, label: impl Into<String>) -> Self {
        Self { base, size, kind: MemoryRegionKind::Ram, label: label.into() }
    }

    pub fn rom(base: u64, size: u64, label: impl Into<String>) -> Self {
        Self { base, size, kind: MemoryRegionKind::Rom, label: label.into() }
    }

    pub fn reserved(base: u64, size: u64, label: impl Into<String>) -> Self {
        Self {
            base,
            size,
            kind: MemoryRegionKind::Reserved,
            label: label.into(),
        }
    }

    /// Inclusive end address (base + size - 1).  Avoids u64 overflow
    /// on regions that end at 2^64.
    pub fn end_inclusive(&self) -> u64 {
        self.base.saturating_add(self.size.saturating_sub(1))
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && self.size > 0 && addr <= self.end_inclusive()
    }
}

// ----------------------------------------------------------------
// I/O ranges (MMIO + PIO)
// ----------------------------------------------------------------

/// Whether an I/O range is memory-mapped or port-mapped.
///
/// Both kinds flow through the same dispatch table per §21.2, but
/// faults against them are classified distinctly so diagnostics can
/// tell a bad MMIO load from a bad OUT instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IoKind {
    /// Memory-mapped I/O — guest load/store to a device register.
    Mmio,
    /// Port-mapped I/O — guest IN/OUT instructions on x86 port space.
    Pio,
}

impl IoKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            IoKind::Mmio => "mmio",
            IoKind::Pio => "pio",
        }
    }
}

/// A contiguous I/O range owned by one device.
///
/// MMIO ranges use guest physical addresses; PIO ranges use the
/// 16-bit x86 port number space (`base` stays under `0x10000`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoRange {
    pub base: u64,
    pub size: u64,
    pub kind: IoKind,
    /// Id of the device contract that owns this range.
    pub device_id: String,
    pub label: String,
}

impl IoRange {
    pub fn end_inclusive(&self) -> u64 {
        self.base.saturating_add(self.size.saturating_sub(1))
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && self.size > 0 && addr <= self.end_inclusive()
    }
}

// ----------------------------------------------------------------
// IRQ bindings
// ----------------------------------------------------------------

/// Binding of an IRQ line to the device that raises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrqBinding {
    pub irq: u8,
    pub device_id: String,
    pub level_triggered: bool,
    pub label: String,
}

// ----------------------------------------------------------------
// ResourceMap
// ----------------------------------------------------------------

/// The authoritative address-space layout for one machine instance.
///
/// Built before instantiation and frozen for the lifetime of the
/// instance.  The execution substrate uses it as the single source
/// of truth for dispatch and fault classification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceMap {
    pub memory_regions: Vec<MemoryRegion>,
    pub io_ranges: Vec<IoRange>,
    pub irq_bindings: Vec<IrqBinding>,
}

impl ResourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_memory_region(mut self, region: MemoryRegion) -> Self {
        self.memory_regions.push(region);
        self
    }

    pub fn with_io_range(mut self, range: IoRange) -> Self {
        self.io_ranges.push(range);
        self
    }

    pub fn with_irq_binding(mut self, binding: IrqBinding) -> Self {
        self.irq_bindings.push(binding);
        self
    }

    /// Total bytes of guest RAM declared in the map.  Used to verify
    /// the map covers the requested `guest_memory_bytes`.
    pub fn total_ram_bytes(&self) -> u64 {
        self.memory_regions
            .iter()
            .filter(|r| r.kind == MemoryRegionKind::Ram)
            .map(|r| r.size)
            .sum()
    }

    /// Look up the memory region containing `addr`, or `None` if the
    /// address is unmapped.
    ///
    /// When RAM and a non-RAM region overlap (e.g. a VGA hole carved
    /// out of main RAM), the non-RAM region wins — this matches real
    /// x86 hardware where MMIO / reserved / ROM overlays take
    /// precedence over the underlying RAM decoder.
    pub fn find_memory_region(&self, addr: u64) -> Option<&MemoryRegion> {
        if let Some(overlay) = self
            .memory_regions
            .iter()
            .find(|r| r.kind != MemoryRegionKind::Ram && r.contains(addr))
        {
            return Some(overlay);
        }
        self.memory_regions.iter().find(|r| r.contains(addr))
    }

    /// Look up the I/O range containing `addr` of kind `kind`, or
    /// `None` if no device owns it.
    pub fn find_io_range(&self, addr: u64, kind: IoKind) -> Option<&IoRange> {
        self.io_ranges
            .iter()
            .find(|r| r.kind == kind && r.contains(addr))
    }

    /// Look up all IRQ bindings for one IRQ number.  Returns multiple
    /// entries if two devices share a line — the substrate will flag
    /// edge-triggered sharing as a fault when it delivers.
    pub fn bindings_for_irq(&self, irq: u8) -> Vec<&IrqBinding> {
        self.irq_bindings.iter().filter(|b| b.irq == irq).collect()
    }

    /// Returns the set of device ids referenced anywhere in the map.
    pub fn referenced_device_ids(&self) -> HashSet<String> {
        let mut ids: HashSet<String> = HashSet::new();
        for r in &self.io_ranges {
            ids.insert(r.device_id.clone());
        }
        for b in &self.irq_bindings {
            ids.insert(b.device_id.clone());
        }
        ids
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map() -> ResourceMap {
        ResourceMap::new()
            .with_memory_region(MemoryRegion::ram(0, 64 * 1024 * 1024, "main RAM"))
            .with_memory_region(MemoryRegion::reserved(
                0xA0000,
                0x20000,
                "VGA hole",
            ))
            .with_io_range(IoRange {
                base: 0x0040,
                size: 4,
                kind: IoKind::Pio,
                device_id: "pit".into(),
                label: "PIT counter/control".into(),
            })
            .with_io_range(IoRange {
                base: 0xC100,
                size: 32,
                kind: IoKind::Pio,
                device_id: "ne2k-pci-0".into(),
                label: "NE2000 BAR0".into(),
            })
            .with_io_range(IoRange {
                base: 0xFEE0_0000,
                size: 0x1000,
                kind: IoKind::Mmio,
                device_id: "lapic".into(),
                label: "Local APIC".into(),
            })
            .with_irq_binding(IrqBinding {
                irq: 0,
                device_id: "pit".into(),
                level_triggered: false,
                label: "PIT IRQ0".into(),
            })
            .with_irq_binding(IrqBinding {
                irq: 11,
                device_id: "ne2k-pci-0".into(),
                level_triggered: false,
                label: "NE2000 IRQ11".into(),
            })
    }

    #[test]
    fn total_ram_bytes_sums_ram_regions_only() {
        let m = sample_map();
        assert_eq!(m.total_ram_bytes(), 64 * 1024 * 1024);
    }

    #[test]
    fn find_memory_region_hits_ram() {
        let m = sample_map();
        let r = m.find_memory_region(0x1000).unwrap();
        assert_eq!(r.kind, MemoryRegionKind::Ram);
    }

    #[test]
    fn find_memory_region_hits_reserved_vga_hole() {
        let m = sample_map();
        let r = m.find_memory_region(0xB8000).unwrap();
        assert_eq!(r.kind, MemoryRegionKind::Reserved);
    }

    #[test]
    fn find_memory_region_returns_none_for_unmapped() {
        let m = sample_map();
        assert!(m.find_memory_region(0xDEAD_BEEF).is_none());
    }

    #[test]
    fn find_io_range_distinguishes_kinds() {
        let m = sample_map();
        // Same base address in PIO vs MMIO must not collide.
        assert!(m.find_io_range(0x0040, IoKind::Pio).is_some());
        assert!(m.find_io_range(0x0040, IoKind::Mmio).is_none());
        assert_eq!(
            m.find_io_range(0xC110, IoKind::Pio).unwrap().device_id,
            "ne2k-pci-0"
        );
    }

    #[test]
    fn find_io_range_hits_mmio_lapic() {
        let m = sample_map();
        let r = m.find_io_range(0xFEE0_0100, IoKind::Mmio).unwrap();
        assert_eq!(r.device_id, "lapic");
    }

    #[test]
    fn bindings_for_irq_returns_matching_entries() {
        let m = sample_map();
        let bs = m.bindings_for_irq(0);
        assert_eq!(bs.len(), 1);
        assert_eq!(bs[0].device_id, "pit");
        assert!(m.bindings_for_irq(15).is_empty());
    }

    #[test]
    fn referenced_device_ids_covers_io_and_irq() {
        let m = sample_map();
        let ids = m.referenced_device_ids();
        assert!(ids.contains("pit"));
        assert!(ids.contains("ne2k-pci-0"));
        assert!(ids.contains("lapic"));
    }

    #[test]
    fn memory_region_contains_handles_boundaries() {
        let r = MemoryRegion::ram(0x1000, 0x100, "r");
        assert!(r.contains(0x1000));
        assert!(r.contains(0x10FF));
        assert!(!r.contains(0x0FFF));
        assert!(!r.contains(0x1100));
    }
}
