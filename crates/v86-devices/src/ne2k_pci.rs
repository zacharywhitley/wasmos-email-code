//! NE2000-compatible PCI Ethernet (Realtek RTL8029AS).
//!
//! Pivoted from rtl8139 because the buildroot kernel we ship has the
//! `ne2k-pci` driver but not `8139cp` / `8139too`.  Same vendor ID
//! (0x10EC = Realtek), different device (0x8029 instead of 0x8139),
//! and a much smaller register file (32 bytes vs 256).
//!
//! ## What's modelled
//!
//! * PCI config space descriptor (vendor, device, class, BAR0, IRQ)
//! * PROM with MAC + NE2000 signature (for probe)
//! * Command Register with page select and Remote DMA commands
//! * Remote DMA over the data port (0x10) against an internal 16 KiB
//!   local memory (chip pages 0x40..0x80)
//! * RX ring buffer (PSTART/PSTOP/BNRY/CURR) — push_rx writes frames
//!   with the standard 4-byte receive header, advances CURR, sets
//!   ISR.PRX, and raises IRQ 11 through the PIC (gated by IMR.PRXE)
//! * TX capture via Remote Write DMA → CR.TXP, with ISR.PTX + IRQ
//! * Page 0 + page 1 register fronts the driver needs for setup
//!   (RSAR/RBCR/ISR/IMR/PSTART/PSTOP/BNRY on page 0; PAR0..5/CURR
//!   on page 1)
//! * Optional TX → RX loopback — every transmitted frame is bounced
//!   straight back into the RX ring so the guest sees its own
//!   packets.  Off by default; enable via `set_loopback(true)` (e.g.
//!   from `V86_NE2K_LOOPBACK=1`).  Loopback is the first-session
//!   "bridge" — it lets us validate the whole guest-side RX pipeline
//!   without depending on a real host network stack.
//!
//! ## What's not modelled (intentional)
//!
//! * Multicast hash filters (MAR writes are dropped)
//! * Receive error counter / bad CRC handling
//! * Real physical-layer CRC (we fake it: the receive header length
//!   field pretends a 4-byte FCS trailed the frame)
//! * A real host bridge — loopback is the only frame source today
//! * Late driver reconfiguration (PSTART/PSTOP changes after the
//!   ring has data are undefined; the driver only does this once)

use crate::pci::{bar, PciDevice};
use crate::packet_net::PacketNet;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU16, Ordering};
use std::sync::Mutex;
use v86_core::cpu::pic;

/// Hardcoded I/O base for the device.  In linux mode we register the
/// PCI device with this value pre-written into BAR0 so io.rs can
/// statically dispatch port accesses to our handler without needing
/// runtime BAR-tracking infrastructure.  Linux's PCI allocator
/// usually accepts pre-assigned BARs as long as they don't overlap
/// other devices.
pub const IO_BASE: u16 = 0xC100;
pub const IO_SIZE: u16 = 32;

/// IRQ line the NE2000 is wired into.  Has to match the PCI config
/// byte 0x3C below and the slot Linux's PCI allocator routes us to.
const IRQ_LINE: u8 = 11;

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

    d.set_u8(0x3C, IRQ_LINE); // interrupt line: IRQ 11
    d.set_u8(0x3D, 0x01); // interrupt pin: INTA#

    // BAR0: 32-byte I/O region pre-populated with IO_BASE so io.rs
    // can statically dispatch port accesses.  Linux will accept
    // a pre-assigned BAR if it's a valid I/O address.
    d.set_bar(0, 32, bar::IO);
    d.set_u32(0x10, (IO_BASE as u32) | bar::IO);

    d
}

// ---- Register file constants --------------------------------------------

/// Synthetic MAC address — locally administered (bit 1 of first byte
/// set), unicast (bit 0 clear).
pub const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// PROM contents the chip exposes via remote DMA reads at addresses
/// 0x0000..0x001F.  The first six bytes are the MAC; bytes 14 and 15
/// are the NE2000 signature (0x57, 0x57).  Linux's ne2k-pci driver
/// reads 32 bytes from the data port during probe, copies bytes 0..5
/// as the MAC, and checks bytes 14..15 against the signature to
/// confirm it's looking at a real NE2000.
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

// Interrupt Status Register flags (page 0 offset 0x07 read).
const ISR_PRX: u8 = 0x01; // packet received
const ISR_PTX: u8 = 0x02; // packet transmitted
const ISR_OVW: u8 = 0x10; // ring overwrite / overflow warning
const ISR_RDC: u8 = 0x40; // remote DMA complete
const ISR_RESET: u8 = 0x80; // reset state

// ---- Local memory + ring buffer geometry --------------------------------
//
// The chip exposes 16 KiB of local DRAM mapped at addresses
// 0x4000..0x8000 (pages 0x40..0x80 at 256 bytes each).  The driver
// carves this into two regions via PSTART/PSTOP:
//   * Pages 0x40..PSTART: TX buffers (Linux uses 0x40..0x46)
//   * Pages PSTART..PSTOP: RX ring (Linux uses 0x46..0x80)
// We model local memory as one flat byte array and let the DMA
// cursor index into it directly.  PROM reads (addresses 0..0x1F)
// are served out of the separate PROM constant.

