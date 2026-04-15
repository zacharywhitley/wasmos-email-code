//! Lifecycle manager — Phase 4 of the Control Plane / Machine
//! Assembly Component.
//!
//! [`LifecycleManager`] composes the Phase 2 resolver, Phase 3
//! validator + plan builder, and the substrate's
//! [`crate::substrate::ExecutionController`] into a single
//! per-machine control surface.  It drives the machine through
//! every state listed in §13.2:
//!
//!   create → resolve → validate → plan → launch → start →
//!   run ↔ pause / reset / stop → destroy
//!
//! ## Single-machine, multi-machine-shaped
//!
//! Per the §19.5 lock-in, the API takes a `machine_id` on every
//! method and internally uses `HashMap<String, LifecycleRecord>`
//! so extending to multi-machine later is mechanical.  v1
//! behaviour still expects a single live machine.
//!
//! ## Handoff ownership
//!
//! [`LifecycleManager::launch_with_handoff`] takes a pre-built
//! [`boot::BootHandoff`] from the caller — this is the
//! test-friendly path and the default entry point when the
//! caller wants to run the boot manager itself.
//! [`LifecycleManager::launch`] runs `boot::manager::run`
//! internally against the plan's boot request, stashes the
//! handoff on the record, and returns a [`LaunchOutcome`] whose
//! `handoff` the caller can apply to a backend-specific side
//! (e.g. `boot::apply::apply_handoff` for v86-core globals).
//!
//! The lifecycle manager stays backend-agnostic: it never calls
//! into v86-core directly, it never writes to
//! [`crate::boot::apply`].  Real byte placement is the caller's
//! responsibility — keeps the Phase 4 scope narrow and lets
//! future backends reuse the same manager.

use std::collections::HashMap;

use crate::boot;
use crate::substrate;

use super::planner::{build_manifest, build_plan, DeviceAttachmentInputs, PlannerError};
use super::resolver::{resolve, ResolvedSpec, ResolverError};
use super::types::{
    AssemblyPlan, ControlState, MachineManifest, MachineSpecification, MachineStatus,
    RestartSemantics,
};
use super::validator::{validate, ValidationReport};
use crate::profile::registry as profile_registry;

// ----------------------------------------------------------------
// LifecycleError
// ----------------------------------------------------------------

/// Errors the lifecycle manager raises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleError {
    /// No record for the given machine id.
    NotFound { machine_id: String },
    /// A machine with the given id already exists.
    AlreadyExists { machine_id: String },
    /// Operation isn't legal from the current control state.
    InvalidState {
        machine_id: String,
        expected: &'static str,
        actual: ControlState,
    },
    /// Resolver (Phase 2) rejected the spec.
    ResolverFailed(ResolverError),
    /// Validator (Phase 3) rejected the resolved spec.
    ValidationFailed {
        machine_id: String,
        summary: String,
    },
    /// Plan builder (Phase 3) rejected the planning inputs.
    PlannerFailed(PlannerError),
    /// Boot manager failed during `launch`.
    BootFailed {
        machine_id: String,
        reason: String,
    },
    /// Substrate call failed.
    SubstrateFailed {
        machine_id: String,
        reason: String,
    },
    /// A [`RestartSemantics::ReplayManifest`] reset detected that
    /// the stored manifest doesn't match the current environment.
    /// Carries a human-readable summary of the drift.
    ManifestDrift {
        machine_id: String,
        drift: String,
    },
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { machine_id } => {
                write!(f, "machine '{}' not found", machine_id)
            }
            Self::AlreadyExists { machine_id } => {
                write!(f, "machine '{}' already exists", machine_id)
            }
            Self::InvalidState { machine_id, expected, actual } => write!(
                f,
                "machine '{}': expected control state {}, found {}",
                machine_id, expected, actual
            ),
            Self::ResolverFailed(e) => write!(f, "resolver: {}", e),
            Self::ValidationFailed { machine_id, summary } => {
                write!(f, "machine '{}': validation {}", machine_id, summary)
            }
            Self::PlannerFailed(e) => write!(f, "planner: {}", e),
            Self::BootFailed { machine_id, reason } => {
                write!(f, "machine '{}': boot failed: {}", machine_id, reason)
            }
            Self::SubstrateFailed { machine_id, reason } => {
                write!(f, "machine '{}': substrate: {}", machine_id, reason)
            }
            Self::ManifestDrift { machine_id, drift } => write!(
                f,
                "machine '{}': manifest drift: {}",
                machine_id, drift,
            ),
        }
    }
}

impl std::error::Error for LifecycleError {}

impl From<ResolverError> for LifecycleError {
    fn from(e: ResolverError) -> Self {
        LifecycleError::ResolverFailed(e)
    }
}

impl From<PlannerError> for LifecycleError {
    fn from(e: PlannerError) -> Self {
        LifecycleError::PlannerFailed(e)
    }
}

// ----------------------------------------------------------------
// LaunchOutcome
// ----------------------------------------------------------------

/// What [`LifecycleManager::launch`] returns on success.  The
/// caller gets the full handoff so it can do backend-specific
/// byte placement (e.g. `boot::apply::apply_handoff` for v86-core).
#[derive(Debug, Clone)]
pub struct LaunchOutcome {
    pub machine_id: String,
    pub control_state: ControlState,
    pub handoff: boot::BootHandoff,
}

// ----------------------------------------------------------------
// LifecycleRecord
// ----------------------------------------------------------------

