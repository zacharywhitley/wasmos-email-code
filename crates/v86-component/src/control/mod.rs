//! Control Plane / Machine Assembly Component.
//!
//! The orchestration layer that binds profile selection, boot
//! provider selection, device selection and attachment, artifact
//! resolution, execution substrate instantiation, lifecycle
//! control, and diagnostics aggregation into a single coherent
//! operational surface.
//!
//! Answers the question: **how is a WasmMachine defined and
//! operated as a coherent system?**
//!
//! ## Architectural position
//!
//! Sits above the profile, boot, device plane, and execution
//! substrate layers; consumes their contracts to turn declarative
//! [`MachineSpecification`]s into running machines.
//!
//! ```text
//!   declarative MachineSpecification
//!               │
//!               ▼
//!    ┌──────────────────────┐
//!    │ Control Plane /      │   ← this module
//!    │ Machine Assembly     │
//!    └──────────────────────┘
//!               │
//!   ┌───────────┼───────────┬────────────┐
//!   ▼           ▼           ▼            ▼
//!  profile    boot        device      substrate
//!                         plane
//! ```
//!
//! ## Phases
//!
//! 1. **Phase 1 — specification and manifest core** (this commit):
//!    data types only.  [`MachineSpecification`], [`AssemblyPlan`],
//!    [`MachineManifest`], [`MachineStatus`], [`ControlState`] and
//!    supporting sub-types.
//! 2. **Phase 2** — resolver (profile / provider / artifact /
//!    device declaration normalisation).
//! 3. **Phase 3** — validation orchestrator + plan builder.
//! 4. **Phase 4** — lifecycle manager (launch → start → pause →
//!    resume → reset → stop → destroy), wiring into the substrate.
//! 5. **Phase 5** — policy / reproducibility refinement (degraded
//!    mode, version pinning, manifest replay).
//!
//! ## §19 Q&A decisions locked in
//!
//! * **19.1 Specification format**: typed Rust structs as the
//!   canonical internal form; WIT stays documentation-quality.
//! * **19.2 Identity model**: user-specified `machine_id` takes
//!   precedence, runtime auto-assignment as the fallback.
//! * **19.3 Plan caching**: none in v1 — every launch rebuilds
//!   the plan.
//! * **19.4 Restart semantics**: [`RestartSemantics`] policy-
//!   selectable; `ReusePlan` is the default.
//! * **19.5 Multi-machine**: API shape takes `machine_id`
//!   everywhere; v1 behaviour is single-machine.

pub mod lifecycle;
pub mod planner;
pub mod resolver;
pub mod types;
pub mod validator;

pub use lifecycle::{LaunchOutcome, LifecycleError, LifecycleManager};
pub use planner::{
    build_manifest, build_plan, DeviceAttachmentInputs, PlannerError,
};
pub use resolver::{
    normalize_devices, resolve, resolve_artifacts, resolve_machine_id, resolve_profile,
    resolve_provider, validate_schema, NormalizedDevice, ResolvedProvider,
    ResolvedSpec, ResolverError,
};
pub use types::{
    ArtifactHashEntry, ArtifactRef, ArtifactSourceRef, AssemblyPlan, BootSelection,
    CapabilityPolicy, ControlState, DeterminismPolicy, DeviceSpec,
    LifecyclePolicy, MachineManifest, MachineSpecification, MachineStatus,
    PersistencePolicy, PolicySummary, ProfileSelection, ResolvedArtifact,
    RestartSemantics, DEFAULT_GUEST_MEMORY_BYTES, SPEC_VERSION,
};
pub use validator::{validate, ValidationDiagnostic, ValidationReport};