const LOCAL_MEM_START: usize = 0x4000;
const LOCAL_MEM_END: usize = 0x8000;
const LOCAL_MEM_SIZE: usize = LOCAL_MEM_END - LOCAL_MEM_START;
const PAGE_SIZE: usize = 256;
const RX_HEADER_LEN: usize = 4;
const MIN_ETH_FRAME: usize = 60; // without FCS

// ---- Chip state ---------------------------------------------------------

static COMMAND: AtomicU8 = AtomicU8::new(CR_STOP); // start in STOP mode, page 0
static ISR: AtomicU8 = AtomicU8::new(ISR_RESET); // chip starts in reset state
static IMR: AtomicU8 = AtomicU8::new(0);

/// Deferred RX frames — queued during TX handling, delivered via tick().
/// Prevents RX delivery before the driver has enabled interrupts.
static DEFERRED_RX: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Optional abstract network backend (Phase N4). When set, TX goes
/// through packet_net.transmit() and tick() drains packet_net.receive().
static PACKET_NET: Mutex<Option<Box<dyn PacketNet>>> = Mutex::new(None);

/// Set the abstract network backend for NE2K.
/// When set, TX frames route through this instead of net_bridge::on_tx().
pub fn set_packet_net(net: Box<dyn PacketNet>) {
    *PACKET_NET.lock().unwrap() = Some(net);
}

/// Deliver any deferred RX frames. Called from the main run loop
/// alongside ide::tick() and uart::tick().
pub fn tick() {
    // Drain deferred RX (from legacy bridge path)
    let frames: Vec<Vec<u8>> = {
        let mut q = DEFERRED_RX.lock().unwrap();
        std::mem::take(&mut *q)
    };
    for frame in frames {
        push_rx(&frame);
    }

    // Poll PacketNet backend for incoming frames.
    // Collect frames first, then inject (push_rx needs PACKET_NET unlocked).
    let rx_frames: Vec<Vec<u8>> = {
        let mut pnet = PACKET_NET.lock().unwrap();
        let mut collected = Vec::new();
        if let Some(net) = pnet.as_mut() {
            net.poll();
            let mut buf = [0u8; 1514];
            while net.has_pending() {
                match net.receive(&mut buf) {
                    Ok(n) if n > 0 => collected.push(buf[..n].to_vec()),
                    _ => break,
                }
            }
        }
        collected
    };
    for frame in rx_frames {
        push_rx(&frame);
    }
}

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
static DMA_WRITING: AtomicBool = AtomicBool::new(false);

/// Ring geometry set by the driver.  Pages count, not byte offsets.
static PSTART: AtomicU8 = AtomicU8::new(0);
static PSTOP: AtomicU8 = AtomicU8::new(0);
static BNRY: AtomicU8 = AtomicU8::new(0);

/// CURR = next ring page the chip will write.  Lives on page 1 at
/// offset 0x07 as far as the driver is concerned.
static CURR: AtomicU8 = AtomicU8::new(0);

/// In-flight TX bytes the driver has uploaded via Remote Write DMA
/// but not yet asked to transmit (TXP).  When TXP is issued we hand
/// the buffer to `net_bridge::on_tx` which returns zero or more
/// synthetic RX frames.
static TX_BUFFER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// 16 KiB local memory, lazily resized on first access.  Serves both
/// as the RX ring buffer (when the data port reads from a ring page)
/// and as a dumping ground for driver-written TX pages (which we
/// capture via TX_BUFFER and ignore the memory-layout side of).
static LOCAL_MEM: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Debug flag — when true, `push_rx` eprintln!'s a one-line decode of
/// each injected frame.  Enabled from main.rs alongside any non-Off
/// bridge mode so the operator can see what the responder is doing.
static RX_LOG_ENABLED: AtomicBool = AtomicBool::new(false);

pub const NE2K_SERIALIZATION_VERSION: u32 = 1;

/// Enable or disable the per-frame RX log line.  Called from main.rs
/// whenever the bridge is put into a non-Off mode.
pub fn set_rx_logging(on: bool) {
    RX_LOG_ENABLED.store(on, Ordering::Relaxed);
}

// ---- Register helpers ---------------------------------------------------

fn current_page() -> u8 {
    (COMMAND.load(Ordering::Relaxed) & CR_PAGE_MASK) >> 6
}

fn with_local_mem<R>(f: impl FnOnce(&mut [u8]) -> R) -> R {
    let mut guard = LOCAL_MEM.lock().unwrap();
    if guard.len() != LOCAL_MEM_SIZE {
        guard.resize(LOCAL_MEM_SIZE, 0);
    }
    f(guard.as_mut_slice())
}

