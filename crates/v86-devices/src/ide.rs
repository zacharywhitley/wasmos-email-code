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
//! IRQ 14 is asserted after command completion to support Linux's
//! interrupt-driven libata/PATA drivers.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use v86_core::cpu::pic;

/// Deferred IRQ — set by command execution, delivered on next tick().
static IRQ_PENDING: AtomicBool = AtomicBool::new(false);

/// Called from the main run loop (like pit::tick). Delivers any
/// pending IDE IRQ. This ensures the IRQ fires after the CPU
/// has returned from the port-write that issued the command.
pub fn tick() {
    if IRQ_PENDING.swap(false, Ordering::Relaxed) {
        // IRQ 14 is on the slave PIC (IRQs 8-15).
        // Slave IRQ 14 = slave line 6.
        // For the slave to deliver, master IRQ 2 (cascade) must be unmasked.
        static IRQ_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = IRQ_COUNT.fetch_add(1, Ordering::Relaxed);
        if count < 5 {
            eprintln!(
                "v86 ide: IRQ14 #{} slave: irr={:#04x} imr={:#04x} isr={:#04x} | master: irr={:#04x} imr={:#04x} isr={:#04x}",
                count,
                pic::diag_slave_irr(), pic::diag_slave_imr(), pic::diag_slave_isr(),
                pic::diag_master_irr(), pic::diag_master_imr(), pic::diag_master_isr(),
            );
        }
        // Edge-trigger: clear then set so the PIC's edge detector
        // sees a rising edge even if the line was already asserted.
        pic::clear_irq(14);
        pic::set_irq(14);
    }
}

/// Queue an IRQ for delivery on next tick (deferred).
fn queue_irq() {
    IRQ_PENDING.store(true, Ordering::Relaxed);
}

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
//
// LBA mode means CHS values mostly don't matter, but the IDENTIFY block
// still has fields for them.  We pick fixed heads/spt and derive
// cylinders from the actual disk size at install time.
const HEADS: u32 = 16;
const SECTORS_PER_TRACK: u32 = 63;

const SECTOR_BYTES: usize = 512;
const SECTOR_WORDS: usize = 256;

/// Block device trait for IDE disk backing.
///
/// The storage boundary exposes this interface; the IDE controller
/// only does sector reads/writes/size queries through it.
pub trait IdeBlockDevice: Send {
    fn size_bytes(&self) -> u64;
    fn read_sector(&self, lba: u32, buf: &mut [u8; SECTOR_BYTES]);
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]);
    fn flush(&mut self) {}
    fn as_bytes(&self) -> Option<&[u8]> { None }
}

/// Default in-memory disk backing (backward compatible).
struct VecDisk(Vec<u8>);

impl IdeBlockDevice for VecDisk {
    fn size_bytes(&self) -> u64 { self.0.len() as u64 }
    fn read_sector(&self, lba: u32, buf: &mut [u8; SECTOR_BYTES]) {
        let offset = (lba as usize) * SECTOR_BYTES;
        if offset + SECTOR_BYTES <= self.0.len() {
            buf.copy_from_slice(&self.0[offset..offset + SECTOR_BYTES]);
        } else {
            *buf = [0u8; SECTOR_BYTES];
        }
    }
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) {
        let offset = (lba as usize) * SECTOR_BYTES;
        if offset + SECTOR_BYTES <= self.0.len() {
            self.0[offset..offset + SECTOR_BYTES].copy_from_slice(data);
        }
    }
    fn as_bytes(&self) -> Option<&[u8]> { Some(&self.0) }
}

/// Primary (master) disk — drive 0.
static DISK: Mutex<Option<Box<dyn IdeBlockDevice>>> = Mutex::new(None);
/// Secondary (slave) disk — drive 1.
static DISK_SLAVE: Mutex<Option<Box<dyn IdeBlockDevice>>> = Mutex::new(None);

/// Public accessor for the total sector count (master).
pub fn total_sectors() -> u32 { disk_total_sectors() }

fn disk_total_sectors() -> u32 {
    let disk = DISK.lock().unwrap();
    disk.as_ref().map(|d| (d.size_bytes() / SECTOR_BYTES as u64) as u32).unwrap_or(0)
}

fn slave_total_sectors() -> u32 {
    let disk = DISK_SLAVE.lock().unwrap();
    disk.as_ref().map(|d| (d.size_bytes() / SECTOR_BYTES as u64) as u32).unwrap_or(0)
}

