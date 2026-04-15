//! State / Snapshot / Replay Component.
//!
//! The authoritative model for machine state over time.  Defines
//! what state exists, how it's classified, what can be captured
//! at which boundaries, what can be restored, what can be
//! replayed, and how determinism is tracked.
//!
//! Answers the question: **what is the state of a WasmMachine,
//! and how can that state be captured, restored, compared, and
//! replayed?**
//!
//! ## Architectural position
//!
//! Sits across the full stack and defines a shared state model
//! consumed by the boot component, execution substrate, device
//! plane, control plane, and future diagnostics / tracing
//! systems.  It's the *state authority* — lower layers honor the
//! taxonomies and boundaries defined here instead of each
//! inventing their own notions of snapshot, reset, and replay.
//!
//! ## Phases
//!
//! 1. **Phase 1 — state model core** (this commit): data types
//!    only.  [`SnapshotClass`], [`ReplayEligibility`],
//!    [`RestoreMode`], [`DeterminismClass`],
//!    [`CompatibilityOutcome`], [`DeviceStateParticipation`],
//!    [`StateManifest`], [`SnapshotDescriptor`], [`RestoreRequest`],
//!    [`CompatibilityDecision`].
//! 2. **Phase 2** — boot-ready snapshot capture / restore (cheapest
//!    high-value checkpoint format).
//! 3. **Phase 3** — paused-runtime snapshot support.
//! 4. **Phase 4** — external input log capture + replay eligibility
//!    upgrades from `CheckpointOnly` to `ReplayableWithInputLog`.
//! 5. **Phase 5** — comparison engine + richer restore diagnostics.
//!
//! ## §19 Q&A decisions locked in
//!
//! * **19.1 Snapshot granularity**: full-image memory capture in
//!   v1; page-granular is a v2 refinement that needs v86-core
//!   hooks we don't have.
//! * **19.2 Device quiescence**: every device must be at a pause
//!   boundary before capture.  No in-place snapshots.  Devices
//!   that can't quiesce declare
//!   [`DeviceStateParticipation::NoSnapshotSupport`].
//! * **19.3 Event ordering**: capture the dispatch router's
//!   injected-events queue verbatim + backend state.
//!   Replay eligibility capped at [`ReplayEligibility::CheckpointOnly`]
//!   until Phase 4 adds external input log capture.  No v1
//!   snapshot claims `DeterministicReplayable`.
//! * **19.4 Boot-ready boundary**: tight definition — after
//!   `controller.load_handoff` + `register_backend` +
//!   `apply_handoff`, **before** the first `run_slice` call.
//!   Zero guest instructions retired.
//! * **19.5 Snapshot portability**: strictly backend-specific.
//!   [`SnapshotDescriptor::backend_id`] pins the backend; restore
//!   refuses mismatches.

pub mod compare;
pub mod input_log;
pub mod snapshot;
pub mod types;

pub use compare::{
    compare_input_logs, compare_machine_manifests, compare_snapshot_descriptors,
    compare_state_manifests, ComparisonReport, DiffEntry, DiffSeverity,
};
pub use input_log::{
    InputEntry, InputLog, InputLogError, InputLogManager, InputPayload,
    InputSource, InputSourceKind,
};
pub use snapshot::{
    BootReadyPayload, PausedRuntimeInputs, PausedRuntimePayload,
    RestoreDiagnostics, SnapshotError, SnapshotManager,
};
pub use types::{
    CompatibilityDecision, CompatibilityOutcome, DeterminismClass,
    DeviceParticipationEntry, DeviceStateParticipation, ReplayEligibility,
    RestoreMode, RestoreRequest, SnapshotClass, SnapshotDescriptor,
    SnapshotRequest, SnapshotResult, StateManifest, STATE_SCHEMA_VERSION,
};