/// Set `bits` in ISR and re-evaluate the IRQ line.  Used wherever the
/// chip autonomously signals an event (RDC, PTX, PRX, OVW, RESET).
fn set_isr(bits: u8) {
    let new = ISR.load(Ordering::Relaxed) | bits;
    ISR.store(new, Ordering::Relaxed);
    update_irq();
}

/// Recompute the IRQ line from (ISR & IMR).  Any unmasked status bit
/// keeps the line asserted; otherwise it's cleared.  Driven by every
/// ISR/IMR change.
///
/// We use the clear-then-set idiom from uart.rs to get a clean edge on
/// re-assert (Linux's PIC driver edge-triggers on this controller).
fn update_irq() {
    let asserted = ISR.load(Ordering::Relaxed) & IMR.load(Ordering::Relaxed) != 0;
    pic::clear_irq(IRQ_LINE);
    if asserted {
        pic::set_irq(IRQ_LINE);
    }
}

// ---- Port I/O -----------------------------------------------------------

/// Read from the device's I/O register file at byte offset `off`
/// (relative to BAR0, 0..32).
pub fn read8(off: u16) -> u8 {
    match off {
        // Command Register (CR).
        0x00 => COMMAND.load(Ordering::Relaxed),

        // Page 0 reads.
        0x01 if current_page() == 0 => PSTART.load(Ordering::Relaxed),
        0x02 if current_page() == 0 => PSTOP.load(Ordering::Relaxed),
        0x03 if current_page() == 0 => BNRY.load(Ordering::Relaxed),
        0x07 if current_page() == 0 => ISR.load(Ordering::Relaxed),
        0x0F if current_page() == 0 => IMR.load(Ordering::Relaxed),

        // Page 1 reads.  PAR0..PAR5 are the MAC; CURR at offset 7 is
        // the ring cursor the driver compares against BNRY to know
        // whether RX frames are waiting.
        0x01..=0x06 if current_page() == 1 => MAC[(off - 0x01) as usize],
        0x07 if current_page() == 1 => CURR.load(Ordering::Relaxed),

        // Data port (0x10..0x17 — usually accessed at 0x10).  Returns
        // the next byte under the remote DMA cursor and increments it.
        // The cursor can point into PROM (addresses 0..0x1F) or into
        // local memory (0x4000..0x8000); anything else returns 0.
        0x10 => {
            let addr = REMOTE_DMA_ADDR.fetch_add(1, Ordering::Relaxed) as usize;
            tick_remote_dma();
            if addr < PROM.len() {
                PROM[addr]
            } else if (LOCAL_MEM_START..LOCAL_MEM_END).contains(&addr) {
                with_local_mem(|mem| mem[addr - LOCAL_MEM_START])
            } else {
                0x00
            }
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
                update_irq();
            }

            // Remote DMA command: arm the byte counter AND set
            // ISR.RDC immediately.  The driver always writes CR-RD
            // then writes/reads bytes then polls ISR; by the time
            // it polls, our RDC bit is already set, so the poll
            // succeeds on the first read.
            let rd = value & CR_RD_MASK;
            if rd == CR_RD_READ || rd == CR_RD_WRITE {
                REMOTE_DMA_REMAINING
                    .store(RBCR.load(Ordering::Relaxed) as i32, Ordering::Relaxed);
                set_isr(ISR_RDC);
                DMA_WRITING.store(rd == CR_RD_WRITE, Ordering::Relaxed);
                if rd == CR_RD_WRITE {
                    TX_BUFFER.lock().unwrap().clear();
                }
            }

            // Transmit Packet command: pretend the chip read the
            // configured TX page and successfully sent it.  Dump the
            // captured TX bytes so a human can see what the kernel
            // is trying to send, then hand them to the host bridge.
            // The bridge decides what (if anything) to return as
            // synthetic RX — today it's either Off (nothing),
            // Loopback (the same frame), or Responder (an ARP or
            // ICMP-echo reply if the frame was addressed to us).
            if value & CR_TXP != 0 {
                let buf = std::mem::take(&mut *TX_BUFFER.lock().unwrap());
                if !buf.is_empty() {
                    log_tx_frame(&buf);
                    // Queue reply frames for deferred delivery via tick().
                    // Synchronous push_rx during TX handling causes the
                    // SYN-ACK to arrive before the NE2K driver enables
                    // interrupts (IMR=0), so the PRX status is cleared
                    // during driver init and the frame is never serviced.
                    // Prefer PacketNet over direct bridge call
                    let mut pnet = PACKET_NET.lock().unwrap();
                    if let Some(net) = pnet.as_mut() {
                        let _ = net.transmit(&buf);
                        // Replies are deferred — tick() will drain them
                    } else {
                        drop(pnet);
                        let replies = crate::net_bridge::on_tx(&buf);
                        if !replies.is_empty() {
                            let mut q = DEFERRED_RX.lock().unwrap();
                            q.extend(replies);
                        }
                    }
                }
                set_isr(ISR_PTX);
            }
        }

        // Page 0 writes.
        0x01 if current_page() == 0 => PSTART.store(value, Ordering::Relaxed),
        0x02 if current_page() == 0 => PSTOP.store(value, Ordering::Relaxed),
        0x03 if current_page() == 0 => BNRY.store(value, Ordering::Relaxed),
        // TPSR (0x04), TBCR0/1 (0x05/0x06), RCR (0x0C), TCR (0x0D),
        // DCR (0x0E) — the driver writes all of these during setup,
        // but our TX path is capture-based rather than page-based so
        // we can safely accept-and-ignore.
        0x04..=0x06 if current_page() == 0 => {}
        0x0C..=0x0E if current_page() == 0 => {}

        // Page 0, offset 0x07: write-1-to-clear ISR bits.
        0x07 if current_page() == 0 => {
            let cur = ISR.load(Ordering::Relaxed);
            ISR.store(cur & !value, Ordering::Relaxed);
            update_irq();
        }

        // Page 0, offset 0x08/0x09: RSAR0/RSAR1 — Remote Start
        // Address.  Driver writes these to point the DMA cursor at
        // the bytes it wants to read from PROM/ring.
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

        // Page 0, offset 0x0F: Interrupt Mask Register.
        0x0F if current_page() == 0 => {
            IMR.store(value, Ordering::Relaxed);
            update_irq();
        }

        // Page 1 writes.  PAR0..PAR5 + MAR0..MAR7 + CURR.  We don't
        // track MAC / multicast writes (MAC is fixed; multicast is
        // open); CURR can be written by the driver during init.
        0x01..=0x06 if current_page() == 1 => {}
        0x07 if current_page() == 1 => CURR.store(value, Ordering::Relaxed),
        0x08..=0x0F if current_page() == 1 => {}

        // Data port: capture bytes the driver writes during a Remote
        // Write DMA into the TX buffer.  Also store into local mem
        // at the cursor so subsequent reads see the same bytes (this
        // matters for drivers that read back to verify).
        0x10 => {
            if DMA_WRITING.load(Ordering::Relaxed) {
                TX_BUFFER.lock().unwrap().push(value);
            }
            let addr = REMOTE_DMA_ADDR.fetch_add(1, Ordering::Relaxed) as usize;
            if (LOCAL_MEM_START..LOCAL_MEM_END).contains(&addr) {
                with_local_mem(|mem| mem[addr - LOCAL_MEM_START] = value);
            }
            tick_remote_dma();
        }

        // Reset port — trigger a reset.  The driver writes whatever
        // it just read here to "ack" the reset; either way we want
        // ISR_RESET set so the driver's poll loop succeeds.
        0x1F => set_isr(ISR_RESET),

        _ => {}
    }
}

