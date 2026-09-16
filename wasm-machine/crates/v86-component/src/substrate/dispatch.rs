//! Device dispatch — Phase 4 of the Execution Substrate Interface.
//!
//! [`DispatchRouter`] is the substrate's authoritative router for
//! MMIO / PIO reads and writes.  It answers three questions on
//! every access:
//!
//!   * which device owns this address?
//!   * is the access declared in the [`ResourceMap`]?
//!   * did the device return an error?
//!
//! Per §10 the resource map is authoritative and undeclared accesses
//! become faults.  Per §21.2 PIO is first-class alongside MMIO — the
//! router keys lookups on [`IoKind`] so a port at `0x0040` doesn't
//! collide with MMIO at the same guest physical address.
//!
//! ## Integration
//!
//! The router is owned by the
//! [`super::executor::ExecutionController`] — one router per
//! machine, built from the instance's resource map at instantiation
//! time.  Device implementations are registered via
//! [`super::executor::ExecutionController::register_dispatch`] after
//! the machine reaches `BootReady`.
//!
//! ## Event collection
//!
//! Devices expose a [`DeviceDispatch::poll_events`] hook that the
//! substrate drains between execution slices.  The router's
//! [`DispatchRouter::drain_events`] method collects host-injected
//! events and device-polled events in one pass, producing a
//! deterministic ordering (injected first, then devices in
//! device-id lexicographic order).

use std::collections::{HashMap, VecDeque};

use super::events::{PendingEvent, PendingInterrupt};
use super::resource_map::{IoKind, ResourceMap};

// ----------------------------------------------------------------
// AccessWidth
// ----------------------------------------------------------------

/// Width of an MMIO or PIO access.
///
/// x86 supports 1/2/4/8-byte accesses; the substrate exposes them
/// uniformly so dispatchers don't have to pattern-match on raw
/// byte counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessWidth {
    Byte,
    Word,
    Long,
    Quad,
}

impl AccessWidth {
    pub const fn bytes(self) -> u8 {
        match self {
            AccessWidth::Byte => 1,
            AccessWidth::Word => 2,
            AccessWidth::Long => 4,
            AccessWidth::Quad => 8,
        }
    }

    pub const fn bits(self) -> u8 {
        self.bytes() * 8
    }

    /// Bitmask that isolates the active bits of a value of this width.
    pub const fn mask(self) -> u64 {
        match self {
            AccessWidth::Byte => 0xFF,
            AccessWidth::Word => 0xFFFF,
            AccessWidth::Long => 0xFFFF_FFFF,
            AccessWidth::Quad => u64::MAX,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            AccessWidth::Byte => "byte",
            AccessWidth::Word => "word",
            AccessWidth::Long => "long",
            AccessWidth::Quad => "quad",
        }
    }
}

impl std::fmt::Display for AccessWidth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// DispatchContext
// ----------------------------------------------------------------

/// Per-access context handed to a device's dispatch callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchContext {
    pub kind: IoKind,
    /// Absolute guest address (MMIO) or port number (PIO).
    pub absolute_addr: u64,
    /// Offset relative to the device's declared base address.
    pub offset: u64,
    pub width: AccessWidth,
}

// ----------------------------------------------------------------
// DispatchError / DispatchFault
// ----------------------------------------------------------------

/// Errors a device may return from its dispatch callbacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    /// Width is not supported at this register (e.g. 4-byte write
    /// to a 1-byte register).
    UnsupportedWidth {
        width: AccessWidth,
        register: String,
    },
    /// Register is read-only or write-only.
    AccessViolation { reason: String },
    /// Device raised an internal fault.  The substrate will wrap
    /// this in a [`super::types::FaultReport`] with class
    /// [`super::types::FaultClass::DeviceDispatchFailure`].
    DeviceFault { reason: String },
}

