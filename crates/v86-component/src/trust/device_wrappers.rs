//! Device snapshot wrappers — thin adapters that implement
//! [`DeviceSnapshotWriter`] / [`DeviceSnapshotLoader`] for each
//! v86-devices module that has save/load support.

use super::snapshot_disk::{DeviceSnapshotLoader, DeviceSnapshotWriter};
use v86_devices::{cmos, pci, pit, uart};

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
