//! Port I/O dispatch. Real devices handle the ports they own; everything
//! else drops into the access log (see `take_log`) so we can see what the
//! guest is trying to touch that we haven't implemented yet.

use std::sync::Mutex;

use v86_core::cpu::pic;

use crate::{clock, cmos, ide, ne2k_pci, pci, pit, stubs, uart, virtio};

#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum Width {
    Byte,
    Word,
    Dword,
}

#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum Dir {
    Read,
    Write,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub width: Width,
    pub dir: Dir,
    pub port: u16,
    pub count: u64,
    pub first_value_written: Option<u32>,
}

struct Log {
    entries: Vec<LogEntry>,
}

impl Log {
    const fn new() -> Self {
        Self { entries: Vec::new() }
    }

    fn record(&mut self, width: Width, dir: Dir, port: u16, value: Option<u32>) {
        if let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.width == width && e.dir == dir && e.port == port)
        {
            e.count += 1;
            return;
        }
        self.entries.push(LogEntry {
            width,
            dir,
            port,
            count: 1,
            first_value_written: value,
        });
    }
}

static LOG: Mutex<Log> = Mutex::new(Log::new());

pub fn take_log() -> Vec<LogEntry> {
    let mut guard = LOG.lock().unwrap();
    std::mem::take(&mut guard.entries)
}

fn log(width: Width, dir: Dir, port: u16, value: Option<u32>) {
    LOG.lock().unwrap().record(width, dir, port, value);
}

// ---- reads -----------------------------------------------------------------

pub fn read8(port: u16) -> u8 {
    match port {
        0x0020 => pic::port20_read() as u8,
        0x0021 => pic::port21_read() as u8,
        0x0040 => pit::read_counter(0, clock::now_ms()),
        0x0041 => pit::read_counter(1, clock::now_ms()),
        0x0042 => pit::read_counter(2, clock::now_ms()),
        0x0061 => pit::read_port_61(clock::now_ms()),
        0x0071 => cmos::read_data(),
        0x0092 => stubs::a20_read(),
        0x00A0 => pic::portA0_read() as u8,
        0x00A1 => pic::portA1_read() as u8,
        0x01F0..=0x01F7 | 0x03F6 => ide::read8(port),
        // Secondary IDE channel (0x170-0x177, 0x376) — return 0x00
        // for all reads so AtaBusDxe concludes "no device" cleanly.
        // Default 0xFF would set BSY=1 and the probe spins forever.
        0x0170..=0x0177 | 0x0376 => 0x00,
        0x03F8..=0x03FF => uart::read8(port),
        p if p >= ne2k_pci::IO_BASE && p < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            ne2k_pci::read8(p - ne2k_pci::IO_BASE)
        }
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_read8(p - virtio::VIRTIO_CONSOLE_IO_BASE)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_read8(p - virtio::VIRTIO_NET_IO_BASE)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_read8(p - virtio::VIRTIO_FS_IO_BASE)
        }
        0x04D0 => pic::port4D0_read() as u8,
        0x04D1 => pic::port4D1_read() as u8,
        0x0400..=0x0403 => stubs::acpi_pm1_read16(port - 0x0400) as u8,
        0x0408 => stubs::acpi_pm_timer_read32() as u8,
        0x0409 => (stubs::acpi_pm_timer_read32() >> 8) as u8,
        0x040A => (stubs::acpi_pm_timer_read32() >> 16) as u8,
        0x040B => (stubs::acpi_pm_timer_read32() >> 24) as u8,
        // PIIX4 PM I/O range (PMBA = 0xB000, programmed by OVMF).
        0xB000..=0xB003 => stubs::acpi_pm1_read16(port - 0xB000) as u8,
        0xB008 => stubs::acpi_pm_timer_read32() as u8,
        0xB009 => (stubs::acpi_pm_timer_read32() >> 8) as u8,
        0xB00A => (stubs::acpi_pm_timer_read32() >> 16) as u8,
        0xB00B => (stubs::acpi_pm_timer_read32() >> 24) as u8,
        0x0510 | 0x0511 => stubs::fwcfg_data_read8(),
        0x0CF8 => pci::config_address_read8(0),
        // 0x0CF9 stays mapped to reset control (chipset-level conflict).
        0x0CFA => pci::config_address_read8(2),
        0x0CFB => pci::config_address_read8(3),
        0x0CFC..=0x0CFF => pci::config_data_read8((port - 0x0CFC) as u8),
        _ => {
            log(Width::Byte, Dir::Read, port, None);
            0xFF
        }
    }
}

