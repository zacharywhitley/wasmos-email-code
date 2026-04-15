//! Concrete [`DeviceDispatch`] adapters bridging the substrate's
//! router to `v86-devices`' device implementations.
//!
//! The substrate's [`crate::substrate::ExecutionController`] routes
//! MMIO / PIO reads and writes through a
//! [`crate::substrate::DispatchRouter`] keyed on the machine's
//! [`crate::substrate::ResourceMap`].  For the router to actually
//! call into a device it needs a [`DeviceDispatch`] handler
//! registered under the device's id.
//!
//! ## Scope (commit C of the item 1–4 work)
//!
//! This module lands the first concrete adapter — [`PitDispatchAdapter`]
//! for the 8253 PIT.  The goal is to prove the end-to-end path:
//! `controller.pio_read("v86-machine", 0x43, Byte)` should route
//! through the substrate router, reach the adapter, and return a
//! real value read from `v86_devices::pit`.
//!
//! ## Why adapters coexist with v86-core's direct dispatch
//!
//! The `v86-core` interpreter does its own port I/O through a
//! module-private dispatch table that was set up at
//! `v86_devices::init` time — i.e. when the guest executes IN/OUT,
//! v86-core calls `v86_devices::pit::read_counter` directly, **not**
//! through the substrate router.  The substrate router is therefore
//! a **parallel** dispatch channel for host-side consumers
//! (diagnostics tools, tests, future substrate-gated execution
//! cores that route through the router instead of going direct).
//!
//! When the eventual multi-backend refactor routes v86-core's
//! dispatch through the substrate, these adapters become the single
//! path.  Until then they are the observable seam that proves the
//! substrate router works end-to-end.

use v86_devices::{clock, cmos, ide, ne2k_pci, pci, pit, uart};

use crate::substrate::{AccessWidth, DeviceDispatch, DispatchContext, DispatchError};

// ----------------------------------------------------------------
// PitDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the 8253 PIT.
///
/// Ports `0x40..0x43`:
///
/// | offset | read           | write                 |
/// |--------|----------------|-----------------------|
/// | 0      | counter 0 read | counter 0 reload write|
/// | 1      | counter 1 read | counter 1 reload write|
/// | 2      | counter 2 read | counter 2 reload write|
/// | 3      | —              | control-word write    |
///
/// Counter reads / writes call the pit module's byte-oriented
/// helpers; reads pass a fresh `now_ms` so latch-on-read samples
/// the current tick.  Wider-than-byte accesses are rejected with
/// [`DispatchError::UnsupportedWidth`] since the PIT registers are
/// all byte-wide.
pub struct PitDispatchAdapter;

impl PitDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for PitDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for PitDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        if ctx.width.bytes() != 1 {
            return Err(DispatchError::UnsupportedWidth {
                width: ctx.width,
                register: format!("PIT offset {:#x}", ctx.offset),
            });
        }
        match ctx.offset {
            0 | 1 | 2 => {
                let now_ms = clock::now_ms();
                let value = pit::read_counter(ctx.offset as usize, now_ms);
                Ok(value as u64)
            }
            3 => Err(DispatchError::AccessViolation {
                reason: "PIT control word register (0x43) is write-only".into(),
            }),
            other => Err(DispatchError::AccessViolation {
                reason: format!("PIT offset {:#x} is not a defined register", other),
            }),
        }
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        if ctx.width.bytes() != 1 {
            return Err(DispatchError::UnsupportedWidth {
                width: ctx.width,
                register: format!("PIT offset {:#x}", ctx.offset),
            });
        }
        let byte = (value & 0xFF) as u8;
        // clock::now_ms() dereferences v86-core globals; only call
        // it when we actually need it (i.e. on the happy path).
        match ctx.offset {
            0 | 1 | 2 => {
                let now_ms = clock::now_ms();
                pit::write_counter(ctx.offset as usize, byte, now_ms);
                Ok(())
            }
            3 => {
                let now_ms = clock::now_ms();
                pit::write_control(byte, now_ms);
                Ok(())
            }
            other => Err(DispatchError::AccessViolation {
                reason: format!("PIT offset {:#x} is not a defined register", other),
            }),
        }
    }
}

// ----------------------------------------------------------------
// RtcDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the MC146818 RTC / CMOS chip.
///
/// Ports `0x70..0x71`:
///
/// | offset | read        | write              |
/// |--------|-------------|--------------------|
/// | 0      | — (WO)      | `cmos::write_index`|
/// | 1      | `read_data` | `cmos::write_data` |
///
/// Byte-wide only; wider accesses return [`DispatchError::UnsupportedWidth`].
/// Port 0x70 (index register) is write-only on real x86 — reads
/// return [`DispatchError::AccessViolation`].
pub struct RtcDispatchAdapter;

