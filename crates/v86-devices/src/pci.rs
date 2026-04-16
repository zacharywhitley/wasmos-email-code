//! PCI configuration space dispatch (ports 0xCF8 / 0xCFC).
//!
//! Implements the standard "Type 1" PCI configuration mechanism:
//!
//!   1. Guest writes a 32-bit address to 0xCF8 (CONFIG_ADDRESS).
//!      Bit 31 is the enable bit; bits 16..23 are bus, 11..15 device,
//!      8..10 function, 2..7 register-dword (bits 0..1 must be 0).
//!   2. Guest reads/writes 0xCFC..0xCFF (CONFIG_DATA) to access the
//!      config space register at the encoded address.
//!
//! We maintain a small in-memory device registry: each registered
//! PciDevice has a 256-byte config space.  Reads against an unmapped
//! (bus, device, function) return 0xFF / 0xFFFF / 0xFFFFFFFF, which
//! is the canonical "no device present" sentinel.
//!
//! No BAR auto-allocation, no MSI, no PCIe extended config — just
//! enough for SeaBIOS and Linux's PCI subsystem to walk the bus and
//! find the devices we register.

use core::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const CONFIG_SPACE_SIZE: usize = 256;
const NUM_BARS: usize = 6;

/// A single PCI function on the bus.  Identified by (bus, device,
/// function); contains a 256-byte config space.
///
/// `bar_sizes` and `bar_type_bits` describe each Base Address Register
/// (BAR0..BAR5) so the OS-side BAR sizing protocol works correctly:
///
///   1. OS writes 0xFFFFFFFF to a BAR
///   2. OS reads it back
///   3. Bits hardwired to 0 indicate the size; bits hardwired to 1 are
///      the type (I/O vs memory) and prefetch flags
///
/// Reads of any BAR offset apply the mask `(stored & !(size-1)) |
/// type_bits` so the OS sees a properly-sized region.  Sizes are in
/// bytes and must be powers of 2; size 0 means the BAR is unused
/// (reads as 0, OS treats it as no resource).
#[derive(Clone)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub config: [u8; CONFIG_SPACE_SIZE],
    pub bar_sizes: [u32; NUM_BARS],
    pub bar_type_bits: [u32; NUM_BARS],
}

/// PCI BAR type indicator bits.
pub mod bar {
    pub const IO: u32 = 0x0000_0001; // I/O space
    pub const MEM32: u32 = 0x0000_0000; // 32-bit memory, non-prefetchable
    pub const MEM32_PREFETCH: u32 = 0x0000_0008; // 32-bit memory, prefetchable
}

impl PciDevice {
    pub fn new(bus: u8, device: u8, function: u8) -> Self {
        Self {
            bus,
            device,
            function,
            config: [0u8; CONFIG_SPACE_SIZE],
            bar_sizes: [0; NUM_BARS],
            bar_type_bits: [0; NUM_BARS],
        }
    }

    pub fn set_u8(&mut self, offset: usize, value: u8) {
        self.config[offset] = value;
    }

    pub fn set_u16(&mut self, offset: usize, value: u16) {
        let bytes = value.to_le_bytes();
        self.config[offset] = bytes[0];
        self.config[offset + 1] = bytes[1];
    }

    pub fn set_u32(&mut self, offset: usize, value: u32) {
        let bytes = value.to_le_bytes();
        self.config[offset..offset + 4].copy_from_slice(&bytes);
    }

    /// Configure a BAR for the OS sizing protocol.  `index` is 0..5,
    /// `size` must be a power of 2 (or 0 to disable), `type_bits` is
    /// one of `bar::IO`, `bar::MEM32`, or `bar::MEM32_PREFETCH`.
    pub fn set_bar(&mut self, index: usize, size: u32, type_bits: u32) {
        assert!(index < NUM_BARS);
        assert!(size == 0 || size.is_power_of_two());
        self.bar_sizes[index] = size;
        self.bar_type_bits[index] = type_bits;
    }
}

static DEVICES: Mutex<Vec<PciDevice>> = Mutex::new(Vec::new());

/// CONFIG_ADDRESS register (port 0xCF8 as a u32).  Updated by
/// `config_address_write*`, consumed by `config_data_*`.
static CONFIG_ADDRESS: AtomicU32 = AtomicU32::new(0);

/// Add a device to the bus.  Call before the guest CPU starts so the
/// device is visible to firmware/OS PCI scans.
pub fn register_device(device: PciDevice) {
    DEVICES.lock().unwrap().push(device);
}

/// Reset the device registry.  Called once from `v86_devices::init`.
/// The default bus is empty; v86-component registers devices for the
/// active V86_MODE after this runs.
pub fn init() {
    let mut devs = DEVICES.lock().unwrap();
    devs.clear();
}

