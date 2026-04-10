//! Port I/O dispatch table.
//!
//! Currently every port access is unhandled — we just record the first N
//! unique `(width, direction, port)` tuples so that after a bounded run of
//! main_loop the caller can dump a summary of what SeaBIOS actually poked.
//! Real devices (PIT, RTC, UART, IDE, …) will replace entries here as they
//! come online.

use std::sync::Mutex;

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

/// One recorded access. `count` is the number of times the same
/// (width, dir, port) tuple has been seen since the last `take_log`.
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

/// Drain the unique-access log. Call after running main_loop to see what the
/// guest touched.
pub fn take_log() -> Vec<LogEntry> {
    let mut guard = LOG.lock().unwrap();
    std::mem::take(&mut guard.entries)
}

// ---- read path --------------------------------------------------------------

pub fn read8(port: u16) -> u8 {
    LOG.lock().unwrap().record(Width::Byte, Dir::Read, port, None);
    0xFF
}

pub fn read16(port: u16) -> u16 {
    LOG.lock().unwrap().record(Width::Word, Dir::Read, port, None);
    0xFFFF
}

pub fn read32(port: u16) -> u32 {
    LOG.lock().unwrap().record(Width::Dword, Dir::Read, port, None);
    0xFFFF_FFFF
}

// ---- write path -------------------------------------------------------------

pub fn write8(port: u16, value: u8) {
    LOG.lock()
        .unwrap()
        .record(Width::Byte, Dir::Write, port, Some(value as u32));
}

pub fn write16(port: u16, value: u16) {
    LOG.lock()
        .unwrap()
        .record(Width::Word, Dir::Write, port, Some(value as u32));
}

pub fn write32(port: u16, value: u32) {
    LOG.lock()
        .unwrap()
        .record(Width::Dword, Dir::Write, port, Some(value));
}