pub fn read16(port: u16) -> u16 {
    match port {
        0x01F0 => ide::read16(port),
        0x0CF8 => pci::config_address_read16(0),
        0x0CFA => pci::config_address_read16(2),
        0x0CFC => pci::config_data_read16(0),
        0x0CFE => pci::config_data_read16(2),
        p if p >= ne2k_pci::IO_BASE && p + 1 < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            let off = p - ne2k_pci::IO_BASE;
            if off == 0x10 {
                let lo = ne2k_pci::read8(off) as u16;
                let hi = ne2k_pci::read8(off) as u16;
                lo | (hi << 8)
            } else {
                let lo = ne2k_pci::read8(off) as u16;
                let hi = ne2k_pci::read8(off + 1) as u16;
                lo | (hi << 8)
            }
        }
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p + 1 < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_read16(p - virtio::VIRTIO_CONSOLE_IO_BASE)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p + 1 < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_read16(p - virtio::VIRTIO_NET_IO_BASE)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p + 1 < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_read16(p - virtio::VIRTIO_FS_IO_BASE)
        }
        _ => {
            log(Width::Word, Dir::Read, port, None);
            0xFFFF
        }
    }
}

pub fn read32(port: u16) -> u32 {
    match port {
        0x01F0 => ide::read32(port),
        0x0408 => stubs::acpi_pm_timer_read32(),
        0xB008 => stubs::acpi_pm_timer_read32(),
        0x0CF8 => pci::config_address_read32(),
        0x0CFC => pci::config_data_read32(),
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p + 3 < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_read32(p - virtio::VIRTIO_CONSOLE_IO_BASE)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p + 3 < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_read32(p - virtio::VIRTIO_NET_IO_BASE)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p + 3 < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_read32(p - virtio::VIRTIO_FS_IO_BASE)
        }
        p if p >= ne2k_pci::IO_BASE && p + 3 < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            let off = p - ne2k_pci::IO_BASE;
            if off == 0x10 {
                (ne2k_pci::read8(off) as u32)
                    | ((ne2k_pci::read8(off) as u32) << 8)
                    | ((ne2k_pci::read8(off) as u32) << 16)
                    | ((ne2k_pci::read8(off) as u32) << 24)
            } else {
                (ne2k_pci::read8(off) as u32)
                    | ((ne2k_pci::read8(off + 1) as u32) << 8)
                    | ((ne2k_pci::read8(off + 2) as u32) << 16)
                    | ((ne2k_pci::read8(off + 3) as u32) << 24)
            }
        }
        _ => {
            log(Width::Dword, Dir::Read, port, None);
            0xFFFF_FFFF
        }
    }
}

// ---- writes ----------------------------------------------------------------