impl std::fmt::Display for DispatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DispatchError::UnsupportedWidth { width, register } => {
                write!(f, "unsupported {width} access to register {register}")
            }
            DispatchError::AccessViolation { reason } => {
                write!(f, "access violation: {reason}")
            }
            DispatchError::DeviceFault { reason } => {
                write!(f, "device fault: {reason}")
            }
        }
    }
}

impl std::error::Error for DispatchError {}

/// Substrate-level dispatch fault.  Produced by [`DispatchRouter`]
/// when an access cannot be routed or a device callback errors out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchFault {
    /// Address is not covered by any declared I/O range of the
    /// matching [`IoKind`].  Maps to
    /// [`super::types::FaultClass::UnmappedIo`].
    UnmappedIo { addr: u64, kind: IoKind },
    /// Address is declared but the owning device has no handler
    /// registered.  Maps to
    /// [`super::types::FaultClass::InvalidDeviceAccess`].
    NoHandler {
        addr: u64,
        kind: IoKind,
        device_id: String,
    },
    /// Registration attempt for a device id that is not referenced
    /// anywhere in the [`ResourceMap`].
    UnknownDevice { device_id: String },
    /// Device handler returned an error.  Maps to
    /// [`super::types::FaultClass::DeviceDispatchFailure`] (or
    /// [`super::types::FaultClass::InvalidDeviceAccess`] for access
    /// violations).
    DeviceError {
        device_id: String,
        error: DispatchError,
    },
}

impl std::fmt::Display for DispatchFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DispatchFault::UnmappedIo { addr, kind } => {
                write!(f, "unmapped {} access at {:#x}", kind.as_str(), addr)
            }
            DispatchFault::NoHandler { addr, kind, device_id } => write!(
                f,
                "no handler for {} access at {:#x} (device {})",
                kind.as_str(),
                addr,
                device_id
            ),
            DispatchFault::UnknownDevice { device_id } => write!(
                f,
                "device '{device_id}' is not referenced by the resource map"
            ),
            DispatchFault::DeviceError { device_id, error } => {
                write!(f, "device '{device_id}': {error}")
            }
        }
    }
}

impl std::error::Error for DispatchFault {}

// ----------------------------------------------------------------
// DeviceDispatch trait
// ----------------------------------------------------------------

/// Device-side dispatch hook.  Implemented by v86-devices code for
/// each device that participates in substrate-level routing.
pub trait DeviceDispatch: Send {
    /// Read `ctx.width` bytes from this device.  `ctx.offset` is
    /// relative to the device's declared base address.
    fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError>;

    /// Write `value` (masked to `ctx.width`) to this device.
    fn write(
        &mut self,
        ctx: &DispatchContext,
        value: u64,
    ) -> Result<(), DispatchError>;

    /// Drain any pending events the device has queued since the
    /// last call.  Default returns an empty vec.
    fn poll_events(&mut self) -> Vec<PendingEvent> {
        Vec::new()
    }
}

// ----------------------------------------------------------------
// DispatchRouter
// ----------------------------------------------------------------

/// One-per-machine dispatch router.
pub struct DispatchRouter {
    map: ResourceMap,
    devices: HashMap<String, Box<dyn DeviceDispatch>>,
    /// Host-injected events awaiting delivery to the backend.
    /// Device-originated events are collected from
    /// [`DeviceDispatch::poll_events`] at drain time.
    injected_events: VecDeque<PendingEvent>,
}

impl DispatchRouter {
    pub fn new(map: ResourceMap) -> Self {
        Self {
            map,
            devices: HashMap::new(),
            injected_events: VecDeque::new(),
        }
    }

    pub fn resource_map(&self) -> &ResourceMap {
        &self.map
    }

    pub fn has_device(&self, device_id: &str) -> bool {
        self.devices.contains_key(device_id)
    }