/// Decrement the remote DMA byte counter.  When it reaches 0 we set
/// ISR.RDC, which is what the 8390 driver polls for after every
/// remote DMA read/write to know the transfer has completed.
fn tick_remote_dma() {
    let prev = REMOTE_DMA_REMAINING.fetch_sub(1, Ordering::Relaxed);
    if prev <= 1 {
        set_isr(ISR_RDC);
    }
}

// ---- RX path ------------------------------------------------------------

/// Number of free pages between BNRY and CURR in the current ring
/// geometry.  Standard NE2000 convention: the ring has `pstop-pstart`
/// total pages but only `pstop-pstart-1` are usable, because one
/// slot is reserved to distinguish empty (CURR==BNRY+1) from full
/// (CURR+1==BNRY).
fn free_pages(bnry: u8, curr: u8, pstart: u8, pstop: u8) -> usize {
    let ring = (pstop as i32) - (pstart as i32);
    if ring <= 1 {
        return 0;
    }
    ((bnry as i32 - curr as i32).rem_euclid(ring)) as usize
}

/// How many bytes of RX ring space are currently free for the host
/// to push frames into.  Used by the TCP gateway to back-pressure
/// itself: if the ring is already nearly full, smoltcp shouldn't
/// emit more segments because they'd just get dropped.  Returns 0
/// if the driver hasn't programmed the ring yet.
pub fn rx_ring_free_bytes() -> usize {
    let pstart = PSTART.load(Ordering::Relaxed);
    let pstop = PSTOP.load(Ordering::Relaxed);
    if pstart == 0 || pstop <= pstart {
        return 0;
    }
    let bnry = BNRY.load(Ordering::Relaxed);
    let curr = CURR.load(Ordering::Relaxed);
    // Reserve one page as the empty/full sentinel — push_rx
    // requires `free_pages > pages_needed`, not `>=`.
    let pages = free_pages(bnry, curr, pstart, pstop).saturating_sub(1);
    pages * PAGE_SIZE
}