/// Build a generic host bridge PCI function.  Vendor / device IDs
/// are deliberately chosen to NOT match any SeaBIOS chipset profile
/// (PIIX/440FX/Q35), so SeaBIOS skips chipset-specific init that
/// would otherwise touch registers we haven't modeled.  The class
/// code is still 0x0600 (Bridge / Host bridge) so OSes that walk
/// the bus see a normal host bridge sitting at (0,0,0).
pub fn host_bridge() -> PciDevice {
    // Intel i440FX host bridge — vendor 0x8086, device 0x1237.
    // OVMF's AcpiTimerLib looks up the host-bridge PCI device ID to
    // determine the chipset's ACPI PM timer I/O base.  Reporting as
    // i440FX makes OVMF use the PIIX4 PM base (0x0608) which our
    // ACPI PM timer stub serves at port 0x0408.
    //
    // TODO: the PM base mismatch (PIIX4 uses 0x0608, we serve 0x0408)
    // may need fixing — OVMF reads the PM base from PIIX4 PCI config
    // space register 0x40 and may not use the hardcoded 0x0408.
    let mut hb = PciDevice::new(0, 0, 0);
    hb.set_u16(0x00, 0x8086); // vendor ID: Intel
    hb.set_u16(0x02, 0x1237); // device ID: i440FX
    hb.set_u16(0x04, 0x0006); // command: Memory + I/O space enabled
    hb.set_u16(0x06, 0x0000); // status
    hb.set_u8(0x08, 0x02); //    revision: 02 (matches QEMU)
    hb.set_u8(0x09, 0x00); //    programming interface
    hb.set_u8(0x0A, 0x00); //    subclass: host bridge
    hb.set_u8(0x0B, 0x06); //    base class: bridge
    hb.set_u8(0x0E, 0x00); //    header type: regular
    hb
}

/// Intel PIIX4 ISA bridge at PCI 0:1:0.  OVMF's Legacy8259Dxe and
/// PciBusDxe look for this device to set up PIC interrupt routing
/// (PIRQ registers at config offsets 0x60-0x63) and identify the
/// ISA/LPC bridge on the PCI bus.
pub fn piix4_isa_bridge() -> PciDevice {
    let mut d = PciDevice::new(0, 1, 0);
    d.set_u16(0x00, 0x8086); // vendor ID: Intel
    d.set_u16(0x02, 0x7110); // device ID: PIIX4 ISA (82371AB)
    d.set_u16(0x04, 0x0007); // command: I/O + Memory + BusMaster
    d.set_u8(0x08, 0x03); //    revision: 03
    d.set_u8(0x09, 0x00); //    programming interface
    d.set_u8(0x0A, 0x01); //    subclass: ISA bridge
    d.set_u8(0x0B, 0x06); //    base class: bridge
    d.set_u8(0x0E, 0x80); //    header type: multi-function
    // PIRQ routing registers (0x60-0x63): each maps a PIRQ line to
    // an ISA IRQ.  0x80 = disabled (no routing).  OVMF's Legacy8259
    // reads these to configure PIC routing.
    d.set_u8(0x60, 0x80); // PIRQA → disabled
    d.set_u8(0x61, 0x80); // PIRQB → disabled
    d.set_u8(0x62, 0x80); // PIRQC → disabled
    d.set_u8(0x63, 0x80); // PIRQD → disabled
    d
}

/// Intel PIIX4 IDE controller at PCI 0:1:1.  Required for OVMF's
/// IDE/ATA driver to find the disk controller.
pub fn piix4_ide() -> PciDevice {
    let mut d = PciDevice::new(0, 1, 1);
    d.set_u16(0x00, 0x8086); // vendor ID: Intel
    d.set_u16(0x02, 0x7111); // device ID: PIIX4 IDE (82371AB)
    d.set_u16(0x04, 0x0005); // command: I/O + BusMaster
    d.set_u8(0x08, 0x01); //    revision
    d.set_u8(0x09, 0x80); //    programming interface: legacy + native capable
    d.set_u8(0x0A, 0x01); //    subclass: IDE controller
    d.set_u8(0x0B, 0x01); //    base class: mass storage
    // BAR4: bus master I/O base (typically 0xC000, but unused for now)
    d.set_u32(0x20, 0xC001); // BAR4 I/O space
    d
}