    /// Register a device handler.  The device id must be referenced
    /// somewhere in the resource map (as an I/O range owner or an
    /// IRQ binding) — a device that is attached but not declared
    /// cannot participate in dispatch.
    pub fn register_device(
        &mut self,
        device_id: &str,
        dispatch: Box<dyn DeviceDispatch>,
    ) -> Result<(), DispatchFault> {
        if !self.map.referenced_device_ids().contains(device_id) {
            return Err(DispatchFault::UnknownDevice {
                device_id: device_id.into(),
            });
        }
        self.devices.insert(device_id.into(), dispatch);
        Ok(())
    }

    /// Perform a `width`-sized read at `addr`.
    pub fn read(
        &mut self,
        addr: u64,
        kind: IoKind,
        width: AccessWidth,
    ) -> Result<u64, DispatchFault> {
        let (device_id, offset) = self.lookup(addr, kind)?;
        let ctx = DispatchContext {
            kind,
            absolute_addr: addr,
            offset,
            width,
        };
        let dev = self.devices.get_mut(&device_id).ok_or_else(|| {
            DispatchFault::NoHandler {
                addr,
                kind,
                device_id: device_id.clone(),
            }
        })?;
        dev.read(&ctx)
            .map(|v| v & width.mask())
            .map_err(|e| DispatchFault::DeviceError {
                device_id,
                error: e,
            })
    }

    /// Perform a `width`-sized write at `addr` with `value`.
    pub fn write(
        &mut self,
        addr: u64,
        kind: IoKind,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), DispatchFault> {
        let (device_id, offset) = self.lookup(addr, kind)?;
        let ctx = DispatchContext {
            kind,
            absolute_addr: addr,
            offset,
            width,
        };
        let dev = self.devices.get_mut(&device_id).ok_or_else(|| {
            DispatchFault::NoHandler {
                addr,
                kind,
                device_id: device_id.clone(),
            }
        })?;
        dev.write(&ctx, value & width.mask())
            .map_err(|e| DispatchFault::DeviceError {
                device_id,
                error: e,
            })
    }

    /// Host-side interrupt injection.  Queues a
    /// [`PendingEvent::Interrupt`] for delivery on the next
    /// `drain_events` call.
    pub fn inject_interrupt(&mut self, irq: u8) {
        self.injected_events
            .push_back(PendingEvent::Interrupt(PendingInterrupt {
                irq,
                device_id: None,
                level_triggered: false,
            }));
    }

    /// Queue an arbitrary pending event.  Used for custom callbacks
    /// from host-side code.
    pub fn inject_event(&mut self, event: PendingEvent) {
        self.injected_events.push_back(event);
    }

    /// Drain all pending events — both host-injected and
    /// device-originated.  The returned vec is ordered: injected
    /// events first (insertion order), then device events in
    /// device-id lexicographic order for determinism.
    pub fn drain_events(&mut self) -> Vec<PendingEvent> {
        let mut out: Vec<PendingEvent> = self.injected_events.drain(..).collect();
        let mut ids: Vec<_> = self.devices.keys().cloned().collect();
        ids.sort();
        for id in ids {
            if let Some(dev) = self.devices.get_mut(&id) {
                out.extend(dev.poll_events());
            }
        }
        out
    }

    /// Peek at the host-injected queue without draining.
    /// Device-originated events are not included — they only
    /// materialise at `drain_events` time.
    pub fn peek_injected_events(&self) -> Vec<PendingEvent> {
        self.injected_events.iter().cloned().collect()
    }

