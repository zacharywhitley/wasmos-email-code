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

use v86_devices::{clock, pit};

use crate::substrate::{DeviceDispatch, DispatchContext, DispatchError};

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
}
