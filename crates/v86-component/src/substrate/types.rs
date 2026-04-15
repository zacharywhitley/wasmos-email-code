//! Core data types for the Execution Substrate Interface.
//!
//! These types are the vocabulary that the control plane, device
//! plane, and boot component exchange with the execution substrate.
//! Everything here is plain data — no I/O, no runtime state, no
//! calls into v86-core.  Phase 1 implements the type layer only;
//! instance management, execution control, and dispatch come in
//! phases 2–5 (see [`super`] doc).
//!
//! ## §21 Q&A decisions locked in
//!
//! * **21.1 Memory ownership**: substrate owns all guest memory.
//! * **21.2 PIO scope**: first-class in v1, parity with MMIO.
//! * **21.3 Event model**: polling + explicit `inject_interrupt`.
//! * **21.4 Reset policy**: [`ResetPolicy::ReapplyHandoff`] default;
//!   [`ResetPolicy::Rebuild`] re-invokes the boot manager.
//! * **21.5 Multi-core**: `cpu_id: u32` reserved (always 0 in v1).

// ----------------------------------------------------------------
// LifecycleState
// ----------------------------------------------------------------

/// Explicit lifecycle state of a machine instance.
///
/// Transitions must follow the allowed graph; see
/// [`LifecycleState::can_transition_to`].
///
/// ```text
///   Declared → Instantiated → BootReady → Running ⇄ Paused
///                                ↑          ↓         ↓
///                                └── Resetting ← Halted
///                                      Running → Faulted
///                                 any active state → Stopped
/// ```
///
/// `Stopped` is terminal; no further transitions are allowed.
/// `Faulted` is not a direct entry to `Resetting` in v1 — a faulted
/// machine must be `Stopped` and a new instance created (§12.2).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
pub enum LifecycleState {
    /// Instantiation request received; no runtime objects yet.
    Declared,
    /// Runtime objects allocated; boot handoff not yet loaded.
    Instantiated,
    /// Handoff loaded; machine can execute.
    BootReady,
    /// Actively executing guest code.
    Running,
    /// Execution paused by policy or control request.
    Paused,
    /// Guest reached a halt state (HLT waiting for IRQ).
    Halted,
    /// Reset in progress.
    Resetting,
    /// Machine terminated; not resumable.
    Stopped,
    /// Substrate or guest fault requires handling.
    Faulted,
}

impl LifecycleState {
    /// Returns `true` if a transition from `self` to `next` is
    /// permitted by the lifecycle graph in §12.2.
    pub fn can_transition_to(self, next: LifecycleState) -> bool {
        use LifecycleState::*;
        // Stopped is terminal — no outgoing transitions.
        if self == Stopped {
            return false;
        }
        // "any active state → Stopped" (§12.2).
        if next == Stopped {
            return true;
        }
        matches!(
            (self, next),
            (Declared, Instantiated)
                | (Instantiated, BootReady)
                | (BootReady, Running)
                | (Running, Paused)
                | (Paused, Running)
                | (Running, Halted)
                | (Running, Faulted)
                | (Paused, Resetting)
                | (Halted, Resetting)
                | (Resetting, BootReady)
        )
    }

    /// Stable machine-readable label for diagnostics and WIT exports.
    pub const fn as_str(self) -> &'static str {
        match self {
            LifecycleState::Declared => "declared",
            LifecycleState::Instantiated => "instantiated",
            LifecycleState::BootReady => "boot-ready",
            LifecycleState::Running => "running",
            LifecycleState::Paused => "paused",
            LifecycleState::Halted => "halted",
            LifecycleState::Resetting => "resetting",
            LifecycleState::Stopped => "stopped",
            LifecycleState::Faulted => "faulted",
        }
    }
}

impl std::fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// BudgetKind
// ----------------------------------------------------------------

