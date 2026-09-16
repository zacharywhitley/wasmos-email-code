//! Minimal 16550-ish UART at 0x3F8 (COM1) with interrupt-driven TX and
//! polled RX.
//!
//! TX: every byte written to THR is streamed to stderr immediately.
//! When the guest has enabled IER.THRI we also raise IRQ4 after every
//! byte so the 8250 ISR comes back for the next one; without this the
//! driver writes one byte, enables the interrupt, and blocks forever
//! waiting for the TX-empty edge.
//!
//! RX: main.rs polls host stdin in a non-blocking loop and calls
//! `push_rx` to push bytes into our FIFO.  When IER.ERBFI is enabled
//! we raise IRQ4 on every push (and immediately when the interrupt is
//! enabled if there's already data queued).
//!
//! Register layout with DLAB (Divisor Latch Access Bit) = 0:
//!   0x3F8  THR / RBR  data register (write = transmit; read = receive)
//!   0x3F9  IER        interrupt enable register
//!   0x3FA  IIR / FCR  interrupt identification / FIFO control
//!   0x3FB  LCR        line control
//!   0x3FC  MCR        modem control
//!   0x3FD  LSR        line status   (read-only)
//!   0x3FE  MSR        modem status  (read-only)
//!   0x3FF  SCR        scratch

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::collections::VecDeque;
use std::sync::Mutex;

use v86_core::cpu::{cpu as v86cpu, pic};

// LSR bits we advertise.
const LSR_DR: u8 = 0x01; // data ready (receiver has bytes for the guest)
const LSR_THRE: u8 = 0x20; // transmitter holding register empty
const LSR_TEMT: u8 = 0x40; // transmitter empty

// IER bits.
const IER_ERBFI: u8 = 0x01; // received data available interrupt enable
const IER_THRI: u8 = 0x02; // transmit holding register empty interrupt enable

// COM1 wire-IRQ is 4 on a PC.
const COM1_IRQ: u8 = 4;

static IER: AtomicU8 = AtomicU8::new(0);
static LCR: AtomicU8 = AtomicU8::new(0);
static MCR: AtomicU8 = AtomicU8::new(0);
static SCRATCH: AtomicU8 = AtomicU8::new(0);

/// Latched TX-empty interrupt.  Set whenever we consume a byte and TX
/// interrupts are enabled; cleared when the guest reads IIR.
static TX_IRQ_PENDING: AtomicBool = AtomicBool::new(false);

/// Latched RX data-available interrupt.  Set when bytes land in the RX
/// FIFO and RX interrupts are enabled; cleared when the guest reads IIR.
static RX_IRQ_PENDING: AtomicBool = AtomicBool::new(false);

/// RX staging area for bytes that arrive from the host before the guest
/// driver has finished initialising the port.  Linux's 8250 driver
/// issues several RBR reads during its probe to flush any stale
/// hardware state, BEFORE enabling IER.ERBFI — if we expose real data
/// to those init reads we lose the first few bytes of every burst.
/// Bytes wait here until IER.ERBFI transitions 0 → 1 and then get
/// promoted into RX_FIFO in one shot.
static RX_STAGING: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

/// Actual visible RX FIFO.  Only populated once the driver is ready.
static RX_FIFO: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

/// `true` once we believe the 8250 driver has finished its init probes
/// and can safely receive real RX data.  Flipped by `mark_driver_ready`
/// which main.rs calls after a warm-up period of main_loop cycles.
static DRIVER_READY: AtomicBool = AtomicBool::new(false);

/// Number of main_loop iterations to wait before considering RX
/// bytes "safe to deliver".  Default tuned for Linux's 8250 driver
/// probe (8000).  Override via V86_UART_WARMUP for OVMF or other
/// firmware that probes the port late.
static WARMUP_THRESHOLD: AtomicU32 = AtomicU32::new(8000);

pub fn set_warmup_threshold(cycles: u32) {
    WARMUP_THRESHOLD.store(cycles, Ordering::Relaxed);
}

/// Query whether the UART driver has completed its init probes
/// and is ready to receive real RX data. Used by the console
/// state machine to gate lifecycle transitions.
pub fn driver_ready() -> bool {
    DRIVER_READY.load(Ordering::Relaxed)
}