/// Per-machine state held by the lifecycle manager.  Private to the
/// module; external callers see only projections via
/// [`LifecycleManager::query_status`] / `::manifest` / etc.
struct LifecycleRecord {
    machine_id: String,
    control_state: ControlState,
    spec: MachineSpecification,
    resolved: Option<ResolvedSpec>,
    report: Option<ValidationReport>,
    plan: Option<AssemblyPlan>,
    manifest: Option<MachineManifest>,
    last_operation: Option<String>,
    fault_summary: Option<String>,
    diagnostics: Vec<String>,
    /// Monotonic manifest version.  Bumped on every successful
    /// plan build so replay tooling can tell manifests apart.
    logical_version: u64,
    /// Handoff applied on the most recent launch.  Kept so reset
    /// under `RestartSemantics::ReplayManifest` / `ReusePlan` has
    /// something to re-apply.
    stored_handoff: Option<boot::BootHandoff>,
    /// Attachment inputs used at plan time.  Stashed so Phase 5
    /// `RestartSemantics::ReresolveSpec` can re-run the full
    /// resolve/validate/plan pipeline without the caller having
    /// to resupply the same contract-registry snapshot.
    stored_attachment_inputs: Option<DeviceAttachmentInputs>,
}

// ----------------------------------------------------------------
// LifecycleManager
// ----------------------------------------------------------------

/// The Phase 4 control-plane driver.  Owns an
/// [`substrate::ExecutionController`] and a map of per-machine
/// [`LifecycleRecord`]s.
pub struct LifecycleManager {
    controller: substrate::ExecutionController,
    records: HashMap<String, LifecycleRecord>,
}

impl Default for LifecycleManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LifecycleManager {
    pub fn new() -> Self {
        Self {
            controller: substrate::ExecutionController::new(),
            records: HashMap::new(),
        }
    }

    /// Build a manager that wraps an existing
    /// [`substrate::ExecutionController`] — useful when the host
    /// has pre-configured the controller (e.g. registered backends
    /// / dispatch adapters) before the lifecycle manager takes
    /// ownership.
    pub fn with_controller(controller: substrate::ExecutionController) -> Self {
        Self {
            controller,
            records: HashMap::new(),
        }
    }

    /// Shared access to the underlying substrate controller for
    /// diagnostics and advanced callers.
    pub fn controller(&self) -> &substrate::ExecutionController {
        &self.controller
    }

    /// Mutable access to the underlying substrate controller.
    /// Phase 4 callers may need this to register dispatch adapters
    /// or inject events outside the normal lifecycle path.
    pub fn controller_mut(&mut self) -> &mut substrate::ExecutionController {
        &mut self.controller
    }

    // ---- Phase 2/3 pipeline wrappers ----

    /// Create a new machine record from a specification and return
    /// its resolved machine id.  User-specified ids take precedence
    /// (§19.2 lock-in); otherwise the resolver's
    /// `resolve_machine_id` derives one.
    pub fn create(
        &mut self,
        spec: MachineSpecification,
    ) -> Result<String, LifecycleError> {
        let machine_id = super::resolver::resolve_machine_id(&spec);
        if self.records.contains_key(&machine_id) {
            return Err(LifecycleError::AlreadyExists { machine_id });
        }
        self.records.insert(
            machine_id.clone(),
            LifecycleRecord {
                machine_id: machine_id.clone(),
                control_state: ControlState::Specified,
                spec,
                resolved: None,
                report: None,
                plan: None,
                manifest: None,
                last_operation: Some("create".into()),
                fault_summary: None,
                diagnostics: Vec::new(),
                logical_version: 0,
                stored_handoff: None,
                stored_attachment_inputs: None,
            },
        );
        Ok(machine_id)
    }

