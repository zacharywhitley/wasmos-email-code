//! Device snapshot wrappers — thin adapters that implement
//! [`DeviceSnapshotWriter`] / [`DeviceSnapshotLoader`] for each
//! v86-devices module that has save/load support.

use super::snapshot_disk::{DeviceSnapshotLoader, DeviceSnapshotWriter};
use v86_core::cpu::pic;
use v86_devices::{cmos, ide, ne2k_pci, pci, pit, uart};

// ---- CMOS ----

pub struct CmosSnapshotAdapter;

impl DeviceSnapshotWriter for CmosSnapshotAdapter {
    fn device_id(&self) -> &str { "rtc" }
    fn kind(&self) -> &str { "cmos-rtc" }
    fn serialization_version(&self) -> u32 { cmos::CMOS_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        cmos::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for CmosSnapshotAdapter {
    fn device_id(&self) -> &str { "rtc" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        cmos::load_snapshot(r)
    }
}

// ---- PIT ----

pub struct PitSnapshotAdapter;

impl DeviceSnapshotWriter for PitSnapshotAdapter {
    fn device_id(&self) -> &str { "pit" }
    fn kind(&self) -> &str { "pit-8253" }
    fn serialization_version(&self) -> u32 { pit::PIT_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        pit::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for PitSnapshotAdapter {
    fn device_id(&self) -> &str { "pit" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        pit::load_snapshot(r)
    }
}

// ---- UART ----

pub struct UartSnapshotAdapter;

impl DeviceSnapshotWriter for UartSnapshotAdapter {
    fn device_id(&self) -> &str { "uart-com1" }
    fn kind(&self) -> &str { "uart-16550" }
    fn serialization_version(&self) -> u32 { uart::UART_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        uart::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for UartSnapshotAdapter {
    fn device_id(&self) -> &str { "uart-com1" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        uart::load_snapshot(r)
    }
}

// ---- PCI ----

pub struct PciSnapshotAdapter;

impl DeviceSnapshotWriter for PciSnapshotAdapter {
    fn device_id(&self) -> &str { "pci-root" }
    fn kind(&self) -> &str { "pci-bus" }
    fn serialization_version(&self) -> u32 { pci::PCI_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        pci::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for PciSnapshotAdapter {
    fn device_id(&self) -> &str { "pci-root" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        pci::load_snapshot(r)
    }
}

// ---- IDE (controller state only — disk overlay is separate) ----

pub struct IdeSnapshotAdapter;

impl DeviceSnapshotWriter for IdeSnapshotAdapter {
    fn device_id(&self) -> &str { "ide0" }
    fn kind(&self) -> &str { "ide" }
    fn serialization_version(&self) -> u32 { ide::IDE_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        ide::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for IdeSnapshotAdapter {
    fn device_id(&self) -> &str { "ide0" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        ide::load_snapshot(r)
    }
}

// ---- IDE storage overlay helpers ----

pub fn save_disk_overlay(writer: &mut dyn std::io::Write) -> std::io::Result<u64> {
    ide::save_disk_overlay(writer)
}

pub fn load_disk_overlay(reader: &mut dyn std::io::Read, size: u64) -> std::io::Result<()> {
    ide::load_disk_overlay(reader, size)
}

pub fn disk_content_hash() -> String {
    ide::disk_content_hash()
}

// ---- NE2000 ----

pub struct Ne2kSnapshotAdapter;

impl DeviceSnapshotWriter for Ne2kSnapshotAdapter {
    fn device_id(&self) -> &str { "ne2k-pci-0" }
    fn kind(&self) -> &str { "ne2000" }
    fn serialization_version(&self) -> u32 { ne2k_pci::NE2K_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        ne2k_pci::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for Ne2kSnapshotAdapter {
    fn device_id(&self) -> &str { "ne2k-pci-0" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        ne2k_pci::load_snapshot(r)
    }
}

// ---- PIC (P0.2) ----

pub struct PicSnapshotAdapter;

impl DeviceSnapshotWriter for PicSnapshotAdapter {
    fn device_id(&self) -> &str { "pic" }
    fn kind(&self) -> &str { "pic-8259" }
    fn serialization_version(&self) -> u32 { pic::PIC_SERIALIZATION_VERSION }
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        pic::save_snapshot(w)
    }
}

impl DeviceSnapshotLoader for PicSnapshotAdapter {
    fn device_id(&self) -> &str { "pic" }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        pic::load_snapshot(r)
    }
}
