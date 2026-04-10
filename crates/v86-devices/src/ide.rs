//! Minimal ATA PIO controller for the primary IDE channel.
//!
//! Master drive only; slave always reads back as "no device". This is the
//! smallest subset of the ATA task-file interface that still lets SeaBIOS
//! detect a hard drive, read the MBR via int 13h, and jump to the boot
//! code at 0x0000:0x7C00. The disk itself is a single embedded 512-byte
//! boot sector; all other LBAs return zeroes.
//!
//! Implemented commands:
//!   * 0xEC  IDENTIFY DEVICE
//!   * 0x20  READ SECTORS (LBA28)
//!   * 0x90  EXECUTE DEVICE DIAGNOSTIC  (no-op success)
//!   * 0x91  INITIALIZE DEVICE PARAMETERS  (no-op success)
//!   * 0xC6  SET MULTIPLE MODE  (no-op success)
//!   * 0xEF  SET FEATURES  (no-op success)
//!   * 0xE7  FLUSH CACHE  (no-op success)
//!
//! Anything else sets ERR + ABRT.  No IRQ delivery; commands complete
//! synchronously so SeaBIOS's polling loop always succeeds.

use std::sync::Mutex;

// ---- Status register bits --------------------------------------------------
const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_DSC: u8 = 0x10;
const ST_DRDY: u8 = 0x40;

/// Idle-and-ready: ATA software sees this when the drive is happy.
const IDLE_STATUS: u8 = ST_DRDY | ST_DSC; // 0x50
/// Data ready in the PIO buffer for the host to read.
const DRQ_STATUS: u8 = ST_DRDY | ST_DSC | ST_DRQ; // 0x58
/// Command failed with ABRT in error register.
const ERR_STATUS: u8 = ST_DRDY | ST_DSC | ST_ERR;

// ---- Disk geometry ---------------------------------------------------------
const HEADS: u32 = 16;
const SECTORS_PER_TRACK: u32 = 63;
const CYLINDERS: u32 = 2;
/// Total user-addressable sectors.  Tiny, but enough for a boot sector
/// plus scratch space.
const TOTAL_SECTORS: u32 = HEADS * SECTORS_PER_TRACK * CYLINDERS; // 2016

const SECTOR_BYTES: usize = 512;
const SECTOR_WORDS: usize = 256;

/// 512-byte hand-crafted MBR: prints "Booted from disk!\n" to port 0xE9
/// and then triggers a CF9 reset. Hand-assembled, 16-bit real mode at
/// load address 0x7C00.
///
/// ```text
///   BE 15 7C     mov  si, 0x7C15     ; msg
/// .loop:
///   AC           lodsb
///   84 C0        test al, al
///   74 04        jz   .done
///   E6 E9        out  0xE9, al
///   EB F7        jmp  .loop
/// .done:
///   BA F9 0C     mov  dx, 0x0CF9
///   B0 06        mov  al, 0x06
///   EE           out  dx, al         ; sets RESET_REQUESTED + in_hlt
///   F4           hlt
///   EB FD        jmp  $
/// msg: "Booted from disk!\n\0"
/// ```
const BOOT_SECTOR: [u8; SECTOR_BYTES] = {
    let mut s = [0u8; SECTOR_BYTES];
    let code: [u8; 21] = [
        0xBE, 0x15, 0x7C, // mov si, 0x7C15
        0xAC, // lodsb
        0x84, 0xC0, // test al, al
        0x74, 0x04, // jz .done
        0xE6, 0xE9, // out 0xE9, al
        0xEB, 0xF7, // jmp .loop
        0xBA, 0xF9, 0x0C, // mov dx, 0x0CF9
        0xB0, 0x06, // mov al, 6
        0xEE, // out dx, al
        0xF4, // hlt
        0xEB, 0xFD, // jmp $
    ];
    let mut i = 0;
    while i < code.len() {
        s[i] = code[i];
        i += 1;
    }
    // Message at offset 0x15 (matches the mov si, 0x7C15 above)
    let msg: &[u8] = b"Booted from disk!\n";
    let mut j = 0;
    while j < msg.len() {
        s[0x15 + j] = msg[j];
        j += 1;
    }
    // Boot signature
    s[510] = 0x55;
    s[511] = 0xAA;
    s
};