/// How an execution budget is expressed.  See §14.1.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub enum BudgetKind {
    /// No budget limit; run until halt, fault, event, or pause.
    None,
    /// Limit by instruction / micro-op step count.
    Steps,
    /// Limit by virtual tick count (clock-driven, deterministic).
    VirtualTicks,
    /// Limit by wall-clock duration in milliseconds.  Only valid
    /// when wall-time use is explicitly allowed — weakens
    /// determinism (§14.1).
    WallTime,
}

impl BudgetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            BudgetKind::None => "none",
            BudgetKind::Steps => "steps",
            BudgetKind::VirtualTicks => "virtual-ticks",
            BudgetKind::WallTime => "wall-time",
        }
    }
}

impl std::fmt::Display for BudgetKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// StopReason
// ----------------------------------------------------------------

/// Why a `run` or `step` operation returned.  See §8.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Execution is still in progress.  Only used for intermediate
    /// status queries, never as a terminal [`RunResult::stop_reason`].
    StillRunning,
    /// Stopped because of an explicit pause request.
    Paused,
    /// Guest executed HLT (or equivalent) awaiting an interrupt.
    /// Distinct from [`StopReason::GuestShutdown`].
    Halted,
    /// The run budget (step / tick / wall-time) was exhausted.
    BudgetExhausted,
    /// Execution yielded while waiting for an external event —
    /// device interrupt, control-plane command, timer expiry.
    WaitingForEvent,
    /// A fault was raised during execution.  See [`RunResult::fault`].
    Faulted,
    /// Terminated by an explicit stop command from the control plane.
    Stopped,
    /// Guest requested shutdown (ACPI S5, firmware halt).
    GuestShutdown,
    /// Guest requested a reboot (triple fault, ACPI reset).
    GuestReboot,
}

impl StopReason {
    /// Returns `true` if this reason ends the current `run` call.
    /// Only [`StopReason::StillRunning`] is non-terminal.
    pub const fn is_terminal(self) -> bool {
        !matches!(self, StopReason::StillRunning)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            StopReason::StillRunning => "still-running",
            StopReason::Paused => "paused",
            StopReason::Halted => "halted",
            StopReason::BudgetExhausted => "budget-exhausted",
            StopReason::WaitingForEvent => "waiting-for-event",
            StopReason::Faulted => "faulted",
            StopReason::Stopped => "stopped",
            StopReason::GuestShutdown => "guest-shutdown",
            StopReason::GuestReboot => "guest-reboot",
        }
    }
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// FaultClass
// ----------------------------------------------------------------

/// Classification of a runtime fault.  See §13.1.
///
/// Most classes are fatal — the machine must be stopped and
/// re-created.  The two lifecycle events — [`FaultClass::GuestShutdown`]
/// and [`FaultClass::GuestReboot`] — are non-fatal; they signal
/// normal guest-initiated lifecycle transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultClass {
    /// Boot handoff was missing required fields or structurally invalid.
    BootHandoffInvalid,
    /// Guest accessed memory outside any mapped region.
    InvalidMemoryAccess,
    /// Guest accessed a declared device region that returned an error.
    InvalidDeviceAccess,
    /// Guest MMIO/PIO against an undeclared address.
    UnmappedIo,
    /// Guest executed an illegal or unsupported instruction.
    IllegalInstruction,
    /// Device dispatch hook panicked or returned an unrecoverable error.
    DeviceDispatchFailure,
    /// Execution budget encountered an internal error.
    ExecutionBudgetError,
    /// Internal substrate invariant violated.
    SubstrateInternalFailure,
    /// Operation not supported by this backend or machine shape.
    UnsupportedOperation,
    /// Guest-initiated shutdown.  **Non-fatal lifecycle event** (§13.1).
    GuestShutdown,
    /// Guest-initiated reboot.  **Non-fatal lifecycle event** (§13.1).
    GuestReboot,
}