impl RtcDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for RtcDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for RtcDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        require_byte(ctx, "RTC")?;
        match ctx.offset {
            0 => Err(DispatchError::AccessViolation {
                reason: "RTC index register (0x70) is write-only".into(),
            }),
            1 => Ok(cmos::read_data() as u64),
            other => Err(DispatchError::AccessViolation {
                reason: format!("RTC offset {:#x} is not a defined register", other),
            }),
        }
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        require_byte(ctx, "RTC")?;
        let byte = (value & 0xFF) as u8;
        match ctx.offset {
            0 => {
                cmos::write_index(byte);
                Ok(())
            }
            1 => {
                cmos::write_data(byte);
                Ok(())
            }
            other => Err(DispatchError::AccessViolation {
                reason: format!("RTC offset {:#x} is not a defined register", other),
            }),
        }
    }
}

// ----------------------------------------------------------------
// UartDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the 16550 UART at COM1 (ports `0x3F8..0x3FF`).
///
/// Delegates byte accesses to `uart::read8` / `uart::write8` using
/// the absolute port number.  The UART module only exposes byte-wide
/// entry points, so wider accesses return
/// [`DispatchError::UnsupportedWidth`].
pub struct UartDispatchAdapter;

impl UartDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for UartDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for UartDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        require_byte(ctx, "UART")?;
        let port = ctx.absolute_addr as u16;
        Ok(uart::read8(port) as u64)
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        require_byte(ctx, "UART")?;
        let port = ctx.absolute_addr as u16;
        uart::write8(port, (value & 0xFF) as u8);
        Ok(())
    }
}

// ----------------------------------------------------------------
// IdeDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the primary ATA PIO channel.
///
/// Two I/O windows declared by the device plane:
///
///   * `0x1F0..0x1F7` — task-file (command / data / LBA / status).
///   * `0x3F6`       — device control / alt-status.
///
/// Supports byte / word / long reads via `ide::read8` / `read16` /
/// `read32`.  Writes are byte-only — the v86-devices IDE module
/// doesn't expose `write16`/`write32` yet, so wider writes return
/// [`DispatchError::UnsupportedWidth`].  This is fine for the
/// substrate's parallel-dispatch role; the hot guest path still
/// flows directly through v86-core's port table.
pub struct IdeDispatchAdapter;

impl IdeDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for IdeDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for IdeDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        let port = ctx.absolute_addr as u16;
        match ctx.width {
            AccessWidth::Byte => Ok(ide::read8(port) as u64),
            AccessWidth::Word => Ok(ide::read16(port) as u64),
            AccessWidth::Long => Ok(ide::read32(port) as u64),
            AccessWidth::Quad => Err(DispatchError::UnsupportedWidth {
                width: ctx.width,
                register: format!("IDE port {:#x}", port),
            }),
        }
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        require_byte(ctx, "IDE")?;
        let port = ctx.absolute_addr as u16;
        ide::write8(port, (value & 0xFF) as u8);
        Ok(())
    }
}

// ----------------------------------------------------------------
// PciRootDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the PCI configuration mechanism #1 ports
/// `0xCF8..0xCFF`:
///
///   * `0xCF8..0xCFB` — CONFIG_ADDRESS (4 bytes)
///   * `0xCFC..0xCFF` — CONFIG_DATA    (4 bytes)
///
/// Supports 8/16/32-bit accesses on both windows, matching the
/// PCI module's exposed entry points.
pub struct PciRootDispatchAdapter;