// ---- Controller state ------------------------------------------------------
struct Ide {
    // Task-file registers
    features: u8,
    sector_count: u8,
    lba_low: u8,
    lba_mid: u8,
    lba_high: u8,
    drive_head: u8, // bit 4 = drive select (0 = master, 1 = slave)
    status: u8,
    error: u8,

    // PIO data buffer (host reads sector/identify data from here)
    buffer: [u8; SECTOR_BYTES],
    buffer_pos: usize,
    buffer_len: usize,

    // Active READ SECTORS state
    current_lba: u32,
    sectors_left: u32,
}

static IDE: Mutex<Ide> = Mutex::new(Ide {
    features: 0,
    sector_count: 0,
    lba_low: 0,
    lba_mid: 0,
    lba_high: 0,
    drive_head: 0xA0, // bits 7 and 5 are fixed-1 in LBA mode
    status: IDLE_STATUS,
    error: 0,
    buffer: [0u8; SECTOR_BYTES],
    buffer_pos: 0,
    buffer_len: 0,
    current_lba: 0,
    sectors_left: 0,
});

fn is_master(drive_head: u8) -> bool {
    (drive_head & 0x10) == 0
}

// ---- Port read/write entry points -----------------------------------------

pub fn read8(port: u16) -> u8 {
    let mut ide = IDE.lock().unwrap();
    match port {
        0x1F0 => {
            if ide.buffer_pos < ide.buffer_len {
                let b = ide.buffer[ide.buffer_pos];
                ide.buffer_pos += 1;
                maybe_advance(&mut ide);
                b
            } else {
                0xFF
            }
        }
        0x1F1 => ide.error,
        0x1F2 => ide.sector_count,
        0x1F3 => ide.lba_low,
        0x1F4 => ide.lba_mid,
        0x1F5 => ide.lba_high,
        0x1F6 => ide.drive_head,
        0x1F7 | 0x3F6 => {
            if is_master(ide.drive_head) {
                ide.status
            } else {
                0
            }
        }
        _ => 0xFF,
    }
}

pub fn read16(port: u16) -> u16 {
    if port != 0x1F0 {
        return 0xFFFF;
    }
    let mut ide = IDE.lock().unwrap();
    if ide.buffer_pos + 2 <= ide.buffer_len {
        let lo = ide.buffer[ide.buffer_pos] as u16;
        let hi = ide.buffer[ide.buffer_pos + 1] as u16;
        ide.buffer_pos += 2;
        let word = lo | (hi << 8);
        maybe_advance(&mut ide);
        word
    } else {
        0xFFFF
    }
}

pub fn read32(port: u16) -> u32 {
    if port != 0x1F0 {
        return 0xFFFF_FFFF;
    }
    let mut ide = IDE.lock().unwrap();
    if ide.buffer_pos + 4 <= ide.buffer_len {
        let b0 = ide.buffer[ide.buffer_pos] as u32;
        let b1 = ide.buffer[ide.buffer_pos + 1] as u32;
        let b2 = ide.buffer[ide.buffer_pos + 2] as u32;
        let b3 = ide.buffer[ide.buffer_pos + 3] as u32;
        ide.buffer_pos += 4;
        let dword = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
        maybe_advance(&mut ide);
        dword
    } else {
        0xFFFF_FFFF
    }
}

pub fn write8(port: u16, value: u8) {
    let mut ide = IDE.lock().unwrap();
    match port {
        0x1F0 => {} // data writes ignored (no write support)
        0x1F1 => ide.features = value,
        0x1F2 => ide.sector_count = value,
        0x1F3 => ide.lba_low = value,
        0x1F4 => ide.lba_mid = value,
        0x1F5 => ide.lba_high = value,
        0x1F6 => ide.drive_head = value,
        0x1F7 => execute_command(&mut ide, value),
        0x3F6 => {} // device control — srst / nIEN, ignored
        _ => {}
    }
}

// ---- Command dispatch ------------------------------------------------------