impl FaultClass {
    /// Default fatality per §13.1.  `GuestShutdown` and `GuestReboot`
    /// are non-fatal lifecycle events; all other classes default to
    /// fatal.  Callers may override via [`FaultReport::fatal`].
    pub const fn default_fatality(self) -> bool {
        !matches!(self, FaultClass::GuestShutdown | FaultClass::GuestReboot)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            FaultClass::BootHandoffInvalid => "boot-handoff-invalid",
            FaultClass::InvalidMemoryAccess => "invalid-memory-access",
            FaultClass::InvalidDeviceAccess => "invalid-device-access",
            FaultClass::UnmappedIo => "unmapped-io",
            FaultClass::IllegalInstruction => "illegal-instruction",
            FaultClass::DeviceDispatchFailure => "device-dispatch-failure",
            FaultClass::ExecutionBudgetError => "execution-budget-error",
            FaultClass::SubstrateInternalFailure => "substrate-internal-failure",
            FaultClass::UnsupportedOperation => "unsupported-operation",
            FaultClass::GuestShutdown => "guest-shutdown",
            FaultClass::GuestReboot => "guest-reboot",
        }
    }
}

impl std::fmt::Display for FaultClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// FaultReport
// ----------------------------------------------------------------

/// A structured runtime fault.  See §13.2.
///
/// Produced by the substrate when execution cannot continue (or when
/// a lifecycle event like shutdown/reboot is raised).  The control
/// plane uses the `fatal` flag plus the `fault_class` to decide
/// whether to recover, reset, or terminate the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultReport {
    /// Classification of the fault.
    pub fault_class: FaultClass,
    /// Id of the machine instance that raised the fault.
    pub machine_id: String,
    /// CPU id within the machine.  Always 0 in v1 (§21.5 lock-in);
    /// reserved for future multi-core support.
    pub cpu_id: u32,
    /// Lifecycle state at the moment the fault was raised.
    pub lifecycle_state_at_fault: LifecycleState,
    /// Human-readable description.
    pub message: String,
    /// Fault location if known — e.g. guest EIP or faulting address.
    pub location: Option<String>,
    /// Related device / resource id, if the fault is attributable
    /// to a specific attachment (e.g. `"ne2k-pci-0"`).
    pub related_resource: Option<String>,
    /// Whether this fault is fatal.  Non-fatal faults are lifecycle
    /// events the control plane may recover from (shutdown / reboot).
    pub fatal: bool,
}

impl FaultReport {
    /// Construct a report with `fatal` defaulted from the class
    /// (§13.1 rules).  Use the builder methods below to attach
    /// optional context.
    pub fn new(
        fault_class: FaultClass,
        machine_id: impl Into<String>,
        lifecycle_state_at_fault: LifecycleState,
        message: impl Into<String>,
    ) -> Self {
        Self {
            fault_class,
            machine_id: machine_id.into(),
            cpu_id: 0,
            lifecycle_state_at_fault,
            message: message.into(),
            location: None,
            related_resource: None,
            fatal: fault_class.default_fatality(),
        }
    }

    pub fn with_location(mut self, loc: impl Into<String>) -> Self {
        self.location = Some(loc.into());
        self
    }

    pub fn with_related_resource(mut self, resource: impl Into<String>) -> Self {
        self.related_resource = Some(resource.into());
        self
    }

    pub fn with_cpu_id(mut self, cpu_id: u32) -> Self {
        self.cpu_id = cpu_id;
        self
    }

    /// Override the default fatality from the class.  Use sparingly —
    /// the class rules capture the common case.
    pub fn with_fatal(mut self, fatal: bool) -> Self {
        self.fatal = fatal;
        self
    }
}

// ----------------------------------------------------------------
// RunRequest / RunResult
// ----------------------------------------------------------------

/// A request to execute guest code for one slice.  See §23.3.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub machine_id: String,
    /// Budget expression (`None` = unbounded).
    pub budget_kind: BudgetKind,
    /// Numeric budget — interpretation depends on [`BudgetKind`].
    /// Ignored when `budget_kind == BudgetKind::None`.
    pub budget_value: u64,
    /// If `true`, the substrate must run in its most deterministic
    /// mode (no wall-time fallbacks, stable event ordering).
    pub deterministic: bool,
}

