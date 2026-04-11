//! NE2000-compatible PCI Ethernet (Realtek RTL8029AS) — PCI device
//! descriptor + register file stubs.
//!
//! Pivoted from rtl8139 because the buildroot kernel we ship has the
//! `ne2k-pci` driver but not `8139cp` / `8139too`.  Same vendor ID
//! (0x10EC = Realtek), different device (0x8029 instead of 0x8139),
//! and a much smaller register file (32 bytes vs 256).
//!
//! Phase 1b goal: get Linux's `ne2k-pci` driver to bind.  The driver
//! needs to:
//!   1. Read vendor:device from PCI config (works via pci.rs)
//!   2. Read the BAR-assigned I/O range
//!   3. Read the MAC address from the device's PROM
//!   4. Write to the Command Register and start the chip
//!
//! Even if TX/RX never work, a successful driver bind logs:
//!     ne2k-pci 0000:00:01.0: enabling device (...)
//!     eth0: NE2000 Compatible: ...
//!
//! and registers a netdev that we can manipulate from userspace.
//!
//! Phase 2: real ring buffers, MAC address, IRQ, and bridging.

use crate::pci::{bar, PciDevice};

/// Hardcoded I/O base for the device.  In linux mode we register the
/// PCI device with this value pre-written into BAR0 so io.rs can
/// statically dispatch port accesses to our handler without needing
/// runtime BAR-tracking infrastructure.  Linux's PCI allocator
/// usually accepts pre-assigned BARs as long as they don't overlap
/// other devices.
pub const IO_BASE: u16 = 0xC100;
pub const IO_SIZE: u16 = 32;

/// Build the NE2000 PCI device descriptor.
///
/// Vendor:device 0x10EC:0x8029 = Realtek RTL8029AS, the chip Linux's
/// `ne2k-pci` driver matches against.  Class 0x020000 = Network
/// controller / Ethernet.
pub fn pci_device(bus: u8, device: u8, function: u8) -> PciDevice {
    let mut d = PciDevice::new(bus, device, function);

    d.set_u16(0x00, 0x10EC); // vendor ID: Realtek
    d.set_u16(0x02, 0x8029); // device ID: RTL8029AS (NE2K PCI)
    d.set_u16(0x04, 0x0007); // command: I/O + Memory + Bus Master
    d.set_u16(0x06, 0x0000); // status

    d.set_u8(0x08, 0x00); // revision
    d.set_u8(0x09, 0x00); // programming interface
    d.set_u8(0x0A, 0x00); // subclass: Ethernet
    d.set_u8(0x0B, 0x02); // base class: Network controller
    d.set_u8(0x0E, 0x00); // header type: regular

    d.set_u16(0x2C, 0x10EC); // subsystem vendor ID
    d.set_u16(0x2E, 0x8029); // subsystem device ID

    d.set_u8(0x3C, 0x0B); // interrupt line: IRQ 11
    d.set_u8(0x3D, 0x01); // interrupt pin: INTA#

    // BAR0: 32-byte I/O region pre-populated with IO_BASE so io.rs
    // can statically dispatch port accesses.  Linux will accept
    // a pre-assigned BAR if it's a valid I/O address.
    d.set_bar(0, 32, bar::IO);
    d.set_u32(0x10, (IO_BASE as u32) | bar::IO);

    d
}

// ---- I/O register file --------------------------------------------------
//
// The NE2000 register file is 32 bytes.  Offsets 0x00..0x0F are the
// command register and the page-selected register window (different
// register set per page, controlled by CR bits 6-7).  Offsets
// 0x10..0x17 are the data port (remote DMA), and 0x1F is the reset
// port.  We model just enough of this to get Linux's ne2k-pci driver
// past its reset handshake and onto its first ring buffer setup.

use core::sync::atomic::{AtomicU8, AtomicU16, AtomicI32, Ordering};
use std::sync::Mutex;

/// Synthetic MAC address — locally administered (bit 1 of first byte
/// set), unicast (bit 0 clear).
pub const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// PROM contents the chip exposes via remote DMA reads.  The first
/// six bytes are the MAC; bytes 14 and 15 are the NE2000 signature
/// (0x57, 0x57).  Linux's ne2k-pci driver reads 32 bytes from the
/// data port during probe, copies bytes 0..5 as the MAC, and checks
/// bytes 14..15 against the signature to confirm it's looking at a
/// real NE2000.
const PROM: [u8; 32] = {
    let mut p = [0u8; 32];
    p[0] = MAC[0];
    p[1] = MAC[1];
    p[2] = MAC[2];
    p[3] = MAC[3];
    p[4] = MAC[4];
    p[5] = MAC[5];
    p[14] = 0x57;
    p[15] = 0x57;
    p
};