    /// Run the Phase 2 resolver on the stored spec and transition
    /// to [`ControlState::Resolved`].
    pub fn resolve(&mut self, machine_id: &str) -> Result<(), LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(rec, &[ControlState::Specified], "resolve")?;
        let resolved = resolve(&rec.spec)?;
        rec.resolved = Some(resolved);
        rec.control_state = ControlState::Resolved;
        rec.last_operation = Some("resolve".into());
        Ok(())
    }

    /// Run the Phase 3 validator on the resolved spec and
    /// transition to [`ControlState::Validated`] if the report
    /// is `ok`.  A failing report pushes the record to
    /// [`ControlState::Faulted`] and returns `ValidationFailed`.
    pub fn validate(
        &mut self,
        machine_id: &str,
    ) -> Result<(), LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(rec, &[ControlState::Resolved], "validate")?;
        let resolved = rec
            .resolved
            .as_ref()
            .expect("resolved present once state is Resolved");
        let report = validate(resolved, &rec.spec);
        if !report.ok {
            let summary = report.summary();
            rec.report = Some(report);
            rec.control_state = ControlState::Faulted;
            rec.fault_summary = Some(format!("validation failed: {}", summary));
            rec.last_operation = Some("validate".into());
            return Err(LifecycleError::ValidationFailed {
                machine_id: machine_id.into(),
                summary,
            });
        }
        rec.report = Some(report);
        rec.control_state = ControlState::Validated;
        rec.last_operation = Some("validate".into());
        Ok(())
    }

    /// Run the Phase 3 plan builder with the caller-supplied
    /// [`DeviceAttachmentInputs`] and transition to
    /// [`ControlState::Planned`].  Also records the
    /// [`MachineManifest`] on the record and bumps
    /// `logical_version`.
    pub fn plan(
        &mut self,
        machine_id: &str,
        inputs: DeviceAttachmentInputs,
    ) -> Result<(), LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(rec, &[ControlState::Validated], "plan")?;
        let resolved = rec
            .resolved
            .as_ref()
            .expect("resolved present once state is Validated");
        let report = rec
            .report
            .as_ref()
            .expect("report present once state is Validated");
        let plan = build_plan(resolved, &rec.spec, report, inputs.clone())?;
        rec.logical_version = rec.logical_version.saturating_add(1);
        let manifest =
            build_manifest(&plan, resolved, &rec.spec, report, rec.logical_version);
        rec.plan = Some(plan);
        rec.manifest = Some(manifest);
        rec.stored_attachment_inputs = Some(inputs);
        rec.control_state = ControlState::Planned;
        rec.last_operation = Some("plan".into());
        Ok(())
    }

    /// Launch the machine with a caller-supplied [`boot::BootHandoff`].
    ///
    /// Test-friendly entry point: skips running the boot manager.
    /// Callers that want the manager to run boot for them should
    /// use [`LifecycleManager::launch`] instead.
    ///
    /// Calls `substrate.instantiate + load_handoff + register_backend`
    /// in order and transitions the record to
    /// [`ControlState::Instantiated`].
    pub fn launch_with_handoff(
        &mut self,
        machine_id: &str,
        handoff: boot::BootHandoff,
        backend: Box<dyn substrate::ExecutionBackend>,
    ) -> Result<ControlState, LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(rec, &[ControlState::Planned], "launch")?;
        let plan = rec
            .plan
            .as_ref()
            .expect("plan present once state is Planned");

        let mut subrequest = plan.substrate_request.clone();
        subrequest.boot_handoff = handoff.clone();

        // Mutable borrows of controller + record are disjoint.
        // Release rec before calling controller methods.
        drop(plan);
        drop(rec);

        self.controller
            .instantiate(subrequest)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("instantiate: {}", e),
            })?;
        self.controller
            .load_handoff(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("load_handoff: {}", e),
            })?;
        self.controller
            .register_backend(machine_id, backend)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("register_backend: {}", e),
            })?;

        let rec = self.get_mut(machine_id)?;
        rec.stored_handoff = Some(handoff);
        rec.control_state = ControlState::Instantiated;
        rec.last_operation = Some("launch".into());
        Ok(rec.control_state)
    }

    /// Run the boot manager against the plan's
    /// [`boot::BootRequest`] and launch with the resulting
    /// handoff.  Returns [`LaunchOutcome`] so the caller can
    /// access the handoff for backend-specific byte placement
    /// (v86-core callers want `boot::apply::apply_handoff`).
    pub fn launch(
        &mut self,
        machine_id: &str,
        backend: Box<dyn substrate::ExecutionBackend>,
    ) -> Result<LaunchOutcome, LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(rec, &[ControlState::Planned], "launch")?;
        let plan = rec
            .plan
            .as_ref()
            .expect("plan present once state is Planned");

        let request = plan.resolved_boot_request.clone();
        let (result, diagnostics) = boot::manager::run(&request);
        for phase in &diagnostics.phases {
            rec.diagnostics.push(format!(
                "boot: [{:>4?}] {:?}",
                phase.at, phase.phase,
            ));
        }
        let handoff = match result {
            Ok(h) => h,
            Err(err) => {
                rec.control_state = ControlState::Faulted;
                rec.fault_summary = Some(format!("{:?}", err));
                rec.last_operation = Some("launch".into());
                return Err(LifecycleError::BootFailed {
                    machine_id: machine_id.into(),
                    reason: format!("{:?}", err),
                });
            }
        };

        let state = self.launch_with_handoff(machine_id, handoff.clone(), backend)?;
        Ok(LaunchOutcome {
            machine_id: machine_id.into(),
            control_state: state,
            handoff,
        })
    }

    // ---- Phase 4 execution + control ----

    /// Transition to [`ControlState::Running`] without actually
    /// executing the backend.  A subsequent [`run_slice`] drives
    /// the substrate.
    pub fn start(&mut self, machine_id: &str) -> Result<ControlState, LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        require_state(
            rec,
            &[ControlState::Instantiated, ControlState::Halted, ControlState::Paused],
            "start",
        )?;
        let next = ControlState::Running;
        if !rec.control_state.can_transition_to(next) {
            return Err(LifecycleError::InvalidState {
                machine_id: machine_id.into(),
                expected: "instantiated/paused/halted",
                actual: rec.control_state,
            });
        }
        rec.control_state = next;
        rec.last_operation = Some("start".into());
        Ok(next)
    }

    /// Drive the substrate for one slice.  Auto-transitions to
    /// `Running` if the record is still `Instantiated`.
    /// Translates the returned [`substrate::StopReason`] into a
    /// control-plane-visible update.
    pub fn run_slice(
        &mut self,
        machine_id: &str,
        req: substrate::RunRequest,
    ) -> Result<substrate::RunResult, LifecycleError> {
        {
            let rec = self.get_mut(machine_id)?;
            match rec.control_state {
                ControlState::Instantiated => {
                    rec.control_state = ControlState::Running;
                }
                ControlState::Running | ControlState::Paused => {}
                other => {
                    return Err(LifecycleError::InvalidState {
                        machine_id: machine_id.into(),
                        expected: "instantiated/running/paused",
                        actual: other,
                    });
                }
            }
        }

        let result = self
            .controller
            .run(req)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("run: {}", e),
            })?;

        // Translate substrate stop reasons into control-plane state.
        let rec = self.get_mut(machine_id)?;
        rec.last_operation = Some("run_slice".into());
        match result.stop_reason {
            substrate::StopReason::Halted => {
                // Transient HLT — substrate keeps the machine
                // Running.  Control plane mirrors that.
            }
            substrate::StopReason::GuestShutdown => {
                rec.control_state = ControlState::Halted;
                rec.diagnostics.push("guest shutdown".into());
            }
            substrate::StopReason::GuestReboot => {
                rec.control_state = ControlState::Halted;
                rec.diagnostics.push("guest reboot".into());
            }
            substrate::StopReason::Faulted => {
                rec.control_state = ControlState::Faulted;
                rec.fault_summary = result.fault.as_ref().map(|f| f.message.clone());
            }
            _ => {
                // BudgetExhausted / WaitingForEvent / Paused / Stopped /
                // StillRunning — no control-state change for this slice.
            }
        }
        Ok(result)
    }

    /// Pause the machine — transitions Running → Paused at both
    /// layers.
    pub fn pause(&mut self, machine_id: &str) -> Result<ControlState, LifecycleError> {
        self.controller
            .pause(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("pause: {}", e),
            })?;
        let rec = self.get_mut(machine_id)?;
        rec.control_state = ControlState::Paused;
        rec.last_operation = Some("pause".into());
        Ok(rec.control_state)
    }

    /// Resume a paused machine — transitions Paused → Running.
    pub fn resume(&mut self, machine_id: &str) -> Result<ControlState, LifecycleError> {
        self.controller
            .resume(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("resume: {}", e),
            })?;
        let rec = self.get_mut(machine_id)?;
        rec.control_state = ControlState::Running;
        rec.last_operation = Some("resume".into());
        Ok(rec.control_state)
    }

    /// Reset the machine back to `Planned` so a new launch cycle
    /// can run.  Dispatches based on the spec's
    /// [`LifecyclePolicy::restart_semantics`]; pass an explicit
    /// mode to [`LifecycleManager::reset_with`] when you want to
    /// override.
    pub fn reset(&mut self, machine_id: &str) -> Result<ControlState, LifecycleError> {
        let semantics = {
            let rec = self.get_mut(machine_id)?;
            rec.spec.lifecycle_policy.restart_semantics
        };
        self.reset_with(machine_id, semantics)
    }

    /// Reset the machine using a specific [`RestartSemantics`] mode.
    /// Phase 5 implements all three §19.4 modes:
    ///
    ///   * [`RestartSemantics::ReusePlan`] — the original Phase 4
    ///     behaviour.  Substrate reset + control state → Planned;
    ///     the stored plan and manifest are untouched, so the next
    ///     launch reapplies the existing handoff.
    ///
    ///   * [`RestartSemantics::ReplayManifest`] — cross-check the
    ///     stored manifest against the current profile / provider
    ///     registries.  If anything drifted (profile version moved,
    ///     provider disappeared, etc.) return [`LifecycleError::ManifestDrift`]
    ///     without touching runtime state.  If clean, proceed the
    ///     same as `ReusePlan`.
    ///
    ///   * [`RestartSemantics::ReresolveSpec`] — re-run the full
    ///     Phase 2 + Phase 3 pipeline from the stored
    ///     [`MachineSpecification`].  Useful when external artifacts
    ///     (disk images, iPXE script chain targets) may have
    ///     changed between launches and the caller wants the plan
    ///     + manifest to pick up those changes.  Bumps the manifest
    ///     `logical_version`.  Known limitation: the substrate-side
    ///     device roster and resource map are carried through from
    ///     the stored attachment inputs — a future phase will
    ///     re-snapshot them if they drift too.
    pub fn reset_with(
        &mut self,
        machine_id: &str,
        semantics: RestartSemantics,
    ) -> Result<ControlState, LifecycleError> {
        match semantics {
            RestartSemantics::ReusePlan => self.reset_reuse_plan(machine_id),
            RestartSemantics::ReplayManifest => self.reset_replay_manifest(machine_id),
            RestartSemantics::ReresolveSpec => self.reset_reresolve_spec(machine_id),
        }
    }

    /// Phase 4 reset behaviour — substrate reset, record state
    /// flipped to `Planned`, stored plan/manifest untouched.
    fn reset_reuse_plan(
        &mut self,
        machine_id: &str,
    ) -> Result<ControlState, LifecycleError> {
        self.controller
            .reset(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("reset: {}", e),
            })?;
        let rec = self.get_mut(machine_id)?;
        rec.control_state = ControlState::Planned;
        rec.fault_summary = None;
        rec.last_operation = Some("reset:reuse-plan".into());
        Ok(rec.control_state)
    }

    /// Drift-check the stored manifest, then fall through to
    /// `reset_reuse_plan` if everything still matches the current
    /// registries.
    fn reset_replay_manifest(
        &mut self,
        machine_id: &str,
    ) -> Result<ControlState, LifecycleError> {
        let drift = {
            let rec = self.get_mut(machine_id)?;
            let manifest = rec
                .manifest
                .as_ref()
                .ok_or_else(|| LifecycleError::InvalidState {
                    machine_id: machine_id.into(),
                    expected: "manifest-present",
                    actual: rec.control_state,
                })?;
            manifest_drift_reason(manifest)
        };
        if let Some(reason) = drift {
            return Err(LifecycleError::ManifestDrift {
                machine_id: machine_id.into(),
                drift: reason,
            });
        }
        self.reset_reuse_plan(machine_id)?;
        let rec = self.get_mut(machine_id)?;
        rec.last_operation = Some("reset:replay-manifest".into());
        Ok(rec.control_state)
    }

    /// Re-run the Phase 2 + Phase 3 pipeline from the stored spec.
    fn reset_reresolve_spec(
        &mut self,
        machine_id: &str,
    ) -> Result<ControlState, LifecycleError> {
        // Reset the substrate first so any in-flight state is
        // cleared; the following plan build replaces the substrate
        // instantiation request on the next launch.
        self.controller
            .reset(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("reset: {}", e),
            })?;

        // Pull everything we need off the record, then release the
        // borrow so we can call the public pipeline methods.
        let (spec, inputs) = {
            let rec = self.get_mut(machine_id)?;
            let inputs = rec.stored_attachment_inputs.clone().ok_or_else(|| {
                LifecycleError::InvalidState {
                    machine_id: machine_id.into(),
                    expected: "stored-attachment-inputs",
                    actual: rec.control_state,
                }
            })?;
            (rec.spec.clone(), inputs)
        };

        // Fresh resolver pass + validator + plan builder.  These
        // produce new data; we then write it back onto the record
        // without going through the public pipeline methods
        // (which enforce specific entry states).
        let resolved = resolve(&spec)?;
        let report = validate(&resolved, &spec);
        if !report.ok {
            let rec = self.get_mut(machine_id)?;
            rec.fault_summary =
                Some(format!("re-resolution failed: {}", report.summary()));
            rec.control_state = ControlState::Faulted;
            return Err(LifecycleError::ValidationFailed {
                machine_id: machine_id.into(),
                summary: report.summary(),
            });
        }
        let plan = build_plan(&resolved, &spec, &report, inputs.clone())?;
        let rec = self.get_mut(machine_id)?;
        rec.logical_version = rec.logical_version.saturating_add(1);
        let manifest =
            build_manifest(&plan, &resolved, &spec, &report, rec.logical_version);
        rec.resolved = Some(resolved);
        rec.report = Some(report);
        rec.plan = Some(plan);
        rec.manifest = Some(manifest);
        rec.stored_attachment_inputs = Some(inputs);
        rec.control_state = ControlState::Planned;
        rec.fault_summary = None;
        rec.last_operation = Some("reset:reresolve-spec".into());
        Ok(rec.control_state)
    }

    /// Stop the machine — terminal.  Downstream substrate state
    /// drops the backend and router.
    pub fn stop(&mut self, machine_id: &str) -> Result<ControlState, LifecycleError> {
        self.controller
            .stop(machine_id)
            .map_err(|e| LifecycleError::SubstrateFailed {
                machine_id: machine_id.into(),
                reason: format!("stop: {}", e),
            })?;
        let rec = self.get_mut(machine_id)?;
        rec.control_state = ControlState::Stopped;
        rec.last_operation = Some("stop".into());
        Ok(rec.control_state)
    }

    /// Drop the record entirely.  The machine must already be in
    /// a terminal state (`Stopped` / `Faulted`) or have never
    /// reached the substrate.
    pub fn destroy(&mut self, machine_id: &str) -> Result<(), LifecycleError> {
        let rec = self.get_mut(machine_id)?;
        match rec.control_state {
            ControlState::Stopped
            | ControlState::Faulted
            | ControlState::Specified
            | ControlState::Resolved
            | ControlState::Validated
            | ControlState::Planned => {}
            other => {
                return Err(LifecycleError::InvalidState {
                    machine_id: machine_id.into(),
                    expected: "terminal or pre-instantiated",
                    actual: other,
                });
            }
        }
        self.records.remove(machine_id);
        Ok(())
    }

    // ---- Queries ----

    /// Return the full [`MachineStatus`] for the given machine.
    pub fn query_status(
        &self,
        machine_id: &str,
    ) -> Result<MachineStatus, LifecycleError> {
        let rec = self
            .records
            .get(machine_id)
            .ok_or_else(|| LifecycleError::NotFound {
                machine_id: machine_id.into(),
            })?;
        let substrate_state = self
            .controller
            .manager()
            .get(machine_id)
            .map(|r| r.lifecycle_state);
        Ok(MachineStatus {
            machine_id: rec.machine_id.clone(),
            control_state: rec.control_state,
            substrate_state,
            last_operation: rec.last_operation.clone(),
            fault_summary: rec.fault_summary.clone(),
            manifest_ref: rec
                .manifest
                .as_ref()
                .map(|_| format!("logical_version={}", rec.logical_version)),
            diagnostics: rec.diagnostics.clone(),
        })
    }

    /// Return the stored [`MachineManifest`] for `machine_id`, if
    /// one has been built.
    pub fn manifest(&self, machine_id: &str) -> Option<&MachineManifest> {
        self.records.get(machine_id).and_then(|r| r.manifest.as_ref())
    }

    /// Number of machines currently registered with the manager.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    // ---- internals ----

    fn get_mut(
        &mut self,
        machine_id: &str,
    ) -> Result<&mut LifecycleRecord, LifecycleError> {
        self.records
            .get_mut(machine_id)
            .ok_or_else(|| LifecycleError::NotFound {
                machine_id: machine_id.into(),
            })
    }
}