impl RunRequest {
    pub fn unbounded(machine_id: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            budget_kind: BudgetKind::None,
            budget_value: 0,
            deterministic: false,
        }
    }

    pub fn with_steps(machine_id: impl Into<String>, steps: u64) -> Self {
        Self {
            machine_id: machine_id.into(),
            budget_kind: BudgetKind::Steps,
            budget_value: steps,
            deterministic: false,
        }
    }

    pub fn deterministic(mut self) -> Self {
        self.deterministic = true;
        self
    }
}

/// The structured result of a `run` or `step` call.  See §23.3.4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub machine_id: String,
    /// CPU id that produced this result.  Always 0 in v1 (§21.5).
    pub cpu_id: u32,
    pub stop_reason: StopReason,
    /// Steps executed during this slice (not cumulative).
    pub steps_executed: u64,
    /// Events processed during this slice — interrupts injected,
    /// timer events handled, device callbacks driven.
    pub events_processed: u64,
    /// Lifecycle state after the slice completed.
    pub new_state: LifecycleState,
    /// Fault report if `stop_reason` is `Faulted`, `GuestShutdown`,
    /// or `GuestReboot`; `None` otherwise.
    pub fault: Option<FaultReport>,
}

// ----------------------------------------------------------------
// AccountingState
// ----------------------------------------------------------------

/// Cumulative execution accounting for one machine instance.
/// See §14.3.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountingState {
    pub steps_executed: u64,
    pub interrupts_delivered: u64,
    pub faults_raised: u64,
    pub elapsed_virtual_ticks: u64,
    /// Stop reason of the most recent terminated `run` call.
    pub last_stop_reason: Option<StopReason>,
}

impl AccountingState {
    pub fn new() -> Self {
        Self::default()
    }
}

// ----------------------------------------------------------------
// ResetPolicy (§21.4 lock-in)
// ----------------------------------------------------------------

/// How a `reset` operation interacts with the boot component.
/// Locked in per §21.4:
///
/// * [`ResetPolicy::ReapplyHandoff`] is the default.  Cheap for
///   interactive reboots; deterministic for replay.
/// * [`ResetPolicy::Rebuild`] re-invokes the boot manager — picks
///   up any changes to external artifacts (iPXE chain targets,
///   disk image modifications).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default,
    serde::Serialize, serde::Deserialize,
)]
pub enum ResetPolicy {
    /// Reapply the stored boot handoff without re-running boot.
    #[default]
    ReapplyHandoff,
    /// Re-invoke the boot manager and take a fresh handoff.
    Rebuild,
}

impl ResetPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ResetPolicy::ReapplyHandoff => "reapply-handoff",
            ResetPolicy::Rebuild => "rebuild",
        }
    }
}

// ----------------------------------------------------------------
// ExecutionConfig
// ----------------------------------------------------------------

/// Configuration attached to an instantiation request that
/// controls execution behaviour across the machine's lifetime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionConfig {
    pub default_budget_kind: BudgetKind,
    pub default_budget_value: u64,
    pub deterministic: bool,
    pub reset_policy: ResetPolicy,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            default_budget_kind: BudgetKind::None,
            default_budget_value: 0,
            deterministic: false,
            reset_policy: ResetPolicy::ReapplyHandoff,
        }
    }
}

// ----------------------------------------------------------------
// MachineInstanceRecord
// ----------------------------------------------------------------