impl PciRootDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for PciRootDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for PciRootDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        // 0..=3 = CONFIG_ADDRESS; 4..=7 = CONFIG_DATA.
        let in_addr = ctx.offset < 4;
        let byte_offset = (ctx.offset & 0x3) as u8;
        match (in_addr, ctx.width) {
            (true, AccessWidth::Byte) => {
                Ok(pci::config_address_read8(byte_offset) as u64)
            }
            (true, AccessWidth::Word) => {
                Ok(pci::config_address_read16(byte_offset) as u64)
            }
            (true, AccessWidth::Long) => Ok(pci::config_address_read32() as u64),
            (false, AccessWidth::Byte) => {
                Ok(pci::config_data_read8(byte_offset) as u64)
            }
            (false, AccessWidth::Word) => {
                Ok(pci::config_data_read16(byte_offset) as u64)
            }
            (false, AccessWidth::Long) => Ok(pci::config_data_read32() as u64),
            (_, AccessWidth::Quad) => Err(DispatchError::UnsupportedWidth {
                width: ctx.width,
                register: "PCI config mechanism #1".into(),
            }),
        }
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        let in_addr = ctx.offset < 4;
        let byte_offset = (ctx.offset & 0x3) as u8;
        match (in_addr, ctx.width) {
            (true, AccessWidth::Byte) => {
                pci::config_address_write8(byte_offset, (value & 0xFF) as u8);
                Ok(())
            }
            (true, AccessWidth::Word) => {
                pci::config_address_write16(byte_offset, (value & 0xFFFF) as u16);
                Ok(())
            }
            (true, AccessWidth::Long) => {
                pci::config_address_write32((value & 0xFFFF_FFFF) as u32);
                Ok(())
            }
            (false, AccessWidth::Byte) => {
                pci::config_data_write8(byte_offset, (value & 0xFF) as u8);
                Ok(())
            }
            (false, AccessWidth::Word) => {
                pci::config_data_write16(byte_offset, (value & 0xFFFF) as u16);
                Ok(())
            }
            (false, AccessWidth::Long) => {
                pci::config_data_write32((value & 0xFFFF_FFFF) as u32);
                Ok(())
            }
            (_, AccessWidth::Quad) => Err(DispatchError::UnsupportedWidth {
                width: ctx.width,
                register: "PCI config mechanism #1".into(),
            }),
        }
    }
}

// ----------------------------------------------------------------
// Ne2kDispatchAdapter
// ----------------------------------------------------------------

/// [`DeviceDispatch`] for the emulated NE2000 (RTL8029AS).
///
/// The device plane declares a 32-byte I/O window at
/// [`ne2k_pci::IO_BASE`] (`0xC100`).  The NE2000 module exposes
/// byte-wide entry points keyed on the offset within the window;
/// this adapter passes `ctx.offset` straight through.
pub struct Ne2kDispatchAdapter;

impl Ne2kDispatchAdapter {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for Ne2kDispatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceDispatch for Ne2kDispatchAdapter {
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
        require_byte(ctx, "NE2000")?;
        Ok(ne2k_pci::read8(ctx.offset as u16) as u64)
    }

    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError> {
        require_byte(ctx, "NE2000")?;
        ne2k_pci::write8(ctx.offset as u16, (value & 0xFF) as u8);
        Ok(())
    }
}

// ----------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------

