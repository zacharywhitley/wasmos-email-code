//! Device Plane Contract Layer.
//!
//! Sits below the Machine Profile Component (which answers "what
//! shape is the machine?") and above the raw device implementations
//! in `v86_devices`.  Its job is to give each device a formal
//! lifecycle, a resource footprint declaration, and a diagnostics
//! surface — without dictating how the device actually emulates
//! hardware.
//!
//! ## Shape
//!
//!   1. A [`DeviceContract`] trait that device implementations
//!      satisfy: identity, class, resource declaration, and three
//!      lifecycle hooks (attach / ready / detach).
//!
//!   2. Core data types ([`types`]):
//!      - [`LifecycleState`] — `Declared → Attached → Ready ↔ Suspended → Detached`
//!      - [`ResourceDeclaration`] — MMIO ranges, IRQ lines, DMA hints
//!      - [`ContractDiagnostics`] — per-device health snapshot
//!      - [`ContractError`] — typed errors for all registry operations
//!
//!   3. A [`ContractRegistry`] that owns all device contracts for
//!      one machine instance: drives lifecycle transitions, snapshots
//!      resource declarations, and surfaces diagnostics.
//!
//! ## Design decisions locked in §19 Q&A
//!
//!   * **Data-plane split** (Q1): only `NetworkDevice` will get a
//!     separate data-plane interface in v1; other classes stay
//!     single-interface.
//!   * **Bus modeling** (Q2): `PciRoot` is a presence marker;
//!     PCI topology stays internal to device implementations;
//!     resource claims are raw address ranges.
//!   * **Network abstraction** (Q3): raw Ethernet frames at the
//!     data-plane boundary — no structured packet objects.
//!   * **Display scope** (Q4): `Display` is presence/absence only;
//!     no formal contract surface in v1.
//!   * **DMA model** (Q5): declarative hints in `ResourceDeclaration`;
//!     no runtime enforcement.

pub mod contract;
pub mod ne2k;
pub mod network;
pub mod registry;
pub mod stubs;
pub mod types;

pub use contract::DeviceContract;
pub use network::{
    LinkState, MAX_FRAME_BYTES, MIN_FRAME_BYTES, NetworkControl, NetworkDataPlane,
    NetworkError, NetworkStatistics,
};
pub use registry::ContractRegistry;
pub use types::{
    ContractDiagnostics, ContractError, DeterminismViolation, DmaDirection,
    DmaHint, IrqConflict, IrqLine, LifecycleState, MmioConflict, MmioRange,
    NonDeterminismSource, ResourceDeclaration,
};
