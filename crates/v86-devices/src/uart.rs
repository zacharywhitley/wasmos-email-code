//! Minimal 16550-ish UART at 0x3F8 (COM1).
//!
//! Output-only: we report THR empty at all times so the guest can write
//! bytes immediately, and every byte written to the data register is
//! streamed to stderr. Input is not supported (LSR.DR is always clear)
//! and interrupts are never asserted. This is the smallest subset that
//! lets a Linux `console=ttyS0 earlyprintk=serial` kernel produce output.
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

use core::sync::atomic::{AtomicU8, Ordering};

// LSR bits we advertise.
const LSR_DR: u8 = 0x01; // data ready (never set — no input)
const LSR_THRE: u8 = 0x20; // transmitter holding register empty
const LSR_TEMT: u8 = 0x40; // transmitter empty

static IER: AtomicU8 = AtomicU8::new(0);
static LCR: AtomicU8 = AtomicU8::new(0);
static MCR: AtomicU8 = AtomicU8::new(0);
static SCRATCH: AtomicU8 = AtomicU8::new(0);

pub fn read8(port: u16) -> u8 {
    match port {
        0x3F8 => 0, // RBR — no input
        0x3F9 => IER.load(Ordering::Relaxed),
        0x3FA => 0x01, // IIR: "no interrupt pending"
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
            }
        }
        0x3F9 => IER.store(value, Ordering::Relaxed),
        0x3FA => {} // FCR — FIFO control, ignored
        0x3FB => LCR.store(value, Ordering::Relaxed),
        0x3FC => MCR.store(value, Ordering::Relaxed),
        0x3FD => {} // LSR is read-only
        0x3FE => {} // MSR is read-only
        0x3FF => SCRATCH.store(value, Ordering::Relaxed),
        _ => {}
    }
}