fn disk_cylinders() -> u32 {
    let total = disk_total_sectors();
    if total == 0 {
        0
    } else {
        let denom = HEADS * SECTORS_PER_TRACK;
        (total + denom - 1) / denom
    }
}

/// Install a disk image (backward-compatible Vec<u8> path).
pub fn install_disk(bytes: Vec<u8>) {
    eprintln!("v86 ide: install_disk(VecDisk) {} bytes — OVERWRITING any previous device", bytes.len());
    let mut disk = DISK.lock().unwrap();
    *disk = Some(Box::new(VecDisk(bytes)));
}

/// Install a block device as the IDE disk backing.
/// This is the storage boundary integration point.
/// Flush all IDE disks' backing stores to host storage.
/// Call on session terminate to ensure writes are persisted.
pub fn flush_disk() {
    {
        let mut disk = DISK.lock().unwrap();
        if let Some(dev) = disk.as_mut() {
            dev.flush();
        }
    }
    {
        let mut disk = DISK_SLAVE.lock().unwrap();
        if let Some(dev) = disk.as_mut() {
            dev.flush();
        }
    }
}

pub fn install_block_device(dev: Box<dyn IdeBlockDevice>) {
    let mut disk = DISK.lock().unwrap();
    *disk = Some(dev);
}

/// Install a block device as the slave (drive 1).
pub fn install_slave_device(dev: Box<dyn IdeBlockDevice>) {
    let mut disk = DISK_SLAVE.lock().unwrap();
    *disk = Some(dev);
}

/// How many drives are installed.
pub fn drive_count() -> u32 {
    let m = DISK.lock().unwrap().is_some() as u32;
    let s = DISK_SLAVE.lock().unwrap().is_some() as u32;
    m + s
}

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
            if is_master(ide.drive_head) || DISK_SLAVE.lock().unwrap().is_some() {
                ide.status
            } else {
                0 // no slave installed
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
        0x1F0 => {
            // Data write — during WRITE SECTORS the host streams
            // bytes into the PIO buffer.  When the buffer is full
            // we flush it to the disk image and either load the
            // next sector or finish.
            if ide.buffer_pos < ide.buffer_len && ide.sectors_left > 0 {
                let pos = ide.buffer_pos;
                ide.buffer[pos] = value;
                ide.buffer_pos += 1;
                if ide.buffer_pos >= ide.buffer_len {
                    flush_write_buffer(&mut ide);
                }
            }
        }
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

/// Get the active disk (master or slave) based on drive_head selection.
fn active_disk() -> &'static Mutex<Option<Box<dyn IdeBlockDevice>>> {
    let ide = IDE.lock().unwrap();
    if is_master(ide.drive_head) { &DISK } else { &DISK_SLAVE }
}