// Command Register fields (offset 0).
const CR_STOP: u8 = 0x01;
const CR_TXP: u8 = 0x04; // transmit packet
const CR_RD_MASK: u8 = 0x38; // bits 3..5: remote DMA command
const CR_RD_READ: u8 = 0x08; //   001 = remote read
const CR_RD_WRITE: u8 = 0x10; //  010 = remote write
const CR_PAGE_MASK: u8 = 0xC0; // bits 6-7

// Interrupt Status Register flags (offset 0x07 on page 0).
const ISR_PTX: u8 = 0x02; // packet transmitted
const ISR_RDC: u8 = 0x40; // remote DMA complete
const ISR_RESET: u8 = 0x80; // reset state

static COMMAND: AtomicU8 = AtomicU8::new(CR_STOP); // start in STOP mode, page 0
static ISR: AtomicU8 = AtomicU8::new(ISR_RESET); // chip starts in reset state

/// Remote Byte Count Register (RBCR0/RBCR1).  Driver loads this with
/// the number of bytes the chip should DMA to/from local memory.
static RBCR: AtomicU16 = AtomicU16::new(0);

/// Remote DMA cursor.  Set by writes to RSAR0/RSAR1 (page 0 offsets
/// 0x08/0x09); incremented on every read/write of the data port.
static REMOTE_DMA_ADDR: AtomicU16 = AtomicU16::new(0);

/// Bytes left in the active remote DMA transfer.  Loaded from RBCR
/// when the driver issues a Remote Read/Write command via CR; each
/// data port read or write decrements it.  When it reaches zero we
/// set ISR.RDC so the driver's poll loop succeeds.
static REMOTE_DMA_REMAINING: AtomicI32 = AtomicI32::new(0);

/// `true` while the driver is in the middle of a Remote Write DMA
/// (uploading bytes from host RAM into the chip's local memory at
/// the configured TX page).  Used to decide whether to capture
/// data port writes into the TX buffer.
static DMA_WRITING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// In-flight TX bytes the driver has uploaded via Remote Write DMA
/// but not yet asked to transmit (TXP).  When TXP is issued we dump
/// the buffer to stderr and clear it; future work will instead hand
/// the bytes to the host network bridge.
static TX_BUFFER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn current_page() -> u8 {
    (COMMAND.load(Ordering::Relaxed) & CR_PAGE_MASK) >> 6
}

/// Read from the device's I/O register file at byte offset `off`
/// (relative to BAR0, 0..32).
pub fn read8(off: u16) -> u8 {
    match off {
        // Command Register (CR).
        0x00 => COMMAND.load(Ordering::Relaxed),

        // Page 0, offset 0x07: Interrupt Status Register.
        0x07 if current_page() == 0 => ISR.load(Ordering::Relaxed),

        // Page 1, offset 0x01..0x06: Physical Address Registers
        // (PAR0..PAR5) — the MAC address as the driver sees it.
        0x01..=0x06 if current_page() == 1 => MAC[(off - 0x01) as usize],

        // Data port (offset 0x10..0x17 — usually accessed at 0x10).
        // Returns the next byte from the PROM/ring under the
        // remote DMA cursor and increments the cursor.  After
        // RBCR bytes have been transferred we set ISR.RDC so the
        // driver's poll loop succeeds.
        0x10 => {
            let addr = REMOTE_DMA_ADDR.fetch_add(1, Ordering::Relaxed) as usize;
            tick_remote_dma();
            *PROM.get(addr).unwrap_or(&0)
        }

        // Reset port — reading does nothing on real hardware (the
        // reset is triggered by the *write* to this port).  Return
        // 0 so the driver's read+write idiom works.
        0x1F => 0x00,

        _ => 0x00,
    }
}