/// Intel PIIX4 PM controller at PCI 0:1:3.  OVMF's AcpiTimerLib reads
/// config register 0x40 (PIIX4_PMBA) to find the ACPI PM I/O base,
/// then accesses the PM timer at PMBA + 8.  We pre-program PMBA to
/// 0xB000 (matching OVMF's PIIX4_PMBA_VALUE), and our ACPI PM timer
/// stubs in io.rs respond at 0xB008.
pub fn piix4_pm() -> PciDevice {
    let mut pm = PciDevice::new(0, 1, 3);
    pm.set_u16(0x00, 0x8086); // vendor ID: Intel
    pm.set_u16(0x02, 0x7113); // device ID: PIIX4 ACPI (82371AB/EB)
    pm.set_u16(0x04, 0x0001); // command: I/O space enabled
    pm.set_u8(0x08, 0x03); //    revision: 03
    pm.set_u8(0x09, 0x00); //    programming interface
    pm.set_u8(0x0A, 0x80); //    subclass: other bridge (0x80)
    pm.set_u8(0x0B, 0x06); //    base class: bridge
    // Register 0x40: PIIX4 PM Base Address — OVMF reads this to
    // find the ACPI PM I/O range.  Set to 0xB001 (bit 0 = I/O space
    // indicator, base = 0xB000).
    pm.set_u32(0x40, 0xB001);
    // Register 0x80 (PMREGMISC): bit 0 = PMIOSE (PM I/O space enable).
    pm.set_u8(0x80, 0x01);
    pm
}

/// Test device used by `V86_MODE=pcitest`.  Vendor:device IDs are the
/// ASCII bytes for "PCI!" (vendor 0x4350 = "PC", device 0x2149 = "I!").
/// Reading the first 4 bytes of config space therefore yields the
/// printable byte sequence `P`, `C`, `I`, `!` — the test payload
/// streams those to the host stderr so a successful run prints
/// "PCI!" in well under a second.
pub fn test_device() -> PciDevice {
    let mut d = PciDevice::new(0, 0, 0);
    d.set_u16(0x00, 0x4350); // vendor ID = "PC" (LE bytes 0x50 0x43)
    d.set_u16(0x02, 0x2149); // device ID = "I!" (LE bytes 0x49 0x21)
    d
}

// ---- CONFIG_ADDRESS (port 0xCF8) ------------------------------------------

pub fn config_address_read32() -> u32 {
    CONFIG_ADDRESS.load(Ordering::Relaxed)
}

pub fn config_address_write32(value: u32) {
    CONFIG_ADDRESS.store(value, Ordering::Relaxed);
}

pub fn config_address_read8(byte_offset: u8) -> u8 {
    let addr = CONFIG_ADDRESS.load(Ordering::Relaxed);
    ((addr >> ((byte_offset & 3) * 8)) & 0xFF) as u8
}

pub fn config_address_write8(byte_offset: u8, value: u8) {
    let shift = (byte_offset & 3) * 8;
    let mask = !(0xFFu32 << shift);
    let cur = CONFIG_ADDRESS.load(Ordering::Relaxed);
    CONFIG_ADDRESS.store((cur & mask) | ((value as u32) << shift), Ordering::Relaxed);
}

pub fn config_address_read16(byte_offset: u8) -> u16 {
    let lo = config_address_read8(byte_offset);
    let hi = config_address_read8(byte_offset + 1);
    (lo as u16) | ((hi as u16) << 8)
}

pub fn config_address_write16(byte_offset: u8, value: u16) {
    config_address_write8(byte_offset, (value & 0xFF) as u8);
    config_address_write8(byte_offset + 1, (value >> 8) as u8);
}

// ---- CONFIG_DATA (ports 0xCFC..0xCFF) ------------------------------------

/// Decode the current CONFIG_ADDRESS into (bus, device, function,
/// register_byte).  Returns None if the enable bit is clear.
fn current_target(byte_offset_within_dword: u8) -> Option<(u8, u8, u8, usize)> {
    let addr = CONFIG_ADDRESS.load(Ordering::Relaxed);
    if addr & 0x8000_0000 == 0 {
        return None;
    }
    let bus = ((addr >> 16) & 0xFF) as u8;
    let device = ((addr >> 11) & 0x1F) as u8;
    let function = ((addr >> 8) & 0x07) as u8;
    let register = ((addr & 0xFC) as usize) + (byte_offset_within_dword as usize);
    Some((bus, device, function, register))
}

fn read_byte(bus: u8, device: u8, function: u8, reg: usize) -> u8 {
    let devices = DEVICES.lock().unwrap();
    for d in devices.iter() {
        if d.bus == bus && d.device == device && d.function == function {
            // BAR0..BAR5 occupy config-space offsets 0x10..0x27.
            // Apply the size-mask + type-bits convention so the OS-side
            // BAR sizing protocol works.
            if (0x10..0x28).contains(&reg) {
                let bar_index = (reg - 0x10) / 4;
                let byte_in_bar = reg & 3;
                let stored_bytes = [
                    d.config[0x10 + bar_index * 4],
                    d.config[0x10 + bar_index * 4 + 1],
                    d.config[0x10 + bar_index * 4 + 2],
                    d.config[0x10 + bar_index * 4 + 3],
                ];
                let stored = u32::from_le_bytes(stored_bytes);
                let masked = if d.bar_sizes[bar_index] == 0 {
                    0u32
                } else {
                    let size_mask = !(d.bar_sizes[bar_index] - 1);
                    (stored & size_mask) | d.bar_type_bits[bar_index]
                };
                return masked.to_le_bytes()[byte_in_bar];
            }
            return *d.config.get(reg).unwrap_or(&0xFF);
        }
    }
    0xFF
}