fn execute_command(ide: &mut Ide, cmd: u8) {
    let is_slave = !is_master(ide.drive_head);
    if is_slave && DISK_SLAVE.lock().unwrap().is_none() {
        // No slave drive installed — report absent.
        ide.status = 0;
        ide.error = 0x04;
        return;
    }
    if !is_slave && DISK.lock().unwrap().is_none() {
        // No master drive installed.
        ide.status = 0;
        ide.error = 0x04;
        return;
    }
    // Log all commands for debugging
    static CMD_LOG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let cl = CMD_LOG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if cl < 20 { eprintln!("v86 ide: cmd=0x{:02x} lba={} count={}", cmd, compute_lba28(ide), ide.sector_count); }
    ide.error = 0;
    match cmd {
        0xEC => {
            // IDENTIFY DEVICE
            fill_identify_into(&mut ide.buffer, is_slave);
            ide.buffer_pos = 0;
            ide.buffer_len = SECTOR_BYTES;
            ide.sectors_left = 0;
            // After IDENTIFY, the signature bytes in cylinder low/high
            // should read as 0x00/0x00 for an ATA device.
            ide.lba_low = 0x01;
            ide.lba_mid = 0x00;
            ide.lba_high = 0x00;
            ide.sector_count = 0x01;
            ide.status = DRQ_STATUS;
            queue_irq();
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
        0x30 => {
            // WRITE SECTORS (LBA28).
            eprintln!("v86 ide: WRITE SECTORS lba={} count={}", compute_lba28(ide), ide.sector_count);
            let lba = compute_lba28(ide);
            let count = if ide.sector_count == 0 {
                256
            } else {
                ide.sector_count as u32
            };
            ide.current_lba = lba;
            ide.sectors_left = count;
            ide.buffer_pos = 0;
            ide.buffer_len = SECTOR_BYTES;
            ide.status = DRQ_STATUS; // host may now push data bytes
        }
        0x90 => {
            // EXECUTE DEVICE DIAGNOSTIC.
            ide.error = 0x01;
            ide.sector_count = 0x01;
            ide.lba_low = 0x01;
            ide.lba_mid = 0x00;
            ide.lba_high = 0x00;
            ide.drive_head = 0xA0;
            ide.status = IDLE_STATUS;
            queue_irq();
        }
        0xE7 => {
            // FLUSH CACHE — flush the selected drive.
            {
                let target = if is_slave { &DISK_SLAVE } else { &DISK };
                let mut disk = target.lock().unwrap();
                if let Some(dev) = disk.as_mut() {
                    dev.flush();
                }
            }
            ide.status = IDLE_STATUS;
            queue_irq();
        }
        0xC4 => {
            // READ MULTIPLE — same as READ SECTORS for single-sector transfers.
            let lba = compute_lba28(ide);
            let count = if ide.sector_count == 0 { 256 } else { ide.sector_count as u32 };
            ide.current_lba = lba;
            ide.sectors_left = count;
            load_next_sector(ide);
        }
        0xC5 => {
            // WRITE MULTIPLE — same as WRITE SECTORS for single-sector transfers.
            let lba = compute_lba28(ide);
            let count = if ide.sector_count == 0 { 256 } else { ide.sector_count as u32 };
            ide.current_lba = lba;
            ide.sectors_left = count;
            ide.buffer_pos = 0;
            ide.buffer_len = SECTOR_BYTES;
            ide.status = DRQ_STATUS;
        }
        0x91 | 0xC6 | 0xEF => {
            // Accepted no-ops: init-params, set-multiple, set-features.
            ide.status = IDLE_STATUS;
            queue_irq();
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
        queue_irq(); // transfer complete
        return;
    }
    read_disk_sector(ide.current_lba, &mut ide.buffer, !is_master(ide.drive_head));
    ide.buffer_pos = 0;
    ide.buffer_len = SECTOR_BYTES;
    ide.current_lba = ide.current_lba.wrapping_add(1);
    ide.sectors_left -= 1;
    ide.status = DRQ_STATUS;
    queue_irq(); // sector ready
}

fn maybe_advance(ide: &mut Ide) {
    if ide.buffer_pos >= ide.buffer_len {
        if ide.sectors_left > 0 {
            load_next_sector(ide);
        } else {
            ide.status = IDLE_STATUS;
            ide.buffer_len = 0;
            ide.buffer_pos = 0;
            queue_irq(); // all done
        }
    }
}

fn flush_write_buffer(ide: &mut Ide) {
    let slave = !is_master(ide.drive_head);
    {
        let target = if slave { &DISK_SLAVE } else { &DISK };
        let mut disk = target.lock().unwrap();
        if let Some(dev) = disk.as_mut() {
            static WC: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let c = WC.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if c < 3 { eprintln!("v86 ide: flush_write_buffer lba={} (write #{})", ide.current_lba, c); }
            let mut sector = [0u8; SECTOR_BYTES];
            sector.copy_from_slice(&ide.buffer);
            dev.write_sector(ide.current_lba, &sector);
        }
    }
    ide.current_lba = ide.current_lba.wrapping_add(1);
    ide.sectors_left -= 1;
    ide.buffer_pos = 0;
    if ide.sectors_left > 0 {
        ide.buffer_len = SECTOR_BYTES;
        ide.status = DRQ_STATUS;
        queue_irq(); // ready for next sector
    } else {
        ide.buffer_len = 0;
        ide.status = IDLE_STATUS;
        queue_irq(); // write complete
    }
}

fn read_disk_sector(lba: u32, buf: &mut [u8; SECTOR_BYTES], slave: bool) {
    *buf = [0u8; SECTOR_BYTES];
    let target = if slave { &DISK_SLAVE } else { &DISK };
    let disk = target.lock().unwrap();
    if let Some(dev) = disk.as_ref() {
        dev.read_sector(lba, buf);
    }
}

// ---- IDENTIFY DEVICE payload ----------------------------------------------

fn fill_identify_into(buf: &mut [u8; SECTOR_BYTES], slave: bool) {
    let total_sectors = if slave { slave_total_sectors() } else { disk_total_sectors() };
    let cylinders = if total_sectors == 0 { 0 } else {
        let denom = HEADS * SECTORS_PER_TRACK;
        (total_sectors + denom - 1) / denom
    };

    let mut data = [0u16; SECTOR_WORDS];
    data[0] = 0x0040; // general config: non-removable, ATA
    data[1] = cylinders as u16;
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
    data[54] = cylinders as u16;
    data[55] = HEADS as u16;
    data[56] = SECTORS_PER_TRACK as u16;
    data[57] = (total_sectors & 0xFFFF) as u16;
    data[58] = (total_sectors >> 16) as u16;
    data[60] = (total_sectors & 0xFFFF) as u16;
    data[61] = (total_sectors >> 16) as u16;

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

pub const IDE_SERIALIZATION_VERSION: u32 = 1;

/// Save IDE controller state (task-file registers + buffer +
/// active READ state).  Does NOT save the disk image — that's
/// handled separately as a storage overlay.
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    let ide = IDE.lock().unwrap();
    writer.write_all(&IDE_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[
        ide.features,
        ide.sector_count,
        ide.lba_low,
        ide.lba_mid,
        ide.lba_high,
        ide.drive_head,
        ide.status,
        ide.error,
    ])?;
    writer.write_all(&ide.buffer)?;
    writer.write_all(&(ide.buffer_pos as u32).to_le_bytes())?;
    writer.write_all(&(ide.buffer_len as u32).to_le_bytes())?;
    writer.write_all(&ide.current_lba.to_le_bytes())?;
    writer.write_all(&ide.sectors_left.to_le_bytes())?;
    Ok(())
}

pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut buf4 = [0u8; 4];
    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != IDE_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("IDE version mismatch: expected {}, found {}", IDE_SERIALIZATION_VERSION, ver),
        ));
    }
    let mut regs = [0u8; 8];
    reader.read_exact(&mut regs)?;
    let mut buffer = [0u8; SECTOR_BYTES];
    reader.read_exact(&mut buffer)?;
    reader.read_exact(&mut buf4)?;
    let buffer_pos = u32::from_le_bytes(buf4) as usize;
    reader.read_exact(&mut buf4)?;
    let buffer_len = u32::from_le_bytes(buf4) as usize;
    reader.read_exact(&mut buf4)?;
    let current_lba = u32::from_le_bytes(buf4);
    reader.read_exact(&mut buf4)?;
    let sectors_left = u32::from_le_bytes(buf4);

    let mut ide = IDE.lock().unwrap();
    ide.features = regs[0];
    ide.sector_count = regs[1];
    ide.lba_low = regs[2];
    ide.lba_mid = regs[3];
    ide.lba_high = regs[4];
    ide.drive_head = regs[5];
    ide.status = regs[6];
    ide.error = regs[7];
    ide.buffer = buffer;
    ide.buffer_pos = buffer_pos;
    ide.buffer_len = buffer_len;
    ide.current_lba = current_lba;
    ide.sectors_left = sectors_left;
    Ok(())
}