fn execute_command(ide: &mut Ide, cmd: u8) {
    if !is_master(ide.drive_head) {
        ide.status = 0;
        ide.error = 0x04;
        return;
    }
    ide.error = 0;
    match cmd {
        0xEC => {
            // IDENTIFY DEVICE
            fill_identify_into(&mut ide.buffer);
            ide.buffer_pos = 0;
            ide.buffer_len = SECTOR_BYTES;
            ide.sectors_left = 0;
            ide.status = DRQ_STATUS;
        }
        0x20 => {
            // READ SECTORS (LBA28)
            let lba = compute_lba28(ide);
            let count = if ide.sector_count == 0 {
                256
            } else {
                ide.sector_count as u32
            };
            ide.current_lba = lba;
            ide.sectors_left = count;
            load_next_sector(ide);
        }
        0x90 | 0x91 | 0xC6 | 0xE7 | 0xEF => {
            // Accepted no-ops: diagnostic, init-params, set-multiple,
            // flush-cache, set-features.
            ide.status = IDLE_STATUS;
        }
        0xA1 => {
            // IDENTIFY PACKET DEVICE — SeaBIOS probes for ATAPI devices.
            // We're pure ATA, so respond with ABRT so it moves on.
            ide.status = ERR_STATUS;
            ide.error = 0x04;
        }
        _ => {
            eprintln!("v86 ide: unsupported command 0x{:02x}", cmd);
            ide.status = ERR_STATUS;
            ide.error = 0x04; // ABRT
        }
    }
}

fn compute_lba28(ide: &Ide) -> u32 {
    (ide.lba_low as u32)
        | ((ide.lba_mid as u32) << 8)
        | ((ide.lba_high as u32) << 16)
        | (((ide.drive_head & 0x0F) as u32) << 24)
}

fn load_next_sector(ide: &mut Ide) {
    if ide.sectors_left == 0 {
        ide.status = IDLE_STATUS;
        ide.buffer_pos = 0;
        ide.buffer_len = 0;
        return;
    }
    read_disk_sector(ide.current_lba, &mut ide.buffer);
    ide.buffer_pos = 0;
    ide.buffer_len = SECTOR_BYTES;
    ide.current_lba = ide.current_lba.wrapping_add(1);
    ide.sectors_left -= 1;
    ide.status = DRQ_STATUS;
}

fn maybe_advance(ide: &mut Ide) {
    if ide.buffer_pos >= ide.buffer_len {
        if ide.sectors_left > 0 {
            load_next_sector(ide);
        } else {
            ide.status = IDLE_STATUS;
            ide.buffer_len = 0;
            ide.buffer_pos = 0;
        }
    }
}

fn read_disk_sector(lba: u32, buf: &mut [u8; SECTOR_BYTES]) {
    *buf = [0u8; SECTOR_BYTES];
    if lba == 0 {
        *buf = BOOT_SECTOR;
    }
    // All other sectors read as zeroes.
}

// ---- IDENTIFY DEVICE payload ----------------------------------------------

fn fill_identify_into(buf: &mut [u8; SECTOR_BYTES]) {
    let mut data = [0u16; SECTOR_WORDS];
    data[0] = 0x0040; // general config: non-removable, ATA
    data[1] = CYLINDERS as u16;
    data[3] = HEADS as u16;
    data[6] = SECTORS_PER_TRACK as u16;
    put_ata_string(&mut data, 10, 10, b"V86-DISK-0001       ");
    put_ata_string(&mut data, 23, 4, b"1.0     ");
    put_ata_string(
        &mut data,
        27,
        20,
        b"v86 wasip2 virtual disk                 ",
    );
    data[47] = 0x8001; // high byte 0x80 mandatory; low byte = max sectors/int
    data[49] = 0x0200; // capabilities: LBA supported
    data[53] = 0x0001; // words 54-58 are valid
    data[54] = CYLINDERS as u16;
    data[55] = HEADS as u16;
    data[56] = SECTORS_PER_TRACK as u16;
    data[57] = (TOTAL_SECTORS & 0xFFFF) as u16;
    data[58] = (TOTAL_SECTORS >> 16) as u16;
    data[60] = (TOTAL_SECTORS & 0xFFFF) as u16;
    data[61] = (TOTAL_SECTORS >> 16) as u16;

    for (i, w) in data.iter().enumerate() {
        buf[i * 2] = *w as u8;
        buf[i * 2 + 1] = (*w >> 8) as u8;
    }
}

/// Write an ASCII string into the IDENTIFY block with ATA's byte-swapped
/// word layout: byte 0 of the word holds the *second* character, byte 1
/// holds the *first*. This matches the JS reference in vendor/v86/src/ide.js.
fn put_ata_string(data: &mut [u16], ofs: usize, len_words: usize, src: &[u8]) {
    for i in 0..len_words {
        let a = *src.get(i * 2).unwrap_or(&b' ');
        let b = *src.get(i * 2 + 1).unwrap_or(&b' ');
        data[ofs + i] = ((a as u16) << 8) | (b as u16);
    }
}