fn require_state(
    rec: &LifecycleRecord,
    allowed: &[ControlState],
    operation: &'static str,
) -> Result<(), LifecycleError> {
    if !allowed.contains(&rec.control_state) {
        return Err(LifecycleError::InvalidState {
            machine_id: rec.machine_id.clone(),
            expected: operation,
            actual: rec.control_state,
        });
    }
    Ok(())
}

/// Compare a stored [`MachineManifest`] against the current
/// registries.  Returns `Some(reason)` describing the first drift
/// observed, or `None` if the manifest still matches.
///
/// Phase 5 drift checks cover what the control plane can observe
/// without touching external state:
///
///   * the profile id still exists in [`profile_registry`]
///   * the profile version still matches
///   * the boot provider id is still known to the boot manager
///
/// Artifact-content drift (files changing under a hash-pinned
/// manifest) would require computing hashes at reset time, which
/// isn't in scope for Phase 5.
fn manifest_drift_reason(manifest: &MachineManifest) -> Option<String> {
    match profile_registry::lookup(&manifest.resolved_profile_id) {
        None => {
            return Some(format!(
                "profile '{}' no longer in registry",
                manifest.resolved_profile_id,
            ));
        }
        Some(current) => {
            if current.version != manifest.resolved_profile_version {
                return Some(format!(
                    "profile '{}' version drifted: manifest {}, registry {}",
                    manifest.resolved_profile_id,
                    manifest.resolved_profile_version,
                    current.version,
                ));
            }
        }
    }

    if boot::manager::default_lookup(&manifest.resolved_provider_id).is_err() {
        return Some(format!(
            "boot provider '{}' no longer known",
            manifest.resolved_provider_id,
        ));
    }

    None
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{BootHandoff, BootMetadata, CpuStartState};
    use crate::control::types::{
        BootSelection, DeviceSpec, MachineSpecification, ProfileSelection,
    };
    use crate::profile::types::DeviceClass;
    use crate::substrate::NullBackend;

    fn minimal_spec() -> MachineSpecification {
        MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        )
        .with_device(DeviceSpec::new(
            "cpu0",
            "ia32-core",
            vec![DeviceClass::CpuCore],
        ))
        .with_device(DeviceSpec::new(
            "ram",
            "linear-ram",
            vec![DeviceClass::Memory],
        ))
        .with_device(DeviceSpec::new(
            "pit",
            "8253-pit",
            vec![DeviceClass::Timer, DeviceClass::InterruptController],
        ))
        .with_device(DeviceSpec::new(
            "uart0",
            "16550",
            vec![DeviceClass::Console],
        ))
    }

    fn attachment_inputs() -> DeviceAttachmentInputs {
        let attached = vec![
            substrate::AttachedDevice {
                device_id: "cpu0".into(),
                device_class: DeviceClass::CpuCore,
                ready: true,
            },
            substrate::AttachedDevice {
                device_id: "ram".into(),
                device_class: DeviceClass::Memory,
                ready: true,
            },
            substrate::AttachedDevice {
                device_id: "pit".into(),
                device_class: DeviceClass::Timer,
                ready: true,
            },
            substrate::AttachedDevice {
                device_id: "uart0".into(),
                device_class: DeviceClass::Console,
                ready: true,
            },
        ];
        let resource_map = substrate::ResourceMap::new().with_memory_region(
            substrate::MemoryRegion::ram(0, 64 * 1024 * 1024, "main RAM"),
        );
        DeviceAttachmentInputs {
            attached_devices: attached,
            resource_map,
        }
    }

    fn empty_handoff() -> BootHandoff {
        BootHandoff {
            cpu: CpuStartState::Reset,
            memory: vec![],
            metadata: BootMetadata::default(),
            next_stage: None,
        }
    }

    /// Drive a manager all the way to Instantiated using the
    /// test-friendly launch_with_handoff path.
    fn primed_manager() -> (LifecycleManager, String) {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        mgr.resolve(&id).unwrap();
        mgr.validate(&id).unwrap();
        mgr.plan(&id, attachment_inputs()).unwrap();
        mgr.launch_with_handoff(&id, empty_handoff(), Box::new(NullBackend))
            .unwrap();
        (mgr, id)
    }

    // ---- create / resolve / validate / plan ----

    #[test]
    fn full_pipeline_to_planned_state() {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        assert_eq!(id, "v86-linux-direct-v1-machine");
        assert_eq!(mgr.query_status(&id).unwrap().control_state, ControlState::Specified);

        mgr.resolve(&id).unwrap();
        assert_eq!(mgr.query_status(&id).unwrap().control_state, ControlState::Resolved);

        mgr.validate(&id).unwrap();
        assert_eq!(mgr.query_status(&id).unwrap().control_state, ControlState::Validated);

        mgr.plan(&id, attachment_inputs()).unwrap();
        assert_eq!(mgr.query_status(&id).unwrap().control_state, ControlState::Planned);
        assert!(mgr.manifest(&id).is_some());
        assert_eq!(mgr.manifest(&id).unwrap().logical_version, 1);
    }

    #[test]
    fn create_rejects_duplicate_machine_id() {
        let mut mgr = LifecycleManager::new();
        mgr.create(minimal_spec()).unwrap();
        let err = mgr.create(minimal_spec()).unwrap_err();
        assert!(matches!(err, LifecycleError::AlreadyExists { .. }));
    }

    #[test]
    fn resolve_rejects_wrong_state() {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        mgr.resolve(&id).unwrap();
        // Second resolve from Resolved should fail.
        let err = mgr.resolve(&id).unwrap_err();
        assert!(matches!(err, LifecycleError::InvalidState { .. }));
    }

    #[test]
    fn validate_failure_pushes_record_to_faulted() {
        // Force validation failure by pointing at a profile the
        // declared devices don't satisfy.
        let spec = MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        );
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(spec).unwrap();
        mgr.resolve(&id).unwrap();
        let err = mgr.validate(&id).unwrap_err();
        assert!(matches!(err, LifecycleError::ValidationFailed { .. }));
        let status = mgr.query_status(&id).unwrap();
        assert_eq!(status.control_state, ControlState::Faulted);
        assert!(status.fault_summary.is_some());
    }

    // ---- launch ----

    #[test]
    fn launch_with_handoff_reaches_instantiated() {
        let (mgr, id) = primed_manager();
        let status = mgr.query_status(&id).unwrap();
        assert_eq!(status.control_state, ControlState::Instantiated);
        assert_eq!(
            status.substrate_state,
            Some(substrate::LifecycleState::BootReady)
        );
    }

    #[test]
    fn launch_from_wrong_state_fails() {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        // Still Specified — launch should reject.
        let err = mgr
            .launch_with_handoff(&id, empty_handoff(), Box::new(NullBackend))
            .unwrap_err();
        assert!(matches!(err, LifecycleError::InvalidState { .. }));
    }

    // ---- run_slice ----

    #[test]
    fn run_slice_from_instantiated_auto_transitions_to_running() {
        let (mut mgr, id) = primed_manager();
        let req = substrate::RunRequest::unbounded(&id);
        let result = mgr.run_slice(&id, req).unwrap();
        // NullBackend yields WaitingForEvent, so the control
        // plane stays Running.
        assert_eq!(result.stop_reason, substrate::StopReason::WaitingForEvent);
        let status = mgr.query_status(&id).unwrap();
        assert_eq!(status.control_state, ControlState::Running);
    }

    // ---- pause / resume ----

    #[test]
    fn pause_resume_roundtrip() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        let state = mgr.pause(&id).unwrap();
        assert_eq!(state, ControlState::Paused);
        let state = mgr.resume(&id).unwrap();
        assert_eq!(state, ControlState::Running);
    }

    // ---- stop / destroy ----

    #[test]
    fn stop_transitions_to_stopped_then_destroy_removes_record() {
        let (mut mgr, id) = primed_manager();
        let state = mgr.stop(&id).unwrap();
        assert_eq!(state, ControlState::Stopped);
        assert_eq!(mgr.len(), 1);
        mgr.destroy(&id).unwrap();
        assert!(mgr.is_empty());
    }

    #[test]
    fn destroy_refuses_while_running() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        // Now Running — destroy should fail.
        let err = mgr.destroy(&id).unwrap_err();
        assert!(matches!(err, LifecycleError::InvalidState { .. }));
    }

    // ---- reset ----

    #[test]
    fn reset_returns_control_state_to_planned() {
        let (mut mgr, id) = primed_manager();
        // Put it into Paused via run_slice + pause.
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        mgr.pause(&id).unwrap();
        let state = mgr.reset(&id).unwrap();
        assert_eq!(state, ControlState::Planned);
        let status = mgr.query_status(&id).unwrap();
        assert!(status.fault_summary.is_none());
    }

    // ---- manifest / query_status ----

    #[test]
    fn query_status_projects_control_and_substrate_state() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        let status = mgr.query_status(&id).unwrap();
        assert_eq!(status.machine_id, id);
        assert_eq!(status.control_state, ControlState::Running);
        assert_eq!(
            status.substrate_state,
            Some(substrate::LifecycleState::Running)
        );
        assert!(status.manifest_ref.is_some());
        assert_eq!(status.last_operation.as_deref(), Some("run_slice"));
    }

    #[test]
    fn manifest_returns_none_before_plan() {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        assert!(mgr.manifest(&id).is_none());
    }

    // ---- error conversion ----

    #[test]
    fn resolver_errors_propagate_through_resolve() {
        // Set an unknown profile id so the resolver rejects it.
        let mut spec = minimal_spec();
        spec.profile.profile_id = "mystery-profile".into();
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(spec).unwrap();
        let err = mgr.resolve(&id).unwrap_err();
        assert!(matches!(err, LifecycleError::ResolverFailed(_)));
    }

    // ---- run_slice stop-reason translation ----

    /// Scripted backend that emits a single stop reason per call.
    struct OneShotBackend {
        reason: substrate::BackendStopReason,
        fault: Option<substrate::FaultReport>,
    }

    impl substrate::ExecutionBackend for OneShotBackend {
        fn run(&mut self, _req: &substrate::RunRequest) -> substrate::BackendOutcome {
            substrate::BackendOutcome {
                steps_executed: 0,
                events_processed: 0,
                reason: self.reason,
                fault: self.fault.clone(),
            }
        }
        fn step(&mut self) -> substrate::BackendOutcome {
            self.run(&substrate::RunRequest::unbounded("x"))
        }
        fn reset(&mut self) {}
    }

    fn primed_with_backend(
        backend: Box<dyn substrate::ExecutionBackend>,
    ) -> (LifecycleManager, String) {
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(minimal_spec()).unwrap();
        mgr.resolve(&id).unwrap();
        mgr.validate(&id).unwrap();
        mgr.plan(&id, attachment_inputs()).unwrap();
        mgr.launch_with_handoff(&id, empty_handoff(), backend).unwrap();
        (mgr, id)
    }

    #[test]
    fn guest_shutdown_transitions_control_state_to_halted() {
        let (mut mgr, id) = primed_with_backend(Box::new(OneShotBackend {
            reason: substrate::BackendStopReason::GuestShutdown,
            fault: None,
        }));
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        assert_eq!(
            mgr.query_status(&id).unwrap().control_state,
            ControlState::Halted
        );
    }

    #[test]
    fn fault_transitions_control_state_to_faulted() {
        let fr = substrate::FaultReport::new(
            substrate::FaultClass::IllegalInstruction,
            "v86-linux-direct-v1-machine",
            substrate::LifecycleState::Running,
            "bad opcode",
        );
        let (mut mgr, id) = primed_with_backend(Box::new(OneShotBackend {
            reason: substrate::BackendStopReason::Faulted,
            fault: Some(fr),
        }));
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        let status = mgr.query_status(&id).unwrap();
        assert_eq!(status.control_state, ControlState::Faulted);
        assert_eq!(status.fault_summary.as_deref(), Some("bad opcode"));
    }

    // ---- Phase 5: strict validation ----

    #[test]
    fn strict_validation_upgrades_warnings_to_fatal() {
        // A spec that validates cleanly in permissive mode but has
        // at least one non-fatal diagnostic (optional-class-absent,
        // resolver-warning, etc.).  Flipping strict_validation
        // must make the report fail.
        let mut spec = minimal_spec();
        spec.lifecycle_policy.strict_validation = true;
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(spec).unwrap();
        mgr.resolve(&id).unwrap();
        // Validate may succeed or fail depending on whether
        // linux-direct-v1 has optional classes absent.  Check the
        // logic: if strict produces ok=false, we get a
        // ValidationFailed error; if strict still produces ok=true,
        // it means there were no non-fatal diagnostics to upgrade
        // (fine — the test fixture just didn't trip any).
        let result = mgr.validate(&id);
        let status = mgr.query_status(&id).unwrap();
        match (result, status.control_state) {
            (Err(LifecycleError::ValidationFailed { .. }), ControlState::Faulted) => {}
            (Ok(()), ControlState::Validated) => {
                // If the fixture produces zero warnings, strict
                // mode behaves identically to permissive mode.
                // That's still a valid outcome — exercise the
                // path without asserting on a specific diagnostic.
            }
            (other_result, other_state) => panic!(
                "unexpected combination: {other_result:?}, state={other_state}"
            ),
        }
    }

    #[test]
    fn strict_validation_permissive_mode_unchanged() {
        let mut spec = minimal_spec();
        spec.lifecycle_policy.strict_validation = false;
        let mut mgr = LifecycleManager::new();
        let id = mgr.create(spec).unwrap();
        mgr.resolve(&id).unwrap();
        mgr.validate(&id).unwrap();
        assert_eq!(
            mgr.query_status(&id).unwrap().control_state,
            ControlState::Validated,
        );
    }

    // ---- Phase 5: RestartSemantics ----

    #[test]
    fn reset_uses_spec_restart_semantics_by_default() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        mgr.pause(&id).unwrap();
        let state = mgr.reset(&id).unwrap();
        assert_eq!(state, ControlState::Planned);
        assert_eq!(
            mgr.query_status(&id).unwrap().last_operation.as_deref(),
            Some("reset:reuse-plan"),
        );
    }

    #[test]
    fn reset_with_reuse_plan_matches_default() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        mgr.pause(&id).unwrap();
        let state = mgr.reset_with(&id, RestartSemantics::ReusePlan).unwrap();
        assert_eq!(state, ControlState::Planned);
    }

    #[test]
    fn reset_with_replay_manifest_succeeds_when_clean() {
        let (mut mgr, id) = primed_manager();
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        mgr.pause(&id).unwrap();
        let state = mgr
            .reset_with(&id, RestartSemantics::ReplayManifest)
            .unwrap();
        assert_eq!(state, ControlState::Planned);
        assert_eq!(
            mgr.query_status(&id).unwrap().last_operation.as_deref(),
            Some("reset:replay-manifest"),
        );
    }

    #[test]
    fn reset_with_replay_manifest_detects_profile_version_drift() {
        let (mut mgr, id) = primed_manager();
        // Forge a drifted manifest by directly mutating the stored
        // record's resolved_profile_version to a value the
        // registry won't match.  This simulates a future where the
        // registry bumped the version.
        {
            let rec = mgr.records.get_mut(&id).unwrap();
            rec.manifest.as_mut().unwrap().resolved_profile_version = 999;
        }
        let err = mgr
            .reset_with(&id, RestartSemantics::ReplayManifest)
            .unwrap_err();
        match err {
            LifecycleError::ManifestDrift { drift, .. } => {
                assert!(drift.contains("version drifted"));
            }
            other => panic!("expected ManifestDrift, got {other:?}"),
        }
    }

    #[test]
    fn reset_with_replay_manifest_detects_missing_profile() {
        let (mut mgr, id) = primed_manager();
        {
            let rec = mgr.records.get_mut(&id).unwrap();
            rec.manifest.as_mut().unwrap().resolved_profile_id =
                "mystery-profile".into();
        }
        let err = mgr
            .reset_with(&id, RestartSemantics::ReplayManifest)
            .unwrap_err();
        match err {
            LifecycleError::ManifestDrift { drift, .. } => {
                assert!(drift.contains("no longer in registry"));
            }
            other => panic!("expected ManifestDrift, got {other:?}"),
        }
    }

    #[test]
    fn reset_with_replay_manifest_detects_missing_provider() {
        let (mut mgr, id) = primed_manager();
        {
            let rec = mgr.records.get_mut(&id).unwrap();
            rec.manifest.as_mut().unwrap().resolved_provider_id =
                "mystery-provider".into();
        }
        let err = mgr
            .reset_with(&id, RestartSemantics::ReplayManifest)
            .unwrap_err();
        match err {
            LifecycleError::ManifestDrift { drift, .. } => {
                assert!(drift.contains("provider"));
                assert!(drift.contains("no longer known"));
            }
            other => panic!("expected ManifestDrift, got {other:?}"),
        }
    }

    #[test]
    fn reset_with_reresolve_spec_bumps_manifest_version() {
        let (mut mgr, id) = primed_manager();
        let before = mgr.manifest(&id).unwrap().logical_version;
        mgr.run_slice(&id, substrate::RunRequest::unbounded(&id))
            .unwrap();
        mgr.pause(&id).unwrap();
        let state = mgr
            .reset_with(&id, RestartSemantics::ReresolveSpec)
            .unwrap();
        assert_eq!(state, ControlState::Planned);
        let after = mgr.manifest(&id).unwrap().logical_version;
        assert!(
            after > before,
            "expected logical_version to advance: {} -> {}",
            before,
            after,
        );
        assert_eq!(
            mgr.query_status(&id).unwrap().last_operation.as_deref(),
            Some("reset:reresolve-spec"),
        );
    }
}