/// Advance `page` by `pages_needed`, wrapping at PSTOP back to PSTART.
fn next_page(page: u8, pages_needed: usize, pstart: u8, pstop: u8) -> u8 {
    let ring = (pstop - pstart) as usize;
    if ring == 0 {
        return page;
    }
    let rel = (page - pstart) as usize;
    let next_rel = (rel + pages_needed) % ring;
    pstart + next_rel as u8
}

/// Inject an Ethernet frame into the RX ring buffer.  Called from:
///   * the TXP handler when loopback is enabled (interpreter context)
///   * a future host bridge's poll function between main_loop
///     iterations
///
/// Only sets the PIC pending bit — never calls `v86cpu::handle_irqs`.
/// The next main_loop iteration picks the interrupt up at an
/// instruction boundary, which is the only safe re-entry point.
pub fn push_rx(frame: &[u8]) {
    static RX_LOG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let rx_count = RX_LOG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cmd = COMMAND.load(Ordering::Relaxed);
    if cmd & CR_STOP != 0 {
        if rx_count < 10 {
            eprintln!("ne2k push_rx #{}: DROPPED (stopped) cmd={:#04x} len={}", rx_count, cmd, frame.len());
        }
        return;
    }
    let pstart = PSTART.load(Ordering::Relaxed);
    let pstop = PSTOP.load(Ordering::Relaxed);
    if pstart == 0 || pstop <= pstart {
        // Driver hasn't set up the ring yet — silently drop.
        return;
    }
    let bnry = BNRY.load(Ordering::Relaxed);
    let curr = CURR.load(Ordering::Relaxed);

    // Pad runt frames up to 60 bytes (minimum Ethernet frame without FCS).
    let body_len = frame.len().max(MIN_ETH_FRAME);
    let total = RX_HEADER_LEN + body_len;
    let pages_needed = total.div_ceil(PAGE_SIZE);

    if free_pages(bnry, curr, pstart, pstop) < pages_needed + 1 {
        // Ring has no room.  Set OVW (overflow warning) and drop.
        // The `+1` guard is the classic "keep one slot free to
        // distinguish empty from full" ring invariant.
        eprintln!(
            "ne2k rx: ring full ({} bytes), dropping frame, BNRY={:#x} CURR={:#x}",
            frame.len(),
            bnry,
            curr,
        );
        set_isr(ISR_OVW);
        return;
    }

    let next = next_page(curr, pages_needed, pstart, pstop);

    // Standard NE2000 4-byte receive header.  Length field is
    // the frame body length only (no +4 for phantom FCS) — our
    // ring contents have no FCS trailer and Linux's ne2k-pci
    // driver reads frame_len = header.count - 4 (header) bytes
    // directly from the ring as the Ethernet frame.  Earlier
    // revisions added +4 thinking Linux also subtracted an FCS,
    // but that caused the driver to read 4 bytes of garbage
    // past the end of large frames — which works by accident
    // for small ACKs but corrupts PSH+ACK data segments.
    let len_with_fcs = (body_len + RX_HEADER_LEN) as u16;
    let header = [
        0x01, // receive status byte (RSR.PRX — good packet)
        next,
        (len_with_fcs & 0xFF) as u8,
        (len_with_fcs >> 8) as u8,
    ];

    with_local_mem(|mem| {
        let mut dst_page = curr;
        let mut dst_off: usize = 0;
        let write_byte = |mem: &mut [u8], dst_page: u8, dst_off: usize, byte: u8| {
            let abs = (dst_page as usize) * PAGE_SIZE + dst_off;
            if (LOCAL_MEM_START..LOCAL_MEM_END).contains(&abs) {
                mem[abs - LOCAL_MEM_START] = byte;
            }
        };

        for &byte in header.iter() {
            write_byte(mem, dst_page, dst_off, byte);
            dst_off += 1;
            if dst_off >= PAGE_SIZE {
                dst_off = 0;
                dst_page += 1;
                if dst_page >= pstop {
                    dst_page = pstart;
                }
            }
        }
        // Frame bytes (padded to MIN_ETH_FRAME if short).
        for i in 0..body_len {
            let byte = *frame.get(i).unwrap_or(&0);
            write_byte(mem, dst_page, dst_off, byte);
            dst_off += 1;
            if dst_off >= PAGE_SIZE {
                dst_off = 0;
                dst_page += 1;
                if dst_page >= pstop {
                    dst_page = pstart;
                }
            }
        }
    });

    CURR.store(next, Ordering::Relaxed);
    if rx_count < 10 {
        // Snapshot PIC state at the moment of RX delivery.
        use v86_core::cpu::pic;
        let isr_before = ISR.load(Ordering::Relaxed);
        let imr = IMR.load(Ordering::Relaxed);
        eprintln!(
            "ne2k push_rx #{}: OK len={} pages={} curr→{:#x} isr={:#04x} imr={:#04x}",
            rx_count, frame.len(), pages_needed, next, isr_before, imr,
        );
        eprintln!(
            "  PIC: master irr={:#04x} imr={:#04x} isr={:#04x} | slave irr={:#04x} imr={:#04x} isr={:#04x}",
            pic::diag_master_irr(), pic::diag_master_imr(), pic::diag_master_isr(),
            pic::diag_slave_irr(), pic::diag_slave_imr(), pic::diag_slave_isr(),
        );
        // Dump dst MAC (first 6 bytes) to verify unicast targeting
        if frame.len() >= 6 {
            eprintln!(
                "  dst_mac: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                frame[0], frame[1], frame[2], frame[3], frame[4], frame[5],
            );
        }
    }
    if RX_LOG_ENABLED.load(Ordering::Relaxed) {
        log_rx_frame(frame);
    }
    set_isr(ISR_PRX);
    if rx_count < 10 {
        use v86_core::cpu::pic;
        let isr_after = ISR.load(Ordering::Relaxed);
        eprintln!(
            "  post-ISR: isr={:#04x} | master irr={:#04x} isr={:#04x} | slave irr={:#04x} isr={:#04x}",
            isr_after,
            pic::diag_master_irr(), pic::diag_master_isr(),
            pic::diag_slave_irr(), pic::diag_slave_isr(),
        );
    }
}

