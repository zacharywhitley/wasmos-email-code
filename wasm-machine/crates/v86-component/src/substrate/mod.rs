//! Execution Substrate Interface.
//!
//! The runtime-facing contract between the boot component, profile
//! component, device plane, control plane, and concrete execution
//! core (v86-core).  Answers the question: **how does a declared
//! machine actually run?**
//!
//! ## Architectural position
//!
//! Sits below the boot, profile, and device layers and above the
//! concrete execution engine.  Everything above it feeds into it;
//! nothing above it should guess how execution works internally.
//!
//! ```text
//!   boot / profile / device plane
//!               │
//!               ▼
//!    ┌──────────────────────┐
//!    │ Execution Substrate  │   ← this module
//!    │ Interface            │
//!    └──────────────────────┘
//!               │
//!               ▼
//!         v86-core (interpreter)
//! ```
//!
//! ## Phases
//!
//! 1. **Phase 1 — core substrate model** (this commit): data types only.
//!    [`LifecycleState`], [`RunRequest`], [`RunResult`], [`FaultReport`],
//!    [`MachineInstanceRecord`], [`AccountingState`], [`ResetPolicy`],
//!    [`ExecutionConfig`].
//! 2. **Phase 2** — instance manager and boot handoff loading.
//! 3. **Phase 3** — execution control surface (run/step/pause/resume/
//!    reset/stop/query-state).
//! 4. **Phase 4** — device dispatch integration (MMIO/PIO/IRQ).
//! 5. **Phase 5** — accounting and snapshot hooks.
//!
//! ## §21 Q&A decisions locked in
//!
//! * **21.1 Memory ownership**: substrate owns all guest memory
//!   (v86-core's single `Vec<u8>`); delegation is v2.
//! * **21.2 PIO scope**: first-class in v1, parity with MMIO.  Every
//!   current device (PIT, UART, IDE, PCI config, NE2000) is reached
//!   via PIO; there is nothing to defer.
//! * **21.3 Event model**: polling between execution slices +
//!   explicit [`inject_interrupt`](#phase-4).  Matches the current
//!   `main_loop` + `pic::set_irq` shape.  Push delivery is a later
//!   optimization.
//! * **21.4 Reset policy**: [`ResetPolicy::ReapplyHandoff`] default;
//!   [`ResetPolicy::Rebuild`] opts into re-invoking the boot manager.
//! * **21.5 Multi-core**: interface reserves `cpu_id: u32` in
//!   [`FaultReport`] / [`RunResult`] (always 0 in v1).  Implementation
//!   stays strictly single-core.

pub mod accounting;
pub mod backend;
pub mod dispatch;
pub mod events;
pub mod executor;
pub mod instance;
pub mod resource_map;
pub mod snapshot;
pub mod types;

pub use accounting::{AccountingReport, LifecycleTransition, TRANSITION_LOG_CAPACITY};
pub use backend::{BackendOutcome, BackendStopReason, ExecutionBackend, NullBackend};
pub use dispatch::{
    AccessWidth, DeviceDispatch, DispatchContext, DispatchError, DispatchFault,
    DispatchRouter,
};
pub use events::{PendingEvent, PendingInterrupt};
pub use executor::ExecutionController;
pub use instance::{
    AttachedDevice, InstanceManager, MachineInstantiationRequest, SubstrateError,
};
pub use resource_map::{
    IoKind, IoRange, IrqBinding, MemoryRegion, MemoryRegionKind, ResourceMap,
};
pub use snapshot::{SnapshotError, SnapshotHandle, SnapshotMetadata};
pub use types::{
    AccountingState, BudgetKind, ExecutionConfig, FaultClass, FaultReport,
    LifecycleState, MachineInstanceRecord, ResetPolicy, RunRequest, RunResult,
    StopReason,
};