/// Save the entire disk image as a storage overlay segment.
pub fn save_disk_overlay(writer: &mut dyn std::io::Write) -> std::io::Result<u64> {
    let disk = DISK.lock().unwrap();
    if let Some(dev) = disk.as_ref() {
        if let Some(bytes) = dev.as_bytes() {
            let size = bytes.len() as u64;
            writer.write_all(bytes)?;
            return Ok(size);
        }
        // Fall back to sector-by-sector read
        let total = (dev.size_bytes() / SECTOR_BYTES as u64) as u32;
        let mut buf = [0u8; SECTOR_BYTES];
        for lba in 0..total {
            dev.read_sector(lba, &mut buf);
            writer.write_all(&buf)?;
        }
        return Ok(dev.size_bytes());
    }
    Ok(0)
}

/// Restore the disk image from a storage overlay segment.
pub fn load_disk_overlay(reader: &mut dyn std::io::Read, size: u64) -> std::io::Result<()> {
    let mut data = vec![0u8; size as usize];
    reader.read_exact(&mut data)?;
    install_disk(data);
    Ok(())
}

/// Compute SHA-256 of the current disk image for base-image pinning.
pub fn disk_content_hash() -> String {
    use sha2::{Digest, Sha256};
    let disk = DISK.lock().unwrap();
    if let Some(dev) = disk.as_ref() {
        if let Some(bytes) = dev.as_bytes() {
            let hash = Sha256::digest(bytes);
            let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
            return format!("sha256:{}", hex);
        }
    }
    "sha256:empty".into()
}
