//! Core data types for the Device Plane Contract Layer.
//!
//! These types are the vocabulary that device implementations,
//! the contract registry, and the boot manager exchange.
//! Everything here is plain data — no I/O, no substrate state,
//! no wasi references.
//!
//! ## Lifecycle model
//!
//! Every device passes through a linear state machine:
//!
//! ```text
//! Declared → Attached → Ready → Suspended → Detached
//!                ↑_______↓
//!           (Ready ↔ Suspended is allowed for power management)
//! ```
//!
//! Transitions are validated by the contract registry; an illegal
//! transition returns [`ContractError::InvalidTransition`].
//!
//! ## Resource declarations
//!
//! Each device declares the address-space resources it owns via
//! [`ResourceDeclaration`].  In v1 these are advisory — the registry
//! records them for diagnostics and future tooling but does not
//! enforce exclusivity.  DMA regions are declared as hints
//! ([`DmaHint`]); no runtime gating is applied.

use crate::profile::types::DeviceClass;

// ----------------------------------------------------------------
// LifecycleState
// ----------------------------------------------------------------

/// The lifecycle state of a device contract.
///
/// Transitions must follow the allowed graph; see
/// [`LifecycleState::can_transition_to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LifecycleState {
    /// The device has been declared to the registry but not yet
    /// attached to the machine substrate.
    Declared,
    /// The device is attached — substrate handles are held, but
    /// the device has not completed its initialisation sequence.
    Attached,
    /// The device is fully initialised and active.
    Ready,
    /// The device is suspended (e.g. power-management sleep).
    /// May transition back to [`LifecycleState::Ready`].
    Suspended,
    /// The device has been detached and its substrate handles
    /// released.  Terminal state — no further transitions allowed.
    Detached,
}

impl LifecycleState {
    /// Returns `true` if a transition from `self` to `next` is
    /// permitted by the contract lifecycle graph.
    pub fn can_transition_to(self, next: LifecycleState) -> bool {
        use LifecycleState::*;
        matches!(
            (self, next),
            (Declared, Attached)
                | (Attached, Ready)
                | (Attached, Detached)
                | (Ready, Suspended)
                | (Ready, Detached)
                | (Suspended, Ready)
                | (Suspended, Detached)
        )
    }

    /// Stable machine-readable label for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            LifecycleState::Declared => "declared",
            LifecycleState::Attached => "attached",
            LifecycleState::Ready => "ready",
            LifecycleState::Suspended => "suspended",
            LifecycleState::Detached => "detached",
        }
    }
}

impl std::fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// Resource declaration primitives
// ----------------------------------------------------------------

/// A Memory-Mapped I/O region owned by a device.
///
/// In v1 these are advisory declarations recorded by the registry.
/// Future resource allocator passes will check for overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmioRange {
    /// Guest physical address of the first byte.
    pub base: u64,
    /// Length in bytes.
    pub size: u64,
    /// Human-readable label, e.g. `"NE2000 BAR0"`.
    pub label: &'static str,
}

/// An IRQ line claimed by a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrqLine {
    /// IRQ number (0-based; ISA IRQs 0–15, PCI INTx 0–3 by
    /// convention).
    pub irq: u8,
    /// Whether the line is level-triggered (`true`) or
    /// edge-triggered (`false`).
    pub level_triggered: bool,
    /// Human-readable label, e.g. `"NE2000 IRQ9"`.
    pub label: &'static str,
}

/// DMA direction for a [`DmaHint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmaDirection {
    /// Device reads from this guest memory region (host → guest
    /// in the emulator's view: device consumes data the guest
    /// wrote).
    HostRead,
    /// Device writes to this guest memory region (host → guest:
    /// device produces data the guest reads).
    HostWrite,
    /// Device both reads and writes this region.
    Bidirectional,
}

impl DmaDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            DmaDirection::HostRead => "host-read",
            DmaDirection::HostWrite => "host-write",
            DmaDirection::Bidirectional => "bidirectional",
        }
    }
}

/// An advisory DMA region declaration.
///
/// The contract layer records these for diagnostics and future
/// determinism tooling.  No runtime enforcement is applied in v1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmaHint {
    /// Guest physical address of the start of the region.
    pub guest_pa: u64,
    /// Region size in bytes.  May be 0 if the size is dynamic
    /// (e.g. a ring-buffer whose length the guest programs at
    /// runtime); diagnostics will note it as "dynamic".
    pub size: u64,
    /// Transfer direction from the device's perspective.
    pub direction: DmaDirection,
    /// Human-readable label, e.g. `"NE2000 RX ring"`.
    pub label: &'static str,
}