/// Count of main_loop cycles observed since component start, used to
/// decide when to flip DRIVER_READY.  Bumped by `tick()`.
static TICK_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Called once per main_loop iteration from main.rs.  Bumps the tick
/// counter; once it passes the warm-up threshold we promote any staged
/// bytes into the visible FIFO and switch push_rx into direct-push mode.
pub fn tick() {
    if DRIVER_READY.load(Ordering::Relaxed) {
        return;
    }
    let n = TICK_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
    // Wait until the initramfs shell has finished opening /dev/ttyS0
    // for stdin/stdout/stderr (which triggers extra driver init /
    // stale-clearing reads each time).  Empirically ~8000 main_loop
    // iterations gets past the init script's exec redirection and
    // into busybox sh reading from the tty.
    if n >= WARMUP_THRESHOLD.load(Ordering::Relaxed) {
        DRIVER_READY.store(true, Ordering::Relaxed);
        promote_staging_to_fifo();
        if rx_has_data() && IER.load(Ordering::Relaxed) & IER_ERBFI != 0 {
            RX_IRQ_PENDING.store(true, Ordering::Relaxed);
            pic::clear_irq(COM1_IRQ);
            pic::set_irq(COM1_IRQ);
        }
    }
}

/// Push bytes from the host.  Called from outside interpreter context
/// (from main.rs's poll_stdin between main_loop iterations), so we only
/// set the PIC pending bit — never call `v86cpu::handle_irqs` — and
/// let the next main_loop iteration pick the interrupt up at an
/// instruction boundary.
pub fn push_rx(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if DRIVER_READY.load(Ordering::Relaxed) {
        // Post-warmup: land directly in the visible FIFO.
        {
            let mut fifo = RX_FIFO.lock().unwrap();
            fifo.extend(bytes.iter().copied());
        }
        if IER.load(Ordering::Relaxed) & IER_ERBFI != 0 {
            RX_IRQ_PENDING.store(true, Ordering::Relaxed);
            pic::clear_irq(COM1_IRQ);
            pic::set_irq(COM1_IRQ);
        }
    } else {
        // Warmup period — stash in staging until tick() flips us ready.
        let mut staging = RX_STAGING.lock().unwrap();
        staging.extend(bytes.iter().copied());
    }
}

fn promote_staging_to_fifo() {
    let mut staging = RX_STAGING.lock().unwrap();
    if staging.is_empty() {
        return;
    }
    let mut fifo = RX_FIFO.lock().unwrap();
    fifo.append(&mut staging);
}

fn rx_has_data() -> bool {
    !RX_FIFO.lock().unwrap().is_empty()
}

fn rx_pop() -> Option<u8> {
    RX_FIFO.lock().unwrap().pop_front()
}

unsafe fn raise_com1_irq() {
    // Edge-retrigger like the PIT does: clear then set so pic::set_irq's
    // "new edge" check passes, then immediately dispatch interrupts so
    // the interpreter picks up the pending IRQ on its next safe boundary.
    pic::clear_irq(COM1_IRQ);
    pic::set_irq(COM1_IRQ);
    v86cpu::handle_irqs();
}

pub fn read8(port: u16) -> u8 {
    match port {
        0x3F8 => {
            // RBR — receive buffer register.  Pop from the FIFO.  The
            // 8250 ISR loops reading LSR.DR then RBR as long as DR is
            // set, so we just need to keep LSR.DR accurate.
            rx_pop().unwrap_or(0)
        }
        0x3F9 => IER.load(Ordering::Relaxed),
        0x3FA => {
            // Report the highest-priority pending interrupt and clear it.
            // IIR encoding (bits 0..3):
            //   000_1 = no interrupt pending
            //   010_0 = RX data available (priority 2, higher than TX)
            //   001_0 = THR empty (priority 3)
            if RX_IRQ_PENDING.swap(false, Ordering::Relaxed) {
                0x04
            } else if TX_IRQ_PENDING.swap(false, Ordering::Relaxed) {
                0x02
            } else {
                0x01
            }
        }
        0x3FB => LCR.load(Ordering::Relaxed),
        0x3FC => MCR.load(Ordering::Relaxed),
        0x3FD => {
            let dr = if rx_has_data() { LSR_DR } else { 0 };
            LSR_THRE | LSR_TEMT | dr
        }
        0x3FE => 0x00, // MSR: nothing asserted
        0x3FF => SCRATCH.load(Ordering::Relaxed),
        _ => 0xFF,
    }
}