fn write_byte(bus: u8, device: u8, function: u8, reg: usize, value: u8) {
    let mut devices = DEVICES.lock().unwrap();
    for d in devices.iter_mut() {
        if d.bus == bus && d.device == device && d.function == function {
            if let Some(slot) = d.config.get_mut(reg) {
                *slot = value;
            }
            return;
        }
    }
}

pub fn config_data_read8(byte_offset: u8) -> u8 {
    let Some((bus, device, function, reg)) = current_target(byte_offset) else {
        return 0xFF;
    };
    read_byte(bus, device, function, reg)
}

pub fn config_data_read16(byte_offset: u8) -> u16 {
    let lo = config_data_read8(byte_offset);
    let hi = config_data_read8(byte_offset + 1);
    (lo as u16) | ((hi as u16) << 8)
}

pub fn config_data_read32() -> u32 {
    (config_data_read8(0) as u32)
        | ((config_data_read8(1) as u32) << 8)
        | ((config_data_read8(2) as u32) << 16)
        | ((config_data_read8(3) as u32) << 24)
}

pub fn config_data_write8(byte_offset: u8, value: u8) {
    let Some((bus, device, function, reg)) = current_target(byte_offset) else {
        return;
    };
    write_byte(bus, device, function, reg, value);
}

pub fn config_data_write16(byte_offset: u8, value: u16) {
    config_data_write8(byte_offset, (value & 0xFF) as u8);
    config_data_write8(byte_offset + 1, (value >> 8) as u8);
}

pub fn config_data_write32(value: u32) {
    config_data_write8(0, (value & 0xFF) as u8);
    config_data_write8(1, ((value >> 8) & 0xFF) as u8);
    config_data_write8(2, ((value >> 16) & 0xFF) as u8);
    config_data_write8(3, ((value >> 24) & 0xFF) as u8);
}

pub const PCI_SERIALIZATION_VERSION: u32 = 1;

/// Save PCI bus state: version(4) + CONFIG_ADDRESS(4) +
/// device_count(4) + per-device: bus(1) + device(1) + function(1)
/// + config(256) + bar_sizes(24) + bar_type_bits(24) = 307 each.
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    let devices = DEVICES.lock().unwrap();
    writer.write_all(&PCI_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&CONFIG_ADDRESS.load(core::sync::atomic::Ordering::Relaxed).to_le_bytes())?;
    let count = devices.len() as u32;
    writer.write_all(&count.to_le_bytes())?;
    for dev in devices.iter() {
        writer.write_all(&[dev.bus, dev.device, dev.function])?;
        writer.write_all(&dev.config)?;
        for s in &dev.bar_sizes {
            writer.write_all(&s.to_le_bytes())?;
        }
        for t in &dev.bar_type_bits {
            writer.write_all(&t.to_le_bytes())?;
        }
    }
    Ok(())
}

pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut buf4 = [0u8; 4];
    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != PCI_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("PCI version mismatch: expected {}, found {}", PCI_SERIALIZATION_VERSION, ver),
        ));
    }
    reader.read_exact(&mut buf4)?;
    CONFIG_ADDRESS.store(u32::from_le_bytes(buf4), core::sync::atomic::Ordering::Relaxed);
    reader.read_exact(&mut buf4)?;
    let count = u32::from_le_bytes(buf4) as usize;
    let mut devices = Vec::with_capacity(count);
    for _ in 0..count {
        let mut bdf = [0u8; 3];
        reader.read_exact(&mut bdf)?;
        let mut config = [0u8; 256];
        reader.read_exact(&mut config)?;
        let mut bar_sizes = [0u32; 6];
        for s in &mut bar_sizes {
            reader.read_exact(&mut buf4)?;
            *s = u32::from_le_bytes(buf4);
        }
        let mut bar_type_bits = [0u32; 6];
        for t in &mut bar_type_bits {
            reader.read_exact(&mut buf4)?;
            *t = u32::from_le_bytes(buf4);
        }
        devices.push(PciDevice {
            bus: bdf[0],
            device: bdf[1],
            function: bdf[2],
            config,
            bar_sizes,
            bar_type_bits,
        });
    }
    *DEVICES.lock().unwrap() = devices;
    Ok(())
}