// ----------------------------------------------------------------
// ResourceDeclaration
// ----------------------------------------------------------------

/// The complete resource footprint declared by one device.
///
/// Built by the device implementation at `attach` time and handed
/// to the registry.  In v1 the registry stores it verbatim; future
/// passes will check MMIO ranges for overlap and IRQ lines for
/// conflicts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResourceDeclaration {
    /// MMIO ranges owned by this device.
    pub mmio: Vec<MmioRange>,
    /// IRQ lines claimed by this device.
    pub irq: Vec<IrqLine>,
    /// DMA regions this device may access (advisory).
    pub dma: Vec<DmaHint>,
}

impl ResourceDeclaration {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_mmio(mut self, range: MmioRange) -> Self {
        self.mmio.push(range);
        self
    }

    pub fn with_irq(mut self, line: IrqLine) -> Self {
        self.irq.push(line);
        self
    }

    pub fn with_dma(mut self, hint: DmaHint) -> Self {
        self.dma.push(hint);
        self
    }
}

// ----------------------------------------------------------------
// ContractDiagnostics
// ----------------------------------------------------------------

/// A health snapshot for one registered device contract.
///
/// Returned by [`super::registry::ContractRegistry::diagnostics`].
/// The `dma_hints` field echoes the device's declared DMA regions
/// so tooling can inspect the current map without a second lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractDiagnostics {
    /// Device id as registered.
    pub device_id: String,
    /// Abstract class this contract satisfies.
    pub device_class: DeviceClass,
    /// Current lifecycle state.
    pub state: LifecycleState,
    /// The last error message recorded against this contract, if
    /// any.  Set by the registry on a failed transition or a
    /// device-reported fault.
    pub last_error: Option<String>,
    /// The device's declared resource footprint.
    pub resources: ResourceDeclaration,
}

// ----------------------------------------------------------------
// Determinism hooks
// ----------------------------------------------------------------

/// A category of host-side non-determinism a device introduces.
///
/// Declared via [`super::contract::DeviceContract::non_determinism_sources`].
/// The contract registry collects these and surfaces them through
/// [`super::registry::ContractRegistry::determinism_violations`] so
/// the caller can apply mode-dependent severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NonDeterminismSource {
    /// The device reads wall-clock time from the host (e.g. RTC/CMOS).
    /// Two runs with different host times produce different guest state.
    WallClock,
    /// The device sends or receives real traffic on the host network.
    /// Packet timing and content vary between runs.
    HostNetwork,
    /// The device reads from storage whose contents are not fixed —
    /// the disk image path is an external input that may change
    /// between runs.
    HostStorage,
    /// The device reads or produces host-sourced entropy.
    HostEntropy,
}

impl NonDeterminismSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            NonDeterminismSource::WallClock => "wall-clock",
            NonDeterminismSource::HostNetwork => "host-network",
            NonDeterminismSource::HostStorage => "host-storage",
            NonDeterminismSource::HostEntropy => "host-entropy",
        }
    }
}

impl std::fmt::Display for NonDeterminismSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A device that introduces non-determinism into the machine.
///
/// Produced by
/// [`super::registry::ContractRegistry::determinism_violations`].
/// The caller applies mode-dependent severity:
///
/// | [`crate::boot::types::DeterminismMode`] | Suggested handling |
/// |-----------------------------------------|--------------------|
/// | `BestEffort`                            | Log as info/note   |
/// | `Pinned`                                | Log as warning     |
/// | `Strict`                                | Treat as fatal     |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeterminismViolation {
    /// Device id as registered.
    pub device_id: String,
    /// Abstract class.
    pub device_class: super::super::profile::types::DeviceClass,
    /// The sources of non-determinism this device introduces.
    pub sources: Vec<NonDeterminismSource>,
}

// ----------------------------------------------------------------
// Resource conflict types
// ----------------------------------------------------------------

/// An overlap between two devices' declared MMIO ranges.
///
/// Produced by [`super::registry::ContractRegistry::mmio_conflicts`].
/// In v1 conflicts are reported but not rejected — the underlying
/// PC emulator allocates I/O ports statically and the overlap may
/// be intentional (e.g. the IDE alt-status register at 0x3F6
/// is technically inside the floppy controller's window on real
/// hardware, but we only model IDE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmioConflict {
    /// First device id (lexicographically lower).
    pub device_a: String,
    /// Label of the MMIO range from device_a that overlaps.
    pub range_a_label: &'static str,
    /// Second device id.
    pub device_b: String,
    /// Label of the MMIO range from device_b that overlaps.
    pub range_b_label: &'static str,
    /// Start of the overlapping region.
    pub overlap_base: u64,
    /// Length of the overlapping region in bytes.
    pub overlap_size: u64,
}