    fn lookup(
        &self,
        addr: u64,
        kind: IoKind,
    ) -> Result<(String, u64), DispatchFault> {
        let range = self
            .map
            .find_io_range(addr, kind)
            .ok_or(DispatchFault::UnmappedIo { addr, kind })?;
        Ok((range.device_id.clone(), addr - range.base))
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::resource_map::{IoRange, IrqBinding, MemoryRegion};
    use std::cell::RefCell;
    use std::rc::Rc;

    // ---- AccessWidth ----

    #[test]
    fn access_width_bytes_and_bits() {
        assert_eq!(AccessWidth::Byte.bytes(), 1);
        assert_eq!(AccessWidth::Word.bytes(), 2);
        assert_eq!(AccessWidth::Long.bytes(), 4);
        assert_eq!(AccessWidth::Quad.bytes(), 8);
        assert_eq!(AccessWidth::Byte.bits(), 8);
        assert_eq!(AccessWidth::Quad.bits(), 64);
    }

    #[test]
    fn access_width_mask() {
        assert_eq!(AccessWidth::Byte.mask(), 0xFF);
        assert_eq!(AccessWidth::Word.mask(), 0xFFFF);
        assert_eq!(AccessWidth::Long.mask(), 0xFFFF_FFFF);
        assert_eq!(AccessWidth::Quad.mask(), u64::MAX);
    }

    // ---- Mock device (RefCell-wrapped; Send is satisfied via
    // the Box wrapper — we only use it single-threaded in tests).

    /// Test device with a per-register byte store, read/write
    /// counters, and a scripted event queue.
    struct MockDevice {
        state: Rc<RefCell<MockState>>,
    }

    struct MockState {
        registers: [u8; 16],
        reads: u32,
        writes: u32,
        events: VecDeque<PendingEvent>,
        fail_next_read: Option<DispatchError>,
        fail_next_write: Option<DispatchError>,
    }

    impl MockDevice {
        fn new() -> (Self, Rc<RefCell<MockState>>) {
            let state = Rc::new(RefCell::new(MockState {
                registers: [0; 16],
                reads: 0,
                writes: 0,
                events: VecDeque::new(),
                fail_next_read: None,
                fail_next_write: None,
            }));
            (Self { state: state.clone() }, state)
        }
    }

    // SAFETY: tests run on a single thread; Rc<RefCell<_>> is only
    // shared between the test body and the router within the same
    // thread.  We use `unsafe impl Send` to satisfy the trait bound.
    unsafe impl Send for MockDevice {}

    impl DeviceDispatch for MockDevice {
        fn read(&mut self, ctx: &DispatchContext) -> Result<u64, DispatchError> {
            let mut s = self.state.borrow_mut();
            s.reads += 1;
            if let Some(err) = s.fail_next_read.take() {
                return Err(err);
            }
            if ctx.offset as usize + ctx.width.bytes() as usize > s.registers.len() {
                return Err(DispatchError::UnsupportedWidth {
                    width: ctx.width,
                    register: format!("offset {:#x}", ctx.offset),
                });
            }
            let mut value: u64 = 0;
            for i in 0..ctx.width.bytes() as usize {
                value |= (s.registers[ctx.offset as usize + i] as u64) << (i * 8);
            }
            Ok(value)
        }

        fn write(
            &mut self,
            ctx: &DispatchContext,
            value: u64,
        ) -> Result<(), DispatchError> {
            let mut s = self.state.borrow_mut();
            s.writes += 1;
            if let Some(err) = s.fail_next_write.take() {
                return Err(err);
            }
            for i in 0..ctx.width.bytes() as usize {
                s.registers[ctx.offset as usize + i] = (value >> (i * 8)) as u8;
            }
            Ok(())
        }

        fn poll_events(&mut self) -> Vec<PendingEvent> {
            self.state.borrow_mut().events.drain(..).collect()
        }
    }

    fn sample_map() -> ResourceMap {
        ResourceMap::new()
            .with_memory_region(MemoryRegion::ram(0, 64 * 1024 * 1024, "main"))
            .with_io_range(IoRange {
                base: 0x0040,
                size: 4,
                kind: IoKind::Pio,
                device_id: "pit".into(),
                label: "PIT".into(),
            })
            .with_io_range(IoRange {
                base: 0xFEE0_0000,
                size: 0x1000,
                kind: IoKind::Mmio,
                device_id: "lapic".into(),
                label: "LAPIC".into(),
            })
            .with_irq_binding(IrqBinding {
                irq: 0,
                device_id: "pit".into(),
                level_triggered: false,
                label: "PIT IRQ0".into(),
            })
    }

    // ---- register_device ----

    #[test]
    fn register_device_happy_path() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, _state) = MockDevice::new();
        r.register_device("pit", Box::new(dev)).unwrap();
        assert!(r.has_device("pit"));
    }

    #[test]
    fn register_device_unknown_id_rejected() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, _state) = MockDevice::new();
        let err = r.register_device("mystery", Box::new(dev)).unwrap_err();
        assert!(matches!(err, DispatchFault::UnknownDevice { .. }));
    }

    // ---- read routing ----

    #[test]
    fn read_routes_to_correct_device() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        state.borrow_mut().registers[1] = 0xAB;
        r.register_device("pit", Box::new(dev)).unwrap();
        // PIT base 0x40, offset 1 → 0x41.
        let value = r.read(0x41, IoKind::Pio, AccessWidth::Byte).unwrap();
        assert_eq!(value, 0xAB);
        assert_eq!(state.borrow().reads, 1);
    }

    #[test]
    fn read_masks_to_width() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        // Return a value larger than byte-width.
        state.borrow_mut().registers[0] = 0xFE;
        state.borrow_mut().registers[1] = 0xCA;
        r.register_device("pit", Box::new(dev)).unwrap();
        let v = r.read(0x40, IoKind::Pio, AccessWidth::Word).unwrap();
        assert_eq!(v, 0xCAFE);
    }

    #[test]
    fn read_unmapped_returns_unmapped_io() {
        let mut r = DispatchRouter::new(sample_map());
        let err = r.read(0x1234, IoKind::Pio, AccessWidth::Byte).unwrap_err();
        assert!(matches!(err, DispatchFault::UnmappedIo { .. }));
    }

    #[test]
    fn read_declared_but_unhandled_returns_no_handler() {
        let mut r = DispatchRouter::new(sample_map());
        // PIT range exists but no device registered.
        let err = r.read(0x40, IoKind::Pio, AccessWidth::Byte).unwrap_err();
        match err {
            DispatchFault::NoHandler { device_id, .. } => {
                assert_eq!(device_id, "pit");
            }
            other => panic!("expected NoHandler, got {other:?}"),
        }
    }

    #[test]
    fn read_device_error_wrapped() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        state.borrow_mut().fail_next_read = Some(DispatchError::AccessViolation {
            reason: "write-only register".into(),
        });
        r.register_device("pit", Box::new(dev)).unwrap();
        let err = r.read(0x40, IoKind::Pio, AccessWidth::Byte).unwrap_err();
        match err {
            DispatchFault::DeviceError { device_id, .. } => {
                assert_eq!(device_id, "pit");
            }
            other => panic!("expected DeviceError, got {other:?}"),
        }
    }

    // ---- write routing ----

    #[test]
    fn write_routes_to_correct_device() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        r.register_device("pit", Box::new(dev)).unwrap();
        r.write(0x42, IoKind::Pio, AccessWidth::Byte, 0x5A).unwrap();
        assert_eq!(state.borrow().registers[2], 0x5A);
        assert_eq!(state.borrow().writes, 1);
    }

    #[test]
    fn write_masks_value_to_width() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        r.register_device("pit", Box::new(dev)).unwrap();
        // Write oversized value — high bits must be dropped.
        r.write(0x40, IoKind::Pio, AccessWidth::Byte, 0x1234_5678).unwrap();
        assert_eq!(state.borrow().registers[0], 0x78);
    }

    #[test]
    fn write_unmapped_returns_unmapped_io() {
        let mut r = DispatchRouter::new(sample_map());
        let err = r
            .write(0xDEAD, IoKind::Pio, AccessWidth::Byte, 0)
            .unwrap_err();
        assert!(matches!(err, DispatchFault::UnmappedIo { .. }));
    }

    // ---- MMIO vs PIO distinction ----

    #[test]
    fn mmio_and_pio_do_not_collide() {
        let mut r = DispatchRouter::new(sample_map());
        let (pit_dev, _pit_state) = MockDevice::new();
        let (lapic_dev, lapic_state) = MockDevice::new();
        r.register_device("pit", Box::new(pit_dev)).unwrap();
        r.register_device("lapic", Box::new(lapic_dev)).unwrap();

        // 0x40 is valid as PIO (PIT) but not MMIO.
        assert!(r.read(0x40, IoKind::Pio, AccessWidth::Byte).is_ok());
        assert!(matches!(
            r.read(0x40, IoKind::Mmio, AccessWidth::Byte),
            Err(DispatchFault::UnmappedIo { .. })
        ));

        // 0xFEE0_0000 is valid as MMIO (LAPIC) but not PIO.
        assert!(r.read(0xFEE0_0000, IoKind::Mmio, AccessWidth::Long).is_ok());
        assert!(matches!(
            r.read(0xFEE0_0000, IoKind::Pio, AccessWidth::Long),
            Err(DispatchFault::UnmappedIo { .. })
        ));
        assert_eq!(lapic_state.borrow().reads, 1);
    }

    // ---- event drain ----

    #[test]
    fn inject_interrupt_queued_for_drain() {
        let mut r = DispatchRouter::new(sample_map());
        r.inject_interrupt(0);
        r.inject_interrupt(11);
        let peeked = r.peek_injected_events();
        assert_eq!(peeked.len(), 2);

        let drained = r.drain_events();
        assert_eq!(drained.len(), 2);
        // Queue is now empty.
        assert!(r.peek_injected_events().is_empty());
    }

    #[test]
    fn drain_events_collects_from_devices() {
        let mut r = DispatchRouter::new(sample_map());
        let (dev, state) = MockDevice::new();
        state
            .borrow_mut()
            .events
            .push_back(PendingEvent::interrupt_from(0, "pit"));
        r.register_device("pit", Box::new(dev)).unwrap();
        let drained = r.drain_events();
        assert_eq!(drained.len(), 1);
        match &drained[0] {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.irq, 0);
                assert_eq!(pi.device_id.as_deref(), Some("pit"));
            }
            _ => panic!("expected Interrupt"),
        }
    }

    #[test]
    fn drain_events_orders_injected_first_then_devices() {
        let mut r = DispatchRouter::new(sample_map());
        let (pit_dev, pit_state) = MockDevice::new();
        let (lapic_dev, lapic_state) = MockDevice::new();
        pit_state
            .borrow_mut()
            .events
            .push_back(PendingEvent::interrupt_from(0, "pit"));
        lapic_state
            .borrow_mut()
            .events
            .push_back(PendingEvent::interrupt_from(255, "lapic"));
        r.register_device("pit", Box::new(pit_dev)).unwrap();
        r.register_device("lapic", Box::new(lapic_dev)).unwrap();
        r.inject_interrupt(11);

        let drained = r.drain_events();
        assert_eq!(drained.len(), 3);
        // Injected event first.
        match &drained[0] {
            PendingEvent::Interrupt(pi) => assert_eq!(pi.irq, 11),
            _ => panic!("expected Interrupt"),
        }
        // Then device events in device-id lexicographic order: lapic < pit.
        match &drained[1] {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.device_id.as_deref(), Some("lapic"))
            }
            _ => panic!("expected Interrupt"),
        }
        match &drained[2] {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.device_id.as_deref(), Some("pit"))
            }
            _ => panic!("expected Interrupt"),
        }
    }

    #[test]
    fn inject_event_accepts_custom_events() {
        let mut r = DispatchRouter::new(sample_map());
        r.inject_event(PendingEvent::custom("ide0", "media-changed"));
        let drained = r.drain_events();
        assert_eq!(drained.len(), 1);
        assert!(matches!(drained[0], PendingEvent::Custom { .. }));
    }
}
