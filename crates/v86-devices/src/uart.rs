//! Minimal 16550-ish UART at 0x3F8 (COM1).
//!
//! Output-only: we report THR empty at all times so the guest can write
//! bytes immediately, and every byte written to the data register is
//! streamed to stderr. Input is not supported (LSR.DR is always clear).
//!
//! IRQ-driven TX: once the kernel enables the "THR empty" interrupt
//! (IER bit 1), we raise IRQ4 after every byte written to THR, so that
//! Linux's 8250 ISR comes back and drains the next byte from the kernel
//! TTY buffer.  Without this, only the first byte of any write(2) burst
//! reaches the port — the driver writes one byte, enables the interrupt,
//! and then blocks forever waiting for the TX-empty edge.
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

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use v86_core::cpu::{cpu as v86cpu, pic};

// LSR bits we advertise.
const LSR_DR: u8 = 0x01; // data ready (never set — no input)
const LSR_THRE: u8 = 0x20; // transmitter holding register empty
const LSR_TEMT: u8 = 0x40; // transmitter empty

// IER bits.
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
        0x3F8 => 0, // RBR — no input
        0x3F9 => IER.load(Ordering::Relaxed),
        0x3FA => {
            // Report and clear the TX-empty pending flag.  Bits 0..3:
            //   000_1 = no interrupt pending
            //   001_0 = THR empty (TX)
            if TX_IRQ_PENDING.swap(false, Ordering::Relaxed) {
                0x02
            } else {
                0x01
            }
        }
        0x3FB => LCR.load(Ordering::Relaxed),
        0x3FC => MCR.load(Ordering::Relaxed),
        0x3FD => LSR_THRE | LSR_TEMT | (LSR_DR & 0),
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