/// Runtime record for one machine instance.  See §23.3.2.
///
/// Owned by the substrate's instance manager (Phase 2).  Mutated
/// as the machine progresses through its lifecycle, accumulates
/// accounting, and raises / clears fault state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineInstanceRecord {
    pub machine_id: String,
    /// Id of the execution backend (e.g. `"v86-core"`).
    pub backend_id: String,
    pub lifecycle_state: LifecycleState,
    /// `true` once a boot handoff has been loaded into runtime state.
    pub boot_loaded: bool,
    /// Most recent fault; cleared on reset.
    pub fault_state: Option<FaultReport>,
    pub accounting_state: AccountingState,
}

impl MachineInstanceRecord {
    /// Build a new record in the [`LifecycleState::Declared`] state.
    pub fn new(
        machine_id: impl Into<String>,
        backend_id: impl Into<String>,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            backend_id: backend_id.into(),
            lifecycle_state: LifecycleState::Declared,
            boot_loaded: false,
            fault_state: None,
            accounting_state: AccountingState::new(),
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- LifecycleState ----

    #[test]
    fn lifecycle_allowed_transitions() {
        use LifecycleState::*;
        assert!(Declared.can_transition_to(Instantiated));
        assert!(Instantiated.can_transition_to(BootReady));
        assert!(BootReady.can_transition_to(Running));
        assert!(Running.can_transition_to(Paused));
        assert!(Paused.can_transition_to(Running));
        assert!(Running.can_transition_to(Halted));
        assert!(Running.can_transition_to(Faulted));
        assert!(Paused.can_transition_to(Resetting));
        assert!(Halted.can_transition_to(Resetting));
        assert!(Resetting.can_transition_to(BootReady));
    }

    #[test]
    fn lifecycle_any_active_to_stopped() {
        use LifecycleState::*;
        for state in [
            Declared,
            Instantiated,
            BootReady,
            Running,
            Paused,
            Halted,
            Resetting,
            Faulted,
        ] {
            assert!(
                state.can_transition_to(Stopped),
                "{state} should be able to transition to Stopped",
            );
        }
    }

    #[test]
    fn lifecycle_stopped_is_terminal() {
        use LifecycleState::*;
        for target in [
            Declared,
            Instantiated,
            BootReady,
            Running,
            Paused,
            Halted,
            Resetting,
            Faulted,
            Stopped,
        ] {
            assert!(
                !Stopped.can_transition_to(target),
                "Stopped should not transition to {target}",
            );
        }
    }

    #[test]
    fn lifecycle_forbidden_transitions() {
        use LifecycleState::*;
        assert!(!Declared.can_transition_to(Running));
        assert!(!BootReady.can_transition_to(Paused));
        assert!(!Faulted.can_transition_to(Resetting));
        assert!(!Running.can_transition_to(BootReady));
        assert!(!Halted.can_transition_to(Running));
    }

    #[test]
    fn lifecycle_as_str_stable() {
        assert_eq!(LifecycleState::BootReady.as_str(), "boot-ready");
        assert_eq!(LifecycleState::Running.to_string(), "running");
    }

    // ---- BudgetKind ----

    #[test]
    fn budget_kind_labels() {
        assert_eq!(BudgetKind::None.as_str(), "none");
        assert_eq!(BudgetKind::Steps.as_str(), "steps");
        assert_eq!(BudgetKind::VirtualTicks.as_str(), "virtual-ticks");
        assert_eq!(BudgetKind::WallTime.as_str(), "wall-time");
    }

    // ---- StopReason ----

    #[test]
    fn stop_reason_still_running_is_non_terminal() {
        assert!(!StopReason::StillRunning.is_terminal());
    }

    #[test]
    fn stop_reason_all_others_are_terminal() {
        for reason in [
            StopReason::Paused,
            StopReason::Halted,
            StopReason::BudgetExhausted,
            StopReason::WaitingForEvent,
            StopReason::Faulted,
            StopReason::Stopped,
            StopReason::GuestShutdown,
            StopReason::GuestReboot,
        ] {
            assert!(reason.is_terminal(), "{reason} should be terminal");
        }
    }

    // ---- FaultClass ----

    #[test]
    fn fault_class_lifecycle_events_non_fatal() {
        assert!(!FaultClass::GuestShutdown.default_fatality());
        assert!(!FaultClass::GuestReboot.default_fatality());
    }

    #[test]
    fn fault_class_everything_else_fatal() {
        for class in [
            FaultClass::BootHandoffInvalid,
            FaultClass::InvalidMemoryAccess,
            FaultClass::InvalidDeviceAccess,
            FaultClass::UnmappedIo,
            FaultClass::IllegalInstruction,
            FaultClass::DeviceDispatchFailure,
            FaultClass::ExecutionBudgetError,
            FaultClass::SubstrateInternalFailure,
            FaultClass::UnsupportedOperation,
        ] {
            assert!(class.default_fatality(), "{class} should default to fatal");
        }
    }

    // ---- FaultReport ----

    #[test]
    fn fault_report_new_inherits_fatality_from_class() {
        let fr = FaultReport::new(
            FaultClass::InvalidMemoryAccess,
            "m0",
            LifecycleState::Running,
            "bad PA 0xdeadbeef",
        );
        assert!(fr.fatal);
        assert_eq!(fr.cpu_id, 0);
        assert_eq!(fr.location, None);

        let shutdown = FaultReport::new(
            FaultClass::GuestShutdown,
            "m0",
            LifecycleState::Running,
            "ACPI S5",
        );
        assert!(!shutdown.fatal);
    }

    #[test]
    fn fault_report_builder_attaches_context() {
        let fr = FaultReport::new(
            FaultClass::InvalidDeviceAccess,
            "m1",
            LifecycleState::Running,
            "bad NE2K register",
        )
        .with_location("eip=0x00100400")
        .with_related_resource("ne2k-pci-0")
        .with_cpu_id(0);
        assert_eq!(fr.location.as_deref(), Some("eip=0x00100400"));
        assert_eq!(fr.related_resource.as_deref(), Some("ne2k-pci-0"));
        assert_eq!(fr.cpu_id, 0);
        assert!(fr.fatal);
    }

    #[test]
    fn fault_report_with_fatal_override() {
        let fr = FaultReport::new(
            FaultClass::GuestReboot,
            "m0",
            LifecycleState::Running,
            "triple fault",
        )
        .with_fatal(true);
        assert!(fr.fatal);
    }

    // ---- RunRequest / RunResult ----

    #[test]
    fn run_request_unbounded_is_budgetless() {
        let req = RunRequest::unbounded("m0");
        assert_eq!(req.budget_kind, BudgetKind::None);
        assert!(!req.deterministic);
    }

    #[test]
    fn run_request_with_steps_builder() {
        let req = RunRequest::with_steps("m0", 1000).deterministic();
        assert_eq!(req.budget_kind, BudgetKind::Steps);
        assert_eq!(req.budget_value, 1000);
        assert!(req.deterministic);
    }

    // ---- ExecutionConfig / ResetPolicy ----

    #[test]
    fn execution_config_default_policy_is_reapply_handoff() {
        let cfg = ExecutionConfig::default();
        assert_eq!(cfg.reset_policy, ResetPolicy::ReapplyHandoff);
        assert_eq!(cfg.default_budget_kind, BudgetKind::None);
        assert!(!cfg.deterministic);
    }

    #[test]
    fn reset_policy_default_matches_q4_lock_in() {
        // §21.4 Q&A decision: default is ReapplyHandoff.
        assert_eq!(ResetPolicy::default(), ResetPolicy::ReapplyHandoff);
    }

    // ---- MachineInstanceRecord ----

    #[test]
    fn machine_instance_record_starts_declared() {
        let m = MachineInstanceRecord::new("m0", "v86-core");
        assert_eq!(m.lifecycle_state, LifecycleState::Declared);
        assert!(!m.boot_loaded);
        assert!(m.fault_state.is_none());
        assert_eq!(m.accounting_state, AccountingState::default());
    }
}