pub fn write8(port: u16, value: u8) {
    match port {
        0x0020 => pic::port20_write(value),
        0x0021 => pic::port21_write(value),
        0x0040 => pit::write_counter(0, value, clock::now_ms()),
        0x0041 => pit::write_counter(1, value, clock::now_ms()),
        0x0042 => pit::write_counter(2, value, clock::now_ms()),
        0x0043 => pit::write_control(value, clock::now_ms()),
        0x0061 => pit::write_port_61(value),
        0x0070 => cmos::write_index(value),
        0x0071 => cmos::write_data(value),
        0x0080 => stubs::post_debug_write(value),
        0x01F0..=0x01F7 | 0x03F6 => ide::write8(port, value),
        0x0170..=0x0177 | 0x0376 => { /* secondary IDE: no device */ }
        0x03F8..=0x03FF => uart::write8(port, value),
        p if p >= ne2k_pci::IO_BASE && p < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            ne2k_pci::write8(p - ne2k_pci::IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_write8(p - virtio::VIRTIO_CONSOLE_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_write8(p - virtio::VIRTIO_NET_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_write8(p - virtio::VIRTIO_FS_IO_BASE, value)
        }
        0x00E9 => {
            // QEMU debug console: bytes written here are printed verbatim.
            // Handy for tiny test payloads to emit characters from the guest.
            eprint!("{}", value as char);
        }
        0x0400..=0x0404 => stubs::acpi_pm1_write16(port - 0x0400, value as u16),
        0xB000..=0xB00F => stubs::acpi_pm1_write16(port - 0xB000, value as u16),
        0x0092 => stubs::a20_write(value),
        0x0CF9 => stubs::reset_control_write(value),
        0x00A0 => pic::portA0_write(value),
        0x00A1 => pic::portA1_write(value),
        0x04D0 => pic::port4D0_write(value),
        0x04D1 => pic::port4D1_write(value),
        0x0510 | 0x0511 => stubs::fwcfg_select_write(value as u16),
        0x0CF8 => pci::config_address_write8(0, value),
        // 0x0CF9 stays mapped to reset control.
        0x0CFA => pci::config_address_write8(2, value),
        0x0CFB => pci::config_address_write8(3, value),
        0x0CFC..=0x0CFF => pci::config_data_write8((port - 0x0CFC) as u8, value),
        _ => log(Width::Byte, Dir::Write, port, Some(value as u32)),
    }
}

pub fn write16(port: u16, value: u16) {
    match port {
        0x0400 | 0x0402 | 0x0404 => stubs::acpi_pm1_write16(port - 0x0400, value),
        0x01F0 => {
            // IDE data port — stream both bytes into the PIO buffer.
            ide::write8(0x01F0, (value & 0xFF) as u8);
            ide::write8(0x01F0, (value >> 8) as u8);
        }
        0x0510 => stubs::fwcfg_select_write(value),
        0x0CF8 => pci::config_address_write16(0, value),
        0x0CFA => pci::config_address_write16(2, value),
        0x0CFC => pci::config_data_write16(0, value),
        0x0CFE => pci::config_data_write16(2, value),
        p if p >= ne2k_pci::IO_BASE && p + 1 < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            let off = p - ne2k_pci::IO_BASE;
            if off == 0x10 {
                ne2k_pci::write8(off, (value & 0xFF) as u8);
                ne2k_pci::write8(off, (value >> 8) as u8);
            } else {
                ne2k_pci::write8(off, (value & 0xFF) as u8);
                ne2k_pci::write8(off + 1, (value >> 8) as u8);
            }
        }
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p + 1 < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_write16(p - virtio::VIRTIO_CONSOLE_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p + 1 < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_write16(p - virtio::VIRTIO_NET_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p + 1 < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_write16(p - virtio::VIRTIO_FS_IO_BASE, value)
        }
        _ => log(Width::Word, Dir::Write, port, Some(value as u32)),
    }
}

pub fn write32(port: u16, value: u32) {
    match port {
        0x01F0 => {
            ide::write8(0x01F0, (value & 0xFF) as u8);
            ide::write8(0x01F0, ((value >> 8) & 0xFF) as u8);
            ide::write8(0x01F0, ((value >> 16) & 0xFF) as u8);
            ide::write8(0x01F0, (value >> 24) as u8);
        }
        0x0CF8 => pci::config_address_write32(value),
        0x0CFC => pci::config_data_write32(value),
        p if p >= virtio::VIRTIO_CONSOLE_IO_BASE && p + 3 < virtio::VIRTIO_CONSOLE_IO_BASE + virtio::VIRTIO_CONSOLE_IO_SIZE => {
            virtio::console_write32(p - virtio::VIRTIO_CONSOLE_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_NET_IO_BASE && p + 3 < virtio::VIRTIO_NET_IO_BASE + virtio::VIRTIO_NET_IO_SIZE => {
            virtio::net_write32(p - virtio::VIRTIO_NET_IO_BASE, value)
        }
        p if p >= virtio::VIRTIO_FS_IO_BASE && p + 3 < virtio::VIRTIO_FS_IO_BASE + virtio::VIRTIO_FS_IO_SIZE => {
            virtio::fs_write32(p - virtio::VIRTIO_FS_IO_BASE, value)
        }
        p if p >= ne2k_pci::IO_BASE && p + 3 < ne2k_pci::IO_BASE + ne2k_pci::IO_SIZE => {
            let off = p - ne2k_pci::IO_BASE;
            if off == 0x10 {
                // Data port FIFO — all 4 bytes go to offset 0x10.
                ne2k_pci::write8(off, (value & 0xFF) as u8);
                ne2k_pci::write8(off, ((value >> 8) & 0xFF) as u8);
                ne2k_pci::write8(off, ((value >> 16) & 0xFF) as u8);
                ne2k_pci::write8(off, ((value >> 24) & 0xFF) as u8);
            } else {
                ne2k_pci::write8(off, (value & 0xFF) as u8);
                ne2k_pci::write8(off + 1, ((value >> 8) & 0xFF) as u8);
                ne2k_pci::write8(off + 2, ((value >> 16) & 0xFF) as u8);
                ne2k_pci::write8(off + 3, ((value >> 24) & 0xFF) as u8);
            }
        }
        _ => log(Width::Dword, Dir::Write, port, Some(value)),
    }
}
