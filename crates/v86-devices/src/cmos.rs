//! CMOS / RTC (ports 0x70 / 0x71).
//!
//! Minimum viable: an index register, a 128-byte RAM array pre-populated
//! with the fields SeaBIOS actually reads during POST (equipment byte,
//! floppy/disk type zeroes, base memory = 640 KiB, extended memory sizes
//! derived from GUEST_MEMORY_SIZE, century = 0x20). Time fields return
//! zeros — good enough to get past POST; the installed OS can read
//! wall-clock later via WASI clocks once that's wired up.

use std::sync::Mutex;

pub const CMOS_STATUS_A: u8 = 0x0A;
pub const CMOS_STATUS_B: u8 = 0x0B;
pub const CMOS_STATUS_C: u8 = 0x0C;
pub const CMOS_STATUS_D: u8 = 0x0D;
pub const CMOS_EQUIPMENT_INFO: u8 = 0x14;
pub const CMOS_MEM_BASE_LOW: u8 = 0x15;
pub const CMOS_MEM_BASE_HIGH: u8 = 0x16;
pub const CMOS_MEM_OLD_EXT_LOW: u8 = 0x17;
pub const CMOS_MEM_OLD_EXT_HIGH: u8 = 0x18;
pub const CMOS_MEM_EXTMEM_LOW: u8 = 0x30;
pub const CMOS_MEM_EXTMEM_HIGH: u8 = 0x31;
pub const CMOS_CENTURY: u8 = 0x32;
pub const CMOS_MEM_EXTMEM2_LOW: u8 = 0x34;
pub const CMOS_MEM_EXTMEM2_HIGH: u8 = 0x35;

struct Cmos {
    index: u8,
    data: [u8; 128],
}

static CMOS: Mutex<Cmos> = Mutex::new(Cmos {
    index: 0,
    data: [0; 128],
});

/// Initialize the CMOS RAM from the guest memory size. Called once from
/// v86-component before the CPU starts. Memory layout mirrors upstream
/// v86's fill_cmos in cpu.js.
pub fn init(guest_memory_size: u32) {
    let mut cmos = CMOS.lock().unwrap();

    // Base memory: always 640 KiB
    cmos.data[CMOS_MEM_BASE_LOW as usize] = 0x80;
    cmos.data[CMOS_MEM_BASE_HIGH as usize] = 0x02;

    // Legacy extended memory count: KiB above 1 MiB, capped at 0xFC00 (63 MiB)
    let ext_kib = ((guest_memory_size - 1024 * 1024) / 1024).min(0xFC00);
    cmos.data[CMOS_MEM_OLD_EXT_LOW as usize] = (ext_kib & 0xFF) as u8;
    cmos.data[CMOS_MEM_OLD_EXT_HIGH as usize] = (ext_kib >> 8) as u8;
    cmos.data[CMOS_MEM_EXTMEM_LOW as usize] = (ext_kib & 0xFF) as u8;
    cmos.data[CMOS_MEM_EXTMEM_HIGH as usize] = (ext_kib >> 8) as u8;

    // Extended memory above 16 MiB, in 64 KiB units
    let extmem2_64kb = if guest_memory_size > 16 * 1024 * 1024 {
        ((guest_memory_size - 16 * 1024 * 1024) / (64 * 1024)) as u16
    } else {
        0
    };
    cmos.data[CMOS_MEM_EXTMEM2_LOW as usize] = (extmem2_64kb & 0xFF) as u8;
    cmos.data[CMOS_MEM_EXTMEM2_HIGH as usize] = (extmem2_64kb >> 8) as u8;

    // Equipment byte: no floppy, color VGA, one serial port, one parallel port
    cmos.data[CMOS_EQUIPMENT_INFO as usize] = 0x2D;

    // Status registers: 26-bit divider (Status A), 24-hour binary mode (B),
    // interrupts cleared (C), battery OK (D=0x80).
    cmos.data[CMOS_STATUS_A as usize] = 0x26;
    cmos.data[CMOS_STATUS_B as usize] = 0x02;
    cmos.data[CMOS_STATUS_C as usize] = 0x00;
    cmos.data[CMOS_STATUS_D as usize] = 0x80;

    cmos.data[CMOS_CENTURY as usize] = 0x20; // century = 20 → year 20xx

    // Default RTC time: 2026-01-01 00:00:00 Thursday (BCD format).
    // PcRtcInit in OVMF validates the date and rejects all-zeros.
    cmos.data[0x00] = 0x00; // seconds
    cmos.data[0x02] = 0x00; // minutes
    cmos.data[0x04] = 0x00; // hours (24h BCD)
    cmos.data[0x06] = 0x04; // day of week (Thursday)
    cmos.data[0x07] = 0x01; // day of month
    cmos.data[0x08] = 0x01; // month
    cmos.data[0x09] = 0x26; // year (26 for 2026)
}

pub fn write_index(value: u8) {
    let mut cmos = CMOS.lock().unwrap();
    // Top bit (NMI disable) is ignored; low 7 bits are the register index
    cmos.index = value & 0x7F;
}

pub fn read_data() -> u8 {
    let cmos = CMOS.lock().unwrap();
    let val = cmos.data[cmos.index as usize];
    if cmos.index == CMOS_STATUS_D {
        // Vrt (Valid RAM and Time, bit 7) must always read as 1
        // regardless of what firmware wrote.  On real hardware
        // register D is read-only; OVMF writes 0x00 then reads
        // back and checks Vrt.
        val | 0x80
    } else {
        val
    }
}

pub fn write_data(value: u8) {
    let mut cmos = CMOS.lock().unwrap();
    let index = cmos.index as usize;
    cmos.data[index] = value;
}

pub const CMOS_SERIALIZATION_VERSION: u32 = 1;

/// Save CMOS state: version (4 bytes LE) + index (1 byte) +
/// data (128 bytes) = 133 bytes total.
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    let cmos = CMOS.lock().unwrap();
    writer.write_all(&CMOS_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[cmos.index])?;
    writer.write_all(&cmos.data)?;
    Ok(())
}

/// Restore CMOS state from a previously saved segment.
pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut ver = [0u8; 4];
    reader.read_exact(&mut ver)?;
    let ver = u32::from_le_bytes(ver);
    if ver != CMOS_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "CMOS serialization version mismatch: expected {}, found {}",
                CMOS_SERIALIZATION_VERSION, ver,
            ),
        ));
    }
    let mut index = [0u8; 1];
    reader.read_exact(&mut index)?;
    let mut data = [0u8; 128];
    reader.read_exact(&mut data)?;
    let mut cmos = CMOS.lock().unwrap();
    cmos.index = index[0];
    cmos.data = data;
    Ok(())
}