pub fn write8(off: u16, value: u8) {
    match off {
        0x00 => {
            COMMAND.store(value, Ordering::Relaxed);

            // Leaving STOP mode is the start-of-life signal — once
            // the driver clears CR_STOP, the chip is "running" and
            // we no longer assert the reset state.
            if value & CR_STOP == 0 {
                let cur = ISR.load(Ordering::Relaxed);
                ISR.store(cur & !ISR_RESET, Ordering::Relaxed);
            }

            // Remote DMA command: arm the byte counter (so the data
            // port read/write loop can also drive RDC if needed) AND
            // set ISR.RDC immediately.  The driver always writes
            // CR-RD then writes/reads bytes then polls ISR; by the
            // time it polls, our RDC bit is already set, so the
            // poll succeeds on the first read.
            let rd = value & CR_RD_MASK;
            if rd == CR_RD_READ || rd == CR_RD_WRITE {
                REMOTE_DMA_REMAINING
                    .store(RBCR.load(Ordering::Relaxed) as i32, Ordering::Relaxed);
                let cur = ISR.load(Ordering::Relaxed);
                ISR.store(cur | ISR_RDC, Ordering::Relaxed);
                DMA_WRITING.store(rd == CR_RD_WRITE, Ordering::Relaxed);
                if rd == CR_RD_WRITE {
                    TX_BUFFER.lock().unwrap().clear();
                }
            }

            // Transmit Packet command: pretend the chip read the
            // configured TX page and successfully sent it.  Dump the
            // captured TX bytes so we can see what the kernel is
            // trying to send, then clear the buffer.  No actual
            // frame leaves the host yet (no bridge).
            if value & CR_TXP != 0 {
                let buf = std::mem::take(&mut *TX_BUFFER.lock().unwrap());
                if !buf.is_empty() {
                    log_tx_frame(&buf);
                }
                let cur = ISR.load(Ordering::Relaxed);
                ISR.store(cur | ISR_PTX, Ordering::Relaxed);
            }
        }

        // Page 0, offset 0x07: write-1-to-clear ISR bits.
        0x07 if current_page() == 0 => {
            let cur = ISR.load(Ordering::Relaxed);
            ISR.store(cur & !value, Ordering::Relaxed);
        }

        // Page 0, offset 0x08/0x09: RSAR0/RSAR1 — Remote Start
        // Address.  Driver writes these to point the DMA cursor
        // at the bytes it wants to read from PROM/ring.
        0x08 if current_page() == 0 => {
            let cur = REMOTE_DMA_ADDR.load(Ordering::Relaxed);
            REMOTE_DMA_ADDR.store((cur & 0xFF00) | (value as u16), Ordering::Relaxed);
        }
        0x09 if current_page() == 0 => {
            let cur = REMOTE_DMA_ADDR.load(Ordering::Relaxed);
            REMOTE_DMA_ADDR.store((cur & 0x00FF) | ((value as u16) << 8), Ordering::Relaxed);
        }

        // Page 0, offset 0x0A/0x0B: RBCR0/RBCR1 — Remote Byte
        // Count.  Number of bytes the next remote DMA will move.
        0x0A if current_page() == 0 => {
            let cur = RBCR.load(Ordering::Relaxed);
            RBCR.store((cur & 0xFF00) | (value as u16), Ordering::Relaxed);
        }
        0x0B if current_page() == 0 => {
            let cur = RBCR.load(Ordering::Relaxed);
            RBCR.store((cur & 0x00FF) | ((value as u16) << 8), Ordering::Relaxed);
        }

        // Data port: capture bytes the driver writes during a
        // Remote Write DMA into the TX buffer.  Outside of a write
        // DMA cycle (e.g. between reads from the PROM) we silently
        // ignore them.
        0x10 => {
            if DMA_WRITING.load(Ordering::Relaxed) {
                TX_BUFFER.lock().unwrap().push(value);
            }
            REMOTE_DMA_ADDR.fetch_add(1, Ordering::Relaxed);
            tick_remote_dma();
        }

        // Reset port — trigger a reset.  The driver writes whatever
        // it just read here to "ack" the reset; either way we want
        // ISR_RESET set so the driver's poll loop succeeds.
        0x1F => {
            let cur = ISR.load(Ordering::Relaxed);
            ISR.store(cur | ISR_RESET, Ordering::Relaxed);
        }

        _ => {}
    }
}

/// Decrement the remote DMA byte counter.  When it reaches 0 we set
/// ISR.RDC, which is what the 8390 driver polls for after every
/// remote DMA read/write to know the transfer has completed.
fn tick_remote_dma() {
    let prev = REMOTE_DMA_REMAINING.fetch_sub(1, Ordering::Relaxed);
    if prev <= 1 {
        let cur = ISR.load(Ordering::Relaxed);
        ISR.store(cur | ISR_RDC, Ordering::Relaxed);
    }
}

/// Pretty-print a captured TX frame to stderr so a human can see what
/// the guest network stack is trying to send.  Decodes the Ethernet
/// header (dst MAC, src MAC, ethertype) and dumps the payload as hex
/// + ASCII.  Future versions will hand the frame to a host bridge.
fn log_tx_frame(buf: &[u8]) {
    if buf.len() < 14 {
        eprintln!("ne2k tx: short frame, {} bytes", buf.len());
        return;
    }
    let dst = &buf[0..6];
    let src = &buf[6..12];
    let ethertype = u16::from_be_bytes([buf[12], buf[13]]);
    eprintln!(
        "ne2k tx: {} bytes  dst={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}  src={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}  type=0x{:04x}",
        buf.len(),
        dst[0], dst[1], dst[2], dst[3], dst[4], dst[5],
        src[0], src[1], src[2], src[3], src[4], src[5],
        ethertype,
    );
    // Hex dump of the first 64 bytes of payload (after the 14-byte
    // Ethernet header).
    let payload = &buf[14..];
    let n = payload.len().min(64);
    eprint!("ne2k tx:");
    for b in &payload[..n] {
        eprint!(" {:02x}", b);
    }
    if payload.len() > n {
        eprint!(" ... ({} more)", payload.len() - n);
    }
    eprintln!();
}
