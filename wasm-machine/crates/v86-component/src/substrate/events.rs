//! Pending-event queue types for the execution substrate.
//!
//! The substrate collects events from two sources:
//!
//!   * **Host injection** via
//!     [`super::executor::ExecutionController::inject_interrupt`] —
//!     used when a host-side component (e.g. the net_bridge) wants
//!     to raise an IRQ on behalf of an emulated device that runs
//!     outside the interpreter loop.
//!
//!   * **Device poll** via [`super::dispatch::DeviceDispatch::poll_events`]
//!     — devices drain their internal event queues when the
//!     substrate asks, returning zero or more [`PendingEvent`]s.
//!
//! Both sources flow into the [`super::dispatch::DispatchRouter`]'s
//! pending queue, and [`super::executor::ExecutionController::run`]
//! drains that queue into the backend's
//! [`super::backend::ExecutionBackend::deliver_events`] hook right
//! before the next slice executes.

/// One interrupt pending delivery to the execution core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInterrupt {
    /// IRQ number (0-based; ISA 0–15, PCI INTx by convention).
    pub irq: u8,
    /// The device that raised the IRQ, if the event came from
    /// [`super::dispatch::DeviceDispatch::poll_events`].  `None` for
    /// host-injected interrupts.
    pub device_id: Option<String>,
    /// Whether the line is level-triggered.  Edge-triggered is the
    /// x86 ISA default; level-triggered appears on PCI INTx.
    pub level_triggered: bool,
}

/// One event pending delivery to the execution core.
///
/// The substrate does not interpret the event — it just routes it.
/// The backend's `deliver_events` hook decides how to react (usually
/// by pushing interrupts through the 8259 PIC model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingEvent {
    /// An interrupt raised by a device or injected by the host.
    Interrupt(PendingInterrupt),
    /// Free-form event for device-specific callbacks — media
    /// changed, DMA completion, link state change, etc.  The
    /// substrate forwards these without interpretation.
    Custom {
        source: String,
        kind: String,
    },
}

impl PendingEvent {
    /// Convenience: build an edge-triggered host-injected IRQ event.
    pub fn interrupt(irq: u8) -> Self {
        PendingEvent::Interrupt(PendingInterrupt {
            irq,
            device_id: None,
            level_triggered: false,
        })
    }

    /// Convenience: build a device-attributed IRQ event.
    pub fn interrupt_from(irq: u8, device_id: impl Into<String>) -> Self {
        PendingEvent::Interrupt(PendingInterrupt {
            irq,
            device_id: Some(device_id.into()),
            level_triggered: false,
        })
    }

    /// Convenience: build a custom device callback event.
    pub fn custom(source: impl Into<String>, kind: impl Into<String>) -> Self {
        PendingEvent::Custom {
            source: source.into(),
            kind: kind.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_convenience_no_device() {
        match PendingEvent::interrupt(0) {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.irq, 0);
                assert!(pi.device_id.is_none());
                assert!(!pi.level_triggered);
            }
            _ => panic!("expected Interrupt"),
        }
    }

    #[test]
    fn interrupt_from_attaches_device_id() {
        match PendingEvent::interrupt_from(11, "ne2k-pci-0") {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.irq, 11);
                assert_eq!(pi.device_id.as_deref(), Some("ne2k-pci-0"));
            }
            _ => panic!("expected Interrupt"),
        }
    }

    #[test]
    fn custom_event_carries_source_and_kind() {
        match PendingEvent::custom("ide0", "media-changed") {
            PendingEvent::Custom { source, kind } => {
                assert_eq!(source, "ide0");
                assert_eq!(kind, "media-changed");
            }
            _ => panic!("expected Custom"),
        }
    }
}