/// Two devices claiming the same IRQ line.
///
/// Produced by [`super::registry::ContractRegistry::irq_conflicts`].
/// Edge-triggered IRQ sharing is not valid on the 8259 PIC; any
/// two distinct devices on the same edge-triggered IRQ line are
/// flagged.  Level-triggered conflicts (PCI INTx) are also
/// reported but are less critical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrqConflict {
    /// First device id (lexicographically lower).
    pub device_a: String,
    /// Second device id.
    pub device_b: String,
    /// The shared IRQ number.
    pub irq: u8,
    /// `true` if both lines are level-triggered (PCI INTx
    /// sharing — less severe).
    pub both_level_triggered: bool,
}

// ----------------------------------------------------------------
// ContractError
// ----------------------------------------------------------------

/// Errors returned by contract registry operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// A device with the given id is already registered.
    AlreadyRegistered { device_id: String },
    /// No device with the given id is known to the registry.
    NotFound { device_id: String },
    /// The requested lifecycle transition is not allowed from
    /// the current state.
    InvalidTransition {
        device_id: String,
        from: LifecycleState,
        to: LifecycleState,
    },
    /// The device reported an internal fault during a lifecycle
    /// hook (attach / detach / ready).
    DeviceFault { device_id: String, message: String },
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContractError::AlreadyRegistered { device_id } => {
                write!(f, "device '{}' is already registered", device_id)
            }
            ContractError::NotFound { device_id } => {
                write!(f, "device '{}' not found in registry", device_id)
            }
            ContractError::InvalidTransition { device_id, from, to } => {
                write!(
                    f,
                    "device '{}': invalid lifecycle transition {} → {}",
                    device_id, from, to
                )
            }
            ContractError::DeviceFault { device_id, message } => {
                write!(f, "device '{}' fault: {}", device_id, message)
            }
        }
    }
}

impl std::error::Error for ContractError {}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_allowed_transitions() {
        use LifecycleState::*;
        assert!(Declared.can_transition_to(Attached));
        assert!(Attached.can_transition_to(Ready));
        assert!(Attached.can_transition_to(Detached));
        assert!(Ready.can_transition_to(Suspended));
        assert!(Ready.can_transition_to(Detached));
        assert!(Suspended.can_transition_to(Ready));
        assert!(Suspended.can_transition_to(Detached));
    }

    #[test]
    fn lifecycle_forbidden_transitions() {
        use LifecycleState::*;
        assert!(!Declared.can_transition_to(Ready));
        assert!(!Declared.can_transition_to(Detached));
        assert!(!Ready.can_transition_to(Declared));
        assert!(!Detached.can_transition_to(Ready));
        assert!(!Detached.can_transition_to(Attached));
    }

    #[test]
    fn lifecycle_as_str() {
        assert_eq!(LifecycleState::Declared.as_str(), "declared");
        assert_eq!(LifecycleState::Ready.as_str(), "ready");
        assert_eq!(LifecycleState::Detached.as_str(), "detached");
    }

    #[test]
    fn resource_declaration_builder() {
        let rd = ResourceDeclaration::new()
            .with_mmio(MmioRange { base: 0xC000, size: 0x100, label: "BAR0" })
            .with_irq(IrqLine { irq: 9, level_triggered: true, label: "IRQ9" })
            .with_dma(DmaHint {
                guest_pa: 0x10_0000,
                size: 4096,
                direction: DmaDirection::Bidirectional,
                label: "RX ring",
            });
        assert_eq!(rd.mmio.len(), 1);
        assert_eq!(rd.irq.len(), 1);
        assert_eq!(rd.dma.len(), 1);
        assert_eq!(rd.dma[0].direction, DmaDirection::Bidirectional);
    }

    #[test]
    fn contract_error_display() {
        let e = ContractError::InvalidTransition {
            device_id: "eth0".into(),
            from: LifecycleState::Detached,
            to: LifecycleState::Ready,
        };
        let s = e.to_string();
        assert!(s.contains("eth0"));
        assert!(s.contains("detached"));
        assert!(s.contains("ready"));
    }
}