/// Enforce a byte-wide access on `ctx`, returning
/// [`DispatchError::UnsupportedWidth`] labelled with `device` on
/// any wider access.
fn require_byte(
    ctx: &DispatchContext,
    device: &str,
) -> Result<(), DispatchError> {
    if ctx.width.bytes() != 1 {
        return Err(DispatchError::UnsupportedWidth {
            width: ctx.width,
            register: format!("{} offset {:#x}", device, ctx.offset),
        });
    }
    Ok(())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::{AccessWidth, IoKind};

    fn ctx(offset: u64, width: AccessWidth) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: 0x0040 + offset,
            offset,
            width,
        }
    }

    // Happy-path read/write tests would require v86-core + pit
    // globals to be initialised, which unit-test context doesn't do.
    // The tests below only exercise paths that return early (width
    // check, offset check, write-only register) so they are safe
    // to run on the host target without touching PIT state.

    #[test]
    fn read_rejects_word_access_with_unsupported_width() {
        let mut a = PitDispatchAdapter::new();
        let err = a.read(&ctx(0, AccessWidth::Word)).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn read_rejects_control_word_register_as_write_only() {
        let mut a = PitDispatchAdapter::new();
        let err = a.read(&ctx(3, AccessWidth::Byte)).unwrap_err();
        match err {
            DispatchError::AccessViolation { reason } => {
                assert!(reason.contains("write-only"));
            }
            other => panic!("expected AccessViolation, got {other:?}"),
        }
    }

    #[test]
    fn read_rejects_out_of_range_offset() {
        let mut a = PitDispatchAdapter::new();
        let err = a.read(&ctx(7, AccessWidth::Byte)).unwrap_err();
        assert!(matches!(err, DispatchError::AccessViolation { .. }));
    }

    #[test]
    fn write_rejects_word_access_with_unsupported_width() {
        let mut a = PitDispatchAdapter::new();
        let err = a.write(&ctx(0, AccessWidth::Long), 0).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn write_rejects_out_of_range_offset() {
        let mut a = PitDispatchAdapter::new();
        let err = a.write(&ctx(5, AccessWidth::Byte), 0).unwrap_err();
        assert!(matches!(err, DispatchError::AccessViolation { .. }));
    }

    #[test]
    fn default_matches_new() {
        let _a: PitDispatchAdapter = Default::default();
    }

    // ---- RtcDispatchAdapter ----
    //
    // Happy-path tests would need cmos to be initialised.  We only
    // exercise the safe error paths here.

    fn rtc_ctx(offset: u64, width: AccessWidth) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: 0x70 + offset,
            offset,
            width,
        }
    }

    #[test]
    fn rtc_read_rejects_index_register_as_write_only() {
        let mut a = RtcDispatchAdapter::new();
        let err = a.read(&rtc_ctx(0, AccessWidth::Byte)).unwrap_err();
        match err {
            DispatchError::AccessViolation { reason } => {
                assert!(reason.contains("write-only"));
            }
            other => panic!("expected AccessViolation, got {other:?}"),
        }
    }

    #[test]
    fn rtc_read_rejects_word_width() {
        let mut a = RtcDispatchAdapter::new();
        let err = a.read(&rtc_ctx(1, AccessWidth::Word)).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn rtc_read_rejects_out_of_range() {
        let mut a = RtcDispatchAdapter::new();
        let err = a.read(&rtc_ctx(5, AccessWidth::Byte)).unwrap_err();
        assert!(matches!(err, DispatchError::AccessViolation { .. }));
    }

    #[test]
    fn rtc_write_rejects_long_width() {
        let mut a = RtcDispatchAdapter::new();
        let err = a.write(&rtc_ctx(0, AccessWidth::Long), 0).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn rtc_write_rejects_out_of_range() {
        let mut a = RtcDispatchAdapter::new();
        let err = a.write(&rtc_ctx(5, AccessWidth::Byte), 0).unwrap_err();
        assert!(matches!(err, DispatchError::AccessViolation { .. }));
    }

    // ---- UartDispatchAdapter ----

    fn uart_ctx(offset: u64, width: AccessWidth) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: 0x3F8 + offset,
            offset,
            width,
        }
    }

    #[test]
    fn uart_read_rejects_long_width() {
        let mut a = UartDispatchAdapter::new();
        let err = a.read(&uart_ctx(0, AccessWidth::Long)).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn uart_write_rejects_word_width() {
        let mut a = UartDispatchAdapter::new();
        let err = a.write(&uart_ctx(0, AccessWidth::Word), 0).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    // ---- IdeDispatchAdapter ----

    fn ide_ctx(
        absolute: u64,
        offset: u64,
        width: AccessWidth,
    ) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: absolute,
            offset,
            width,
        }
    }

    #[test]
    fn ide_write_rejects_word_width() {
        let mut a = IdeDispatchAdapter::new();
        let err = a
            .write(&ide_ctx(0x1F0, 0, AccessWidth::Word), 0)
            .unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn ide_write_rejects_long_width() {
        let mut a = IdeDispatchAdapter::new();
        let err = a
            .write(&ide_ctx(0x1F0, 0, AccessWidth::Long), 0)
            .unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn ide_read_rejects_quad_width() {
        let mut a = IdeDispatchAdapter::new();
        let err = a
            .read(&ide_ctx(0x1F0, 0, AccessWidth::Quad))
            .unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    // ---- PciRootDispatchAdapter ----

    fn pci_ctx(offset: u64, width: AccessWidth) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: 0xCF8 + offset,
            offset,
            width,
        }
    }

    #[test]
    fn pci_root_rejects_quad_read() {
        let mut a = PciRootDispatchAdapter::new();
        let err = a.read(&pci_ctx(0, AccessWidth::Quad)).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn pci_root_rejects_quad_write() {
        let mut a = PciRootDispatchAdapter::new();
        let err = a
            .write(&pci_ctx(4, AccessWidth::Quad), 0)
            .unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    // ---- Ne2kDispatchAdapter ----

    fn ne2k_ctx(offset: u64, width: AccessWidth) -> DispatchContext {
        DispatchContext {
            kind: IoKind::Pio,
            absolute_addr: 0xC100 + offset,
            offset,
            width,
        }
    }

    #[test]
    fn ne2k_read_rejects_word_width() {
        let mut a = Ne2kDispatchAdapter::new();
        let err = a.read(&ne2k_ctx(0, AccessWidth::Word)).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn ne2k_write_rejects_long_width() {
        let mut a = Ne2kDispatchAdapter::new();
        let err = a.write(&ne2k_ctx(0, AccessWidth::Long), 0).unwrap_err();
        assert!(matches!(err, DispatchError::UnsupportedWidth { .. }));
    }

    #[test]
    fn adapter_defaults_match_new() {
        let _: RtcDispatchAdapter = Default::default();
        let _: UartDispatchAdapter = Default::default();
        let _: IdeDispatchAdapter = Default::default();
        let _: PciRootDispatchAdapter = Default::default();
        let _: Ne2kDispatchAdapter = Default::default();
    }
}