pub fn write8(port: u16, value: u8) {
    match port {
        0x3F8 => {
            // With DLAB=1 this is the divisor latch LSB — ignore baud rate.
            if LCR.load(Ordering::Relaxed) & 0x80 == 0 {
                eprint!("{}", value as char);
                use std::io::Write;
                let _ = std::io::stderr().flush();
                TX_LOG.lock().unwrap().push_back(value);

                // THR was consumed → THRE is immediately true.  If TX
                // interrupts are enabled, latch a pending edge and raise
                // IRQ4 so the kernel ISR comes back for the next byte.
                if IER.load(Ordering::Relaxed) & IER_THRI != 0 {
                    TX_IRQ_PENDING.store(true, Ordering::Relaxed);
                    unsafe { raise_com1_irq() };
                }
            }
        }
        0x3F9 => {
            let old = IER.swap(value, Ordering::Relaxed);
            // Edge: TX interrupt newly enabled and THRE is always true in
            // our model → fire immediately so the driver sees the ready
            // state instead of waiting for a level change that never
            // happens.
            if (value & IER_THRI != 0) && (old & IER_THRI == 0) {
                TX_IRQ_PENDING.store(true, Ordering::Relaxed);
                unsafe { raise_com1_irq() };
            }
            // Edge: RX interrupt newly enabled while the FIFO already has
            // data (warmup already promoted it) → fire immediately.
            if (value & IER_ERBFI != 0) && (old & IER_ERBFI == 0) && rx_has_data() {
                RX_IRQ_PENDING.store(true, Ordering::Relaxed);
                unsafe { raise_com1_irq() };
            }
        }
        0x3FA => {} // FCR — FIFO control, ignored
        0x3FB => LCR.store(value, Ordering::Relaxed),
        0x3FC => MCR.store(value, Ordering::Relaxed),
        0x3FD => {} // LSR is read-only
        0x3FE => {} // MSR is read-only
        0x3FF => SCRATCH.store(value, Ordering::Relaxed),
        _ => {}
    }
}

pub static TX_LOG: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

/// Get recent TX bytes (drains the log).
pub fn take_tx_log() -> Vec<u8> {
    let mut log = TX_LOG.lock().unwrap();
    log.drain(..).collect()
}

pub const UART_SERIALIZATION_VERSION: u32 = 1;

/// Save UART state: version(4) + IER(1) + LCR(1) + MCR(1) +
/// SCRATCH(1) + TX_IRQ_PENDING(1) + RX_IRQ_PENDING(1) +
/// DRIVER_READY(1) + rx_fifo_len(4) + rx_fifo_bytes +
/// rx_staging_len(4) + rx_staging_bytes.
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    writer.write_all(&UART_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[IER.load(Ordering::Relaxed)])?;
    writer.write_all(&[LCR.load(Ordering::Relaxed)])?;
    writer.write_all(&[MCR.load(Ordering::Relaxed)])?;
    writer.write_all(&[SCRATCH.load(Ordering::Relaxed)])?;
    writer.write_all(&[TX_IRQ_PENDING.load(Ordering::Relaxed) as u8])?;
    writer.write_all(&[RX_IRQ_PENDING.load(Ordering::Relaxed) as u8])?;
    writer.write_all(&[DRIVER_READY.load(Ordering::Relaxed) as u8])?;
    {
        let fifo = RX_FIFO.lock().unwrap();
        let len = fifo.len() as u32;
        writer.write_all(&len.to_le_bytes())?;
        let (a, b) = fifo.as_slices();
        writer.write_all(a)?;
        writer.write_all(b)?;
    }
    {
        let staging = RX_STAGING.lock().unwrap();
        let len = staging.len() as u32;
        writer.write_all(&len.to_le_bytes())?;
        let (a, b) = staging.as_slices();
        writer.write_all(a)?;
        writer.write_all(b)?;
    }
    Ok(())
}

pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut ver = [0u8; 4];
    reader.read_exact(&mut ver)?;
    let ver = u32::from_le_bytes(ver);
    if ver != UART_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("UART version mismatch: expected {}, found {}", UART_SERIALIZATION_VERSION, ver),
        ));
    }
    let mut b1 = [0u8; 1];
    reader.read_exact(&mut b1)?;
    IER.store(b1[0], Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    LCR.store(b1[0], Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    MCR.store(b1[0], Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    SCRATCH.store(b1[0], Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    TX_IRQ_PENDING.store(b1[0] != 0, Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    RX_IRQ_PENDING.store(b1[0] != 0, Ordering::Relaxed);
    reader.read_exact(&mut b1)?;
    DRIVER_READY.store(b1[0] != 0, Ordering::Relaxed);
    {
        let mut len_buf = [0u8; 4];
        reader.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut data = vec![0u8; len];
        reader.read_exact(&mut data)?;
        let mut fifo = RX_FIFO.lock().unwrap();
        fifo.clear();
        fifo.extend(data.iter());
    }
    {
        let mut len_buf = [0u8; 4];
        reader.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut data = vec![0u8; len];
        reader.read_exact(&mut data)?;
        let mut staging = RX_STAGING.lock().unwrap();
        staging.clear();
        staging.extend(data.iter());
    }
    Ok(())
}