/// Pretty-print a captured TX frame to stderr so a human can see what
/// the guest network stack is trying to send.  Decodes the Ethernet
/// header (dst MAC, src MAC, ethertype) and dumps the payload as hex.
fn log_tx_frame(buf: &[u8]) {
    log_eth_frame("tx", buf);
}

fn log_rx_frame(buf: &[u8]) {
    log_eth_frame("rx", buf);
}

fn log_eth_frame(dir: &str, buf: &[u8]) {
    if buf.len() < 14 {
        eprintln!("ne2k {}: short frame, {} bytes", dir, buf.len());
        return;
    }
    let dst = &buf[0..6];
    let src = &buf[6..12];
    let ethertype = u16::from_be_bytes([buf[12], buf[13]]);
    eprintln!(
        "ne2k {}: {} bytes  dst={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}  src={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}  type=0x{:04x}",
        dir,
        buf.len(),
        dst[0], dst[1], dst[2], dst[3], dst[4], dst[5],
        src[0], src[1], src[2], src[3], src[4], src[5],
        ethertype,
    );
    let payload = &buf[14..];
    let n = payload.len().min(64);
    eprint!("ne2k {}:", dir);
    for b in &payload[..n] {
        eprint!(" {:02x}", b);
    }
    if payload.len() > n {
        eprint!(" ... ({} more)", payload.len() - n);
    }
    eprintln!();
}

// ---- Snapshot save/load -------------------------------------------------

/// Save NE2000 state: version(4) + COMMAND(1) + ISR(1) + IMR(1) +
/// RBCR(2) + REMOTE_DMA_ADDR(2) + REMOTE_DMA_REMAINING(4) +
/// DMA_WRITING(1) + PSTART(1) + PSTOP(1) + BNRY(1) + CURR(1) +
/// tx_buf_len(4) + tx_buf_bytes + local_mem(16384).
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    writer.write_all(&NE2K_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[COMMAND.load(Ordering::Relaxed)])?;
    writer.write_all(&[ISR.load(Ordering::Relaxed)])?;
    writer.write_all(&[IMR.load(Ordering::Relaxed)])?;
    writer.write_all(&RBCR.load(Ordering::Relaxed).to_le_bytes())?;
    writer.write_all(&REMOTE_DMA_ADDR.load(Ordering::Relaxed).to_le_bytes())?;
    writer.write_all(&REMOTE_DMA_REMAINING.load(Ordering::Relaxed).to_le_bytes())?;
    writer.write_all(&[DMA_WRITING.load(Ordering::Relaxed) as u8])?;
    writer.write_all(&[PSTART.load(Ordering::Relaxed)])?;
    writer.write_all(&[PSTOP.load(Ordering::Relaxed)])?;
    writer.write_all(&[BNRY.load(Ordering::Relaxed)])?;
    writer.write_all(&[CURR.load(Ordering::Relaxed)])?;
    {
        let tx = TX_BUFFER.lock().unwrap();
        let len = tx.len() as u32;
        writer.write_all(&len.to_le_bytes())?;
        writer.write_all(&tx)?;
    }
    {
        let mut mem = LOCAL_MEM.lock().unwrap();
        if mem.len() != LOCAL_MEM_SIZE {
            mem.resize(LOCAL_MEM_SIZE, 0);
        }
        writer.write_all(&mem)?;
    }
    Ok(())
}

pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut buf4 = [0u8; 4];
    let mut buf2 = [0u8; 2];
    let mut buf1 = [0u8; 1];

    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != NE2K_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("NE2000 version mismatch: expected {}, found {}", NE2K_SERIALIZATION_VERSION, ver),
        ));
    }
    reader.read_exact(&mut buf1)?;
    COMMAND.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    ISR.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    IMR.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf2)?;
    RBCR.store(u16::from_le_bytes(buf2), Ordering::Relaxed);
    reader.read_exact(&mut buf2)?;
    REMOTE_DMA_ADDR.store(u16::from_le_bytes(buf2), Ordering::Relaxed);
    reader.read_exact(&mut buf4)?;
    REMOTE_DMA_REMAINING.store(i32::from_le_bytes(buf4), Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    DMA_WRITING.store(buf1[0] != 0, Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    PSTART.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    PSTOP.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    BNRY.store(buf1[0], Ordering::Relaxed);
    reader.read_exact(&mut buf1)?;
    CURR.store(buf1[0], Ordering::Relaxed);
    {
        reader.read_exact(&mut buf4)?;
        let len = u32::from_le_bytes(buf4) as usize;
        let mut data = vec![0u8; len];
        reader.read_exact(&mut data)?;
        let mut tx = TX_BUFFER.lock().unwrap();
        *tx = data;
    }
    {
        let mut mem_data = vec![0u8; LOCAL_MEM_SIZE];
        reader.read_exact(&mut mem_data)?;
        let mut mem = LOCAL_MEM.lock().unwrap();
        *mem = mem_data;
    }
    Ok(())
}

// ---- Tests --------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_pages_empty_ring() {
        // Just after driver setup: BNRY=0x46, CURR=0x47, ring 0x46..0x80.
        // Ring has 58 pages total, 57 usable for RX data.
        assert_eq!(free_pages(0x46, 0x47, 0x46, 0x80), 57);
    }

    #[test]
    fn free_pages_full_ring() {
        // Full ring: CURR + 1 == BNRY (mod ring).
        assert_eq!(free_pages(0x47, 0x46, 0x46, 0x80), 1);
    }

    #[test]
    fn free_pages_half_full() {
        // BNRY at 0x46, CURR at 0x60: 0x60..0x80 unwritten plus
        // 0x46 (the one reserved slot) → 0x46 - 0x60 mod 58 = 38.
        let free = free_pages(0x46, 0x60, 0x46, 0x80);
        // Ring is 58 pages; used = 0x60 - 0x46 = 26 pages between
        // BNRY+1 (0x47) and CURR (0x60) inclusive-exclusive = 25.
        // Free = 58 - 25 - 1 = 32.  Our formula computes (0x46 -
        // 0x60) rem 58 = 32.  Matches.
        assert_eq!(free, 32);
    }

    #[test]
    fn next_page_no_wrap() {
        assert_eq!(next_page(0x46, 1, 0x46, 0x80), 0x47);
        assert_eq!(next_page(0x50, 4, 0x46, 0x80), 0x54);
    }

    #[test]
    fn next_page_wraps() {
        // 0x7E + 4 pages in a 0x46..0x80 ring = 0x7E → 0x7F → 0x46
        // → 0x47 → 0x48 → 0x48?  No: 4 pages after 0x7E = 0x82, mod
        // 58 (ring size), offset from 0x46 is (0x7E - 0x46 + 4) % 58
        // = (56 + 4) % 58 = 2, so 0x46 + 2 = 0x48.
        assert_eq!(next_page(0x7E, 4, 0x46, 0x80), 0x48);
    }

    /// Test-only reset — wipes the ring state so tests don't bleed
    /// into each other.  Not marked pub(crate) because it's only
    /// compiled under `cfg(test)` and only the in-file module uses
    /// it.
    fn reset_for_test() {
        COMMAND.store(0x00, Ordering::Relaxed); // not STOP
        ISR.store(0, Ordering::Relaxed);
        IMR.store(0, Ordering::Relaxed);
        RBCR.store(0, Ordering::Relaxed);
        REMOTE_DMA_ADDR.store(0, Ordering::Relaxed);
        REMOTE_DMA_REMAINING.store(0, Ordering::Relaxed);
        DMA_WRITING.store(false, Ordering::Relaxed);
        PSTART.store(0x46, Ordering::Relaxed);
        PSTOP.store(0x80, Ordering::Relaxed);
        BNRY.store(0x46, Ordering::Relaxed);
        CURR.store(0x47, Ordering::Relaxed);
        TX_BUFFER.lock().unwrap().clear();
        LOCAL_MEM.lock().unwrap().clear();
        RX_LOG_ENABLED.store(false, Ordering::Relaxed);
    }

    /// Serialize ring-state tests behind a mutex — they share the
    /// global statics above, and cargo test runs tests in parallel
    /// by default.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Acquire `TEST_LOCK`, tolerating poison from a previous
    /// failed test.  Earlier test runs during a refactor may
    /// leave the lock poisoned; for these pure-data tests we
    /// just reset state and continue.
    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        match TEST_LOCK.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        }
    }

    #[test]
    fn push_rx_writes_header_and_pads_short_frame() {
        let _g = test_lock();
        reset_for_test();

        // 14-byte frame (Ethernet header only, no payload) — gets
        // padded to 60 bytes, plus 4 for the RX header = 64 bytes
        // total → 1 page.
        let frame = vec![0x11; 14];
        push_rx(&frame);

        assert_eq!(CURR.load(Ordering::Relaxed), 0x48);
        assert_eq!(ISR.load(Ordering::Relaxed) & ISR_PRX, ISR_PRX);

        // Header at page 0x47, bytes 0..3.
        with_local_mem(|mem| {
            let base = (0x47 - 0x40) * PAGE_SIZE;
            assert_eq!(mem[base + 0], 0x01); // RSR.PRX (good packet)
            assert_eq!(mem[base + 1], 0x48); // next page
            // Length = 4-byte header + 60-byte frame body = 64.
            // No phantom FCS trailer — Linux's ne2k-pci driver
            // reads frame_len = count - 4 bytes as the frame.
            let len = mem[base + 2] as u16 | ((mem[base + 3] as u16) << 8);
            assert_eq!(len, 64);
            // First 14 bytes of body match the frame.
            for i in 0..14 {
                assert_eq!(mem[base + RX_HEADER_LEN + i], 0x11, "byte {i}");
            }
            // Padding zeros after the 14 driver bytes.
            assert_eq!(mem[base + RX_HEADER_LEN + 14], 0);
        });
    }

    #[test]
    fn push_rx_raises_irq_when_imr_unmasked() {
        let _g = test_lock();
        reset_for_test();
        IMR.store(0x01, Ordering::Relaxed); // PRXE unmasked

        let frame = vec![0xAA; 14];
        push_rx(&frame);

        // Can't easily observe the PIC state from here without
        // dragging the whole CPU module in — but we *can* verify
        // the ISR bit is set and the mask enables it, which is the
        // guard update_irq() relies on.
        let isr = ISR.load(Ordering::Relaxed);
        let imr = IMR.load(Ordering::Relaxed);
        assert_ne!(isr & imr, 0, "ISR.PRX should be unmasked");
    }

    #[test]
    fn push_rx_drops_when_stopped() {
        let _g = test_lock();
        reset_for_test();
        COMMAND.store(CR_STOP, Ordering::Relaxed);

        push_rx(&[0; 14]);

        // CURR didn't move; ISR.PRX not set.
        assert_eq!(CURR.load(Ordering::Relaxed), 0x47);
        assert_eq!(ISR.load(Ordering::Relaxed) & ISR_PRX, 0);
    }

    #[test]
    fn rx_logging_off_by_default() {
        // Shipped default — no per-frame spam in normal linux runs.
        assert!(!RX_LOG_ENABLED.load(Ordering::Relaxed));
    }

    #[test]
    fn driver_read_flow_sees_injected_frame() {
        // Full round-trip: push a frame, then simulate the driver's
        // Remote Read DMA sequence that extracts it (set RSAR to the
        // ring page, set RBCR, issue CR with RD_READ, drain data
        // port).  This is exactly what ne2k-pci does after an IRQ.
        let _g = test_lock();
        reset_for_test();

        let mut frame = vec![0xAB; 42];
        frame[0..6].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        frame[6..12].copy_from_slice(&MAC);
        frame[12..14].copy_from_slice(&[0x08, 0x00]); // IPv4 ethertype
        push_rx(&frame);

        // Driver on page 0 sets RSAR=0x4700, RBCR=4 (read header).
        write8(0x08, 0x00); // RSAR0
        write8(0x09, 0x47); // RSAR1 (high byte)
        write8(0x0A, 4); // RBCR0
        write8(0x0B, 0); // RBCR1
        write8(0x00, CR_RD_READ); // issue Remote Read

        let status = read8(0x10);
        let next = read8(0x10);
        let len_lo = read8(0x10);
        let len_hi = read8(0x10);
        let len = len_lo as u16 | ((len_hi as u16) << 8);
        assert_eq!(status, 0x01, "RSR.PRX good-packet bit");
        assert_eq!(next, 0x48, "next page after header");
        // Body padded to 60 bytes + 4 header = 64 (no phantom FCS).
        assert_eq!(len, 64);

        // Now read the payload (the frame bytes) — driver sets
        // RSAR=0x4704 and RBCR=len-4.
        write8(0x08, 0x04); // RSAR0
        write8(0x09, 0x47); // RSAR1
        write8(0x0A, (len - 4) as u8); // RBCR0
        write8(0x0B, 0); // RBCR1
        write8(0x00, CR_RD_READ);

        let mut received = Vec::new();
        for _ in 0..(len - 4) {
            received.push(read8(0x10));
        }
        assert_eq!(
            &received[0..14],
            &frame[0..14],
            "ethernet header round-tripped"
        );
        assert_eq!(&received[14..42], &frame[14..42], "payload round-tripped");
        // Padding zeros for bytes 42..60.
        for i in 42..60 {
            assert_eq!(received[i], 0, "padding byte {i} is zero");
        }
    }
}
