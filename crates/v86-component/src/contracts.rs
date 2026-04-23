//! X3 — Operational contracts for the WasmMachine core.
//!
//! This module defines the externally visible guarantees of the system.
//! It encodes three distinct layers:
//!
//!   Guarantees — must always hold (invariants from X1/X2)
//!   Policies — configurable behavior within the guarantee envelope
//!   Advice — annotations that guide policy (not universal guarantees)
//!
//! These are typed enums, not prose. If a contract can be expressed
//! as a type, it should be.

// ================================================================
// X3.1 — Operation outcome classification
// ================================================================

/// Terminal outcome class for any operation in the system.
///
/// Every operation path must land in exactly one of these.
/// No semantic collapse: trust/routing/timeout/execution are distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationOutcome {
    // -- Terminal success --
    /// Operation completed successfully.
    Completed,

    // -- Terminal rejection (pre-execution) --
    /// Rejected by admission control (capacity/queue/budget).
    RejectedAdmission,
    /// Rejected by trust policy (unauthorized/untrusted/unverified).
    RejectedTrust,
    /// Rejected by routing (no eligible endpoint).
    RejectedRouting,

    // -- Terminal failure (post-admission) --
    /// Timed out after all retry attempts exhausted.
    TimedOut,
    /// Failed terminally (execution error, contract violation, etc.).
    FailedTerminal,

    // -- Cancellation --
    /// Canceled before any side effects occurred.
    Canceled,
    /// Canceled after some side effects — partial state may exist.
    PartiallyApplied,

    // -- Lifecycle --
    /// Quarantined endpoint — operation not attempted.
    Quarantined,
    /// Restored from snapshot — not a new execution.
    Restored,
}

impl OperationOutcome {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::RejectedAdmission => "rejected-admission",
            Self::RejectedTrust => "rejected-trust",
            Self::RejectedRouting => "rejected-routing",
            Self::TimedOut => "timed-out",
            Self::FailedTerminal => "failed-terminal",
            Self::Canceled => "canceled",
            Self::PartiallyApplied => "partially-applied",
            Self::Quarantined => "quarantined",
            Self::Restored => "restored",
        }
    }

    /// Whether this is a terminal state (no further transitions).
    pub fn is_terminal(&self) -> bool {
        // All outcomes in this enum are terminal by design.
        // Transient states (Retrying, Rerouting) are NOT outcomes —
        // they are internal transitions that eventually reach a terminal.
        true
    }

    /// Whether any side effects may have occurred.
    pub fn may_have_effects(&self) -> bool {
        matches!(self, Self::Completed | Self::PartiallyApplied | Self::FailedTerminal)
    }

    /// Whether this outcome represents a rejection before execution.
    pub fn is_pre_execution_rejection(&self) -> bool {
        matches!(self, Self::RejectedAdmission | Self::RejectedTrust | Self::RejectedRouting | Self::Quarantined)
    }
}

/// Transient operation states — these are NOT terminal outcomes.
/// They are intermediate states that always resolve to an OperationOutcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransientState {
    /// Admitted and waiting for dispatch.
    Admitted,
    /// Queued behind other work.
    Queued,
    /// Retrying after a transient failure.
    Retrying,
    /// Being rerouted to an alternate endpoint.
    Rerouting,
    /// Executing on a compute endpoint.
    Executing,
    /// Cancellation requested but not yet confirmed.
    CancelPending,
}

impl TransientState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Admitted => "admitted",
            Self::Queued => "queued",
            Self::Retrying => "retrying",
            Self::Rerouting => "rerouting",
            Self::Executing => "executing",
            Self::CancelPending => "cancel-pending",
        }
    }
}

// ================================================================
// X3.2 — Cancellation contract
// ================================================================

/// When cancellation is requested relative to execution progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CancellationPhase {
    /// Before any invocation or side effect.
    PreEffect,
    /// After admission but before first external effect.
    PreCommit,
    /// After first external effect has occurred.
    PostEffect,
    /// After terminal outcome already reached.
    PostTerminal,
}

/// How cancellation behaves in each phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CancellationMode {
    /// Cancel prevents execution entirely. Outcome: Canceled.
    HardCancel,
    /// Cancel is best-effort. Execution may complete or partially apply.
    /// Outcome: Canceled or PartiallyApplied.
    BestEffort,
    /// Cancel is a no-op. Operation already reached terminal state.
    Noop,
}

impl CancellationMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::HardCancel => "hard-cancel",
            Self::BestEffort => "best-effort",
            Self::Noop => "noop",
        }
    }
}

/// Determine cancellation mode from the phase.
pub fn cancellation_mode_for_phase(phase: CancellationPhase) -> CancellationMode {
    match phase {
        CancellationPhase::PreEffect | CancellationPhase::PreCommit => CancellationMode::HardCancel,
        CancellationPhase::PostEffect => CancellationMode::BestEffort,
        CancellationPhase::PostTerminal => CancellationMode::Noop,
    }
}

/// Record of a cancellation decision.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CancellationRecord {
    pub correlation_id: String,
    pub phase: CancellationPhase,
    pub mode: CancellationMode,
    pub outcome: OperationOutcome,
    pub effects_occurred: bool,
    pub reason: String,
}

// ================================================================
// X3.3 — Execution class (retry doctrine)
// ================================================================

/// Declared execution class that governs retry behavior.
///
/// This is an annotation on the operation, not a system guarantee.
/// The system guarantees it will respect the annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionClass {
    /// Safe to retry automatically. Repeating produces same result.
    Idempotent,
    /// Safe to retry under bounded transient-failure conditions.
    /// Not as strong as idempotent — may have observable effects
    /// but repeated execution is contractually safe.
    RetrySafe,
    /// Must NOT be automatically retried. Repeat may cause
    /// duplicate effects.
    NonIdempotent,
}

impl ExecutionClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idempotent => "idempotent",
            Self::RetrySafe => "retry-safe",
            Self::NonIdempotent => "non-idempotent",
        }
    }

    /// Whether automatic retry is permitted for this class.
    pub fn allows_auto_retry(&self) -> bool {
        matches!(self, Self::Idempotent | Self::RetrySafe)
    }

    /// Whether this class requires explicit opt-in to retry.
    pub fn requires_explicit_retry(&self) -> bool {
        matches!(self, Self::NonIdempotent)
    }
}

/// Retry decision record — why retry was attempted, suppressed, or exhausted.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RetryDecision {
    pub execution_class: ExecutionClass,
    pub auto_retry_allowed: bool,
    pub retry_attempted: bool,
    pub suppressed: bool,
    pub suppression_reason: Option<String>,
    pub attempt_number: u32,
    pub max_attempts: u32,
    pub exhausted: bool,
}

// ================================================================
// X3.4 — Effect class (partial-effect contract)
// ================================================================

/// Declared effect class for side-effecting operations.
///
/// Every operation that may produce external effects must declare
/// which class it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectClass {
    /// No external effects. Pure read/query.
    ReadOnly,
    /// All effects are committed atomically or not at all.
    /// If failure occurs before commit, no partial state is visible.
    AtomicBeforeCommit,
    /// Effects may be partially applied. The system will report
    /// which effects occurred if interrupted.
    MayPartiallyApply,
    /// Effects are committed to an external system (e.g., remote
    /// compute, host filesystem). The system may not be able to
    /// roll them back.
    ExternallyCommitted,
}

impl EffectClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::AtomicBeforeCommit => "atomic-before-commit",
            Self::MayPartiallyApply => "may-partially-apply",
            Self::ExternallyCommitted => "externally-committed",
        }
    }

    /// Whether partial visible state is possible under failure.
    pub fn may_have_partial_effects(&self) -> bool {
        matches!(self, Self::MayPartiallyApply | Self::ExternallyCommitted)
    }

    /// Whether the system can guarantee no visible effects on failure.
    pub fn guarantees_atomicity(&self) -> bool {
        matches!(self, Self::ReadOnly | Self::AtomicBeforeCommit)
    }
}

// ================================================================
// X3.5 — Durability class (restore/replay contract)
// ================================================================

/// How state is handled across snapshot/restore boundaries.
///
/// Operator-visible promise about what survives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DurabilityClass {
    /// State survives restore. Byte-identical or delta-preserved.
    Durable,
    /// State is discarded on restore. Fresh on every boot.
    Ephemeral,
    /// Control-plane configuration re-established from spec.
    /// Not replayed — re-created.
    RehydratableControlPlane,
    /// Data-plane activity (sessions, in-flight requests) is
    /// never replayed or reconstructed as historical execution.
    NonReplayableDataPlane,
}

impl DurabilityClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Durable => "durable",
            Self::Ephemeral => "ephemeral",
            Self::RehydratableControlPlane => "rehydratable-control-plane",
            Self::NonReplayableDataPlane => "non-replayable-data-plane",
        }
    }

    /// Whether this state crosses the restore boundary.
    pub fn survives_restore(&self) -> bool {
        matches!(self, Self::Durable | Self::RehydratableControlPlane)
    }

    /// Whether this state is re-created (not replayed) on restore.
    pub fn is_re_created(&self) -> bool {
        matches!(self, Self::RehydratableControlPlane)
    }
}

// ================================================================
// X3.7 — Routing class (stickiness/failover contract)
// ================================================================

/// How an operation is bound to a specific endpoint across its lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoutingClass {
    /// May be rerouted to any eligible endpoint at any time.
    Dynamic,
    /// Prefers the initially selected endpoint but will reroute
    /// if the endpoint becomes unavailable.
    StickyPreferred,
    /// Must remain on the selected endpoint. Fails rather than
    /// rerouting after commitment boundary.
    StickyRequired,
}

impl RoutingClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Dynamic => "dynamic",
            Self::StickyPreferred => "sticky-preferred",
            Self::StickyRequired => "sticky-required",
        }
    }

    /// Whether rerouting is permitted at all.
    pub fn allows_reroute(&self) -> bool {
        !matches!(self, Self::StickyRequired)
    }

    /// Whether the system should try to stay on the same endpoint.
    pub fn prefers_stickiness(&self) -> bool {
        matches!(self, Self::StickyPreferred | Self::StickyRequired)
    }
}

/// Failover decision under each routing class.
pub fn failover_allowed(
    routing: RoutingClass,
    effects_committed: bool,
) -> bool {
    match routing {
        RoutingClass::Dynamic => true,
        RoutingClass::StickyPreferred => true,
        RoutingClass::StickyRequired => {
            // Only reroute if no effects have been committed
            !effects_committed
        }
    }
}

// ================================================================
// X3.6 — Fairness scope
// ================================================================

/// The declared scope of scheduling fairness.
///
/// This exists to prevent overclaiming. The system must not
/// accidentally promise per-request fairness when it only
/// provides per-service share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FairnessScope {
    /// Fair share across logical services. Individual requests
    /// within a service are not guaranteed equal treatment.
    PerService,
    /// Fair share across tenants/principals (future).
    PerTenant,
    /// No fairness guarantee. Best-effort scheduling only.
    BestEffort,
}

impl FairnessScope {
    pub fn name(&self) -> &'static str {
        match self {
            Self::PerService => "per-service",
            Self::PerTenant => "per-tenant",
            Self::BestEffort => "best-effort",
        }
    }

    /// What the system does NOT promise at this scope.
    pub fn does_not_guarantee(&self) -> &'static str {
        match self {
            Self::PerService => "per-request fairness within a service",
            Self::PerTenant => "per-request fairness within a tenant",
            Self::BestEffort => "any fairness guarantee",
        }
    }
}

// ================================================================
// Commitment boundary (canonical truth source)
// ================================================================

/// Canonical state of an operation's commitment boundary.
///
/// This is the single source of truth that failover, cancellation,
/// retry suppression, and restore all depend on.
///
/// If multiple subsystems need to know whether effects have been
/// committed, they query this — not independent booleans.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CommitmentState {
    /// Whether any external effects have been emitted.
    pub effects_emitted: bool,
    /// The effect class declared for this operation.
    pub effect_class: EffectClass,
    /// The execution class declared for this operation.
    pub execution_class: ExecutionClass,
    /// The routing class declared for this operation.
    pub routing_class: RoutingClass,
    /// The durability class for the primary state surface.
    pub durability_class: DurabilityClass,
}

impl CommitmentState {
    pub fn new(
        effect_class: EffectClass,
        execution_class: ExecutionClass,
        routing_class: RoutingClass,
        durability_class: DurabilityClass,
    ) -> Self {
        Self {
            effects_emitted: false,
            effect_class,
            execution_class,
            routing_class,
            durability_class,
        }
    }

    /// Mark that external effects have occurred.
    pub fn mark_effects_emitted(&mut self) {
        self.effects_emitted = true;
    }

    /// Whether the operation has crossed its commitment boundary.
    pub fn has_crossed_commitment_boundary(&self) -> bool {
        self.effects_emitted
    }

    /// Whether failover is allowed given current commitment state.
    pub fn allows_failover(&self) -> bool {
        failover_allowed(self.routing_class, self.effects_emitted)
    }

    /// The cancellation mode given current state.
    pub fn cancellation_mode(&self) -> CancellationMode {
        if self.effects_emitted {
            CancellationMode::BestEffort
        } else {
            CancellationMode::HardCancel
        }
    }

    /// Whether automatic retry is allowed.
    pub fn allows_auto_retry(&self) -> bool {
        self.execution_class.allows_auto_retry()
    }

    /// The operation outcome for a cancellation at this point.
    pub fn cancel_outcome(&self) -> OperationOutcome {
        if self.effects_emitted {
            OperationOutcome::PartiallyApplied
        } else {
            OperationOutcome::Canceled
        }
    }

    pub fn explain(&self) -> String {
        format!(
            "commitment: effects={}, effect={}, exec={}, routing={}, durability={}",
            self.effects_emitted,
            self.effect_class.name(),
            self.execution_class.name(),
            self.routing_class.name(),
            self.durability_class.name(),
        )
    }
}

// ================================================================
// Mapping from existing types to contract classes
// ================================================================

use crate::invoke::InvocationStatus;
use crate::scheduling::AdmissionOutcome;

/// Map an admission outcome to an operation outcome.
pub fn admission_to_outcome(outcome: AdmissionOutcome) -> Option<OperationOutcome> {
    match outcome {
        AdmissionOutcome::Admitted | AdmissionOutcome::Queued => None, // Not terminal yet
        AdmissionOutcome::RejectedEndpointCapacity
        | AdmissionOutcome::RejectedPoolCapacity
        | AdmissionOutcome::RejectedGlobalCapacity
        | AdmissionOutcome::RejectedQueueFull
        | AdmissionOutcome::RejectedBudget => Some(OperationOutcome::RejectedAdmission),
        AdmissionOutcome::ExpiredInQueue => Some(OperationOutcome::TimedOut),
    }
}

/// Map an invocation status to an operation outcome.
pub fn invocation_to_outcome(status: InvocationStatus) -> OperationOutcome {
    match status {
        InvocationStatus::Success => OperationOutcome::Completed,
        InvocationStatus::Timeout => OperationOutcome::TimedOut,
        InvocationStatus::Unreachable | InvocationStatus::TransportError =>
            OperationOutcome::FailedTerminal,
        InvocationStatus::ExecutionError | InvocationStatus::ContractViolation =>
            OperationOutcome::FailedTerminal,
        InvocationStatus::Unauthorized | InvocationStatus::Untrusted
        | InvocationStatus::VerificationFailed => OperationOutcome::RejectedTrust,
    }
}

/// Map a routing failure to an operation outcome.
pub fn routing_failure_to_outcome(selected: bool) -> Option<OperationOutcome> {
    if selected { None } else { Some(OperationOutcome::RejectedRouting) }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // -- X3.1: Outcome classification --

    #[test]
    fn all_outcomes_are_terminal() {
        let outcomes = [
            OperationOutcome::Completed,
            OperationOutcome::RejectedAdmission,
            OperationOutcome::RejectedTrust,
            OperationOutcome::RejectedRouting,
            OperationOutcome::TimedOut,
            OperationOutcome::FailedTerminal,
            OperationOutcome::Canceled,
            OperationOutcome::PartiallyApplied,
            OperationOutcome::Quarantined,
            OperationOutcome::Restored,
        ];
        for o in &outcomes {
            assert!(o.is_terminal(), "{} should be terminal", o.name());
        }
    }

    #[test]
    fn pre_execution_rejections_have_no_effects() {
        let rejections = [
            OperationOutcome::RejectedAdmission,
            OperationOutcome::RejectedTrust,
            OperationOutcome::RejectedRouting,
            OperationOutcome::Quarantined,
        ];
        for r in &rejections {
            assert!(r.is_pre_execution_rejection());
            assert!(!r.may_have_effects());
        }
    }

    #[test]
    fn post_execution_outcomes_may_have_effects() {
        assert!(OperationOutcome::Completed.may_have_effects());
        assert!(OperationOutcome::PartiallyApplied.may_have_effects());
        assert!(OperationOutcome::FailedTerminal.may_have_effects());
    }

    #[test]
    fn canceled_has_no_effects() {
        assert!(!OperationOutcome::Canceled.may_have_effects());
    }

    #[test]
    fn admission_maps_to_outcome() {
        assert_eq!(admission_to_outcome(AdmissionOutcome::Admitted), None);
        assert_eq!(admission_to_outcome(AdmissionOutcome::Queued), None);
        assert_eq!(
            admission_to_outcome(AdmissionOutcome::RejectedPoolCapacity),
            Some(OperationOutcome::RejectedAdmission),
        );
        assert_eq!(
            admission_to_outcome(AdmissionOutcome::ExpiredInQueue),
            Some(OperationOutcome::TimedOut),
        );
    }

    #[test]
    fn invocation_maps_to_outcome_without_collapse() {
        assert_eq!(invocation_to_outcome(InvocationStatus::Success), OperationOutcome::Completed);
        assert_eq!(invocation_to_outcome(InvocationStatus::Timeout), OperationOutcome::TimedOut);
        assert_eq!(invocation_to_outcome(InvocationStatus::Unreachable), OperationOutcome::FailedTerminal);
        assert_eq!(invocation_to_outcome(InvocationStatus::ExecutionError), OperationOutcome::FailedTerminal);
        assert_eq!(invocation_to_outcome(InvocationStatus::Unauthorized), OperationOutcome::RejectedTrust);
        assert_eq!(invocation_to_outcome(InvocationStatus::Untrusted), OperationOutcome::RejectedTrust);
        assert_eq!(invocation_to_outcome(InvocationStatus::VerificationFailed), OperationOutcome::RejectedTrust);
    }

    #[test]
    fn trust_rejections_distinct_from_other_failures() {
        let trust = invocation_to_outcome(InvocationStatus::Unauthorized);
        let timeout = invocation_to_outcome(InvocationStatus::Timeout);
        let exec = invocation_to_outcome(InvocationStatus::ExecutionError);

        assert_ne!(trust, timeout);
        assert_ne!(trust, exec);
        assert_ne!(timeout, exec);
    }

    #[test]
    fn routing_failure_maps() {
        assert_eq!(routing_failure_to_outcome(true), None);
        assert_eq!(routing_failure_to_outcome(false), Some(OperationOutcome::RejectedRouting));
    }

    // -- X3.2: Cancellation --

    #[test]
    fn cancellation_phase_determines_mode() {
        assert_eq!(
            cancellation_mode_for_phase(CancellationPhase::PreEffect),
            CancellationMode::HardCancel,
        );
        assert_eq!(
            cancellation_mode_for_phase(CancellationPhase::PreCommit),
            CancellationMode::HardCancel,
        );
        assert_eq!(
            cancellation_mode_for_phase(CancellationPhase::PostEffect),
            CancellationMode::BestEffort,
        );
        assert_eq!(
            cancellation_mode_for_phase(CancellationPhase::PostTerminal),
            CancellationMode::Noop,
        );
    }

    #[test]
    fn hard_cancel_yields_canceled_outcome() {
        let record = CancellationRecord {
            correlation_id: "cor-001".into(),
            phase: CancellationPhase::PreEffect,
            mode: CancellationMode::HardCancel,
            outcome: OperationOutcome::Canceled,
            effects_occurred: false,
            reason: "operator request".into(),
        };
        assert_eq!(record.outcome, OperationOutcome::Canceled);
        assert!(!record.effects_occurred);
    }

    #[test]
    fn best_effort_cancel_may_yield_partial() {
        let record = CancellationRecord {
            correlation_id: "cor-002".into(),
            phase: CancellationPhase::PostEffect,
            mode: CancellationMode::BestEffort,
            outcome: OperationOutcome::PartiallyApplied,
            effects_occurred: true,
            reason: "timeout approaching".into(),
        };
        assert_eq!(record.outcome, OperationOutcome::PartiallyApplied);
        assert!(record.effects_occurred);
    }

    #[test]
    fn post_terminal_cancel_is_noop() {
        let mode = cancellation_mode_for_phase(CancellationPhase::PostTerminal);
        assert_eq!(mode, CancellationMode::Noop);
    }

    // -- X3.3: Execution class --

    #[test]
    fn execution_class_retry_rules() {
        assert!(ExecutionClass::Idempotent.allows_auto_retry());
        assert!(!ExecutionClass::Idempotent.requires_explicit_retry());

        assert!(ExecutionClass::RetrySafe.allows_auto_retry());
        assert!(!ExecutionClass::RetrySafe.requires_explicit_retry());

        assert!(!ExecutionClass::NonIdempotent.allows_auto_retry());
        assert!(ExecutionClass::NonIdempotent.requires_explicit_retry());
    }

    #[test]
    fn retry_decision_records_suppression() {
        let decision = RetryDecision {
            execution_class: ExecutionClass::NonIdempotent,
            auto_retry_allowed: false,
            retry_attempted: false,
            suppressed: true,
            suppression_reason: Some("non-idempotent operation".into()),
            attempt_number: 1,
            max_attempts: 3,
            exhausted: false,
        };
        assert!(decision.suppressed);
        assert!(!decision.retry_attempted);
    }

    // -- X3.4: Effect class --

    #[test]
    fn effect_class_atomicity_guarantees() {
        assert!(EffectClass::ReadOnly.guarantees_atomicity());
        assert!(!EffectClass::ReadOnly.may_have_partial_effects());

        assert!(EffectClass::AtomicBeforeCommit.guarantees_atomicity());
        assert!(!EffectClass::AtomicBeforeCommit.may_have_partial_effects());

        assert!(!EffectClass::MayPartiallyApply.guarantees_atomicity());
        assert!(EffectClass::MayPartiallyApply.may_have_partial_effects());

        assert!(!EffectClass::ExternallyCommitted.guarantees_atomicity());
        assert!(EffectClass::ExternallyCommitted.may_have_partial_effects());
    }

    // -- X3.5: Durability --

    #[test]
    fn durability_restore_behavior() {
        assert!(DurabilityClass::Durable.survives_restore());
        assert!(!DurabilityClass::Durable.is_re_created());

        assert!(!DurabilityClass::Ephemeral.survives_restore());

        assert!(DurabilityClass::RehydratableControlPlane.survives_restore());
        assert!(DurabilityClass::RehydratableControlPlane.is_re_created());

        assert!(!DurabilityClass::NonReplayableDataPlane.survives_restore());
    }

    #[test]
    fn durability_maps_to_existing_semantics() {
        // Verify alignment with F1/I1 restore behavior
        // Persistent FS overlay → Durable
        assert!(DurabilityClass::Durable.survives_restore());
        // Ephemeral FS overlay → Ephemeral
        assert!(!DurabilityClass::Ephemeral.survives_restore());
        // IPC control socket (ReEstablish) → RehydratableControlPlane
        assert!(DurabilityClass::RehydratableControlPlane.survives_restore());
        assert!(DurabilityClass::RehydratableControlPlane.is_re_created());
        // IPC session data → NonReplayableDataPlane
        assert!(!DurabilityClass::NonReplayableDataPlane.survives_restore());
    }

    // -- X3.7: Routing --

    #[test]
    fn routing_class_reroute_rules() {
        assert!(RoutingClass::Dynamic.allows_reroute());
        assert!(!RoutingClass::Dynamic.prefers_stickiness());

        assert!(RoutingClass::StickyPreferred.allows_reroute());
        assert!(RoutingClass::StickyPreferred.prefers_stickiness());

        assert!(!RoutingClass::StickyRequired.allows_reroute());
        assert!(RoutingClass::StickyRequired.prefers_stickiness());
    }

    #[test]
    fn failover_respects_routing_class_and_commitment() {
        // Dynamic: always reroute
        assert!(failover_allowed(RoutingClass::Dynamic, false));
        assert!(failover_allowed(RoutingClass::Dynamic, true));

        // StickyPreferred: reroute even with effects
        assert!(failover_allowed(RoutingClass::StickyPreferred, false));
        assert!(failover_allowed(RoutingClass::StickyPreferred, true));

        // StickyRequired: only reroute if no effects committed
        assert!(failover_allowed(RoutingClass::StickyRequired, false));
        assert!(!failover_allowed(RoutingClass::StickyRequired, true));
    }

    // -- X3.6: Fairness --

    #[test]
    fn fairness_scope_anti_overclaim() {
        let scope = FairnessScope::PerService;
        assert_eq!(scope.does_not_guarantee(), "per-request fairness within a service");

        let scope = FairnessScope::BestEffort;
        assert_eq!(scope.does_not_guarantee(), "any fairness guarantee");
    }

    // -- Cross-proof: G1 no overclaiming --

    #[test]
    fn transient_states_are_not_outcomes() {
        // TransientState and OperationOutcome are separate types.
        // This test verifies the vocabulary distinction is enforced by the type system.
        let _transient: TransientState = TransientState::Retrying;
        let _terminal: OperationOutcome = OperationOutcome::Completed;
        // They cannot be compared — different types.
        // This is a compile-time guarantee, not a runtime check.
    }

    // -- Cross-proof: G2 guarantee/policy separation --

    #[test]
    fn execution_class_is_advice_not_guarantee() {
        // ExecutionClass is an annotation (advice layer).
        // The system guarantees it will RESPECT the annotation,
        // but the annotation itself is declared by the caller.
        let cls = ExecutionClass::NonIdempotent;
        assert!(cls.requires_explicit_retry());
        // The system does not verify idempotency — it trusts the declaration
        // and enforces the consequence.
    }

    // -- Cross-proof: G3 explicit side-effect status --

    #[test]
    fn every_outcome_has_defined_effect_status() {
        let outcomes = [
            OperationOutcome::Completed,
            OperationOutcome::RejectedAdmission,
            OperationOutcome::RejectedTrust,
            OperationOutcome::RejectedRouting,
            OperationOutcome::TimedOut,
            OperationOutcome::FailedTerminal,
            OperationOutcome::Canceled,
            OperationOutcome::PartiallyApplied,
            OperationOutcome::Quarantined,
            OperationOutcome::Restored,
        ];
        // Every outcome can answer "may_have_effects" without panic
        for o in &outcomes {
            let _ = o.may_have_effects();
            let _ = o.is_pre_execution_rejection();
        }
    }

    // ================================================================
    // Exhaustive coverage: every internal variant maps to a contract
    // ================================================================
    //
    // These tests ensure that if a new variant is added to an internal
    // enum, the Rust compiler forces a contract-mapping update.
    // The mapping functions use explicit match arms (no wildcards),
    // so adding a variant will cause a compile error.
    //
    // These tests verify the SEMANTIC coverage is also complete.

    #[test]
    fn every_admission_outcome_maps_to_contract() {
        let all_admissions = [
            AdmissionOutcome::Admitted,
            AdmissionOutcome::Queued,
            AdmissionOutcome::RejectedEndpointCapacity,
            AdmissionOutcome::RejectedPoolCapacity,
            AdmissionOutcome::RejectedGlobalCapacity,
            AdmissionOutcome::RejectedQueueFull,
            AdmissionOutcome::RejectedBudget,
            AdmissionOutcome::ExpiredInQueue,
        ];
        for a in &all_admissions {
            // Must not panic — every variant is handled
            let _ = admission_to_outcome(*a);
        }
        // Non-terminal (Admitted, Queued) map to None
        assert!(admission_to_outcome(AdmissionOutcome::Admitted).is_none());
        assert!(admission_to_outcome(AdmissionOutcome::Queued).is_none());
        // All rejections map to Some
        assert!(admission_to_outcome(AdmissionOutcome::RejectedEndpointCapacity).is_some());
        assert!(admission_to_outcome(AdmissionOutcome::RejectedPoolCapacity).is_some());
        assert!(admission_to_outcome(AdmissionOutcome::RejectedGlobalCapacity).is_some());
        assert!(admission_to_outcome(AdmissionOutcome::RejectedQueueFull).is_some());
        assert!(admission_to_outcome(AdmissionOutcome::RejectedBudget).is_some());
        assert!(admission_to_outcome(AdmissionOutcome::ExpiredInQueue).is_some());
    }

    #[test]
    fn every_invocation_status_maps_to_contract() {
        let all_statuses = [
            InvocationStatus::Success,
            InvocationStatus::Unreachable,
            InvocationStatus::Timeout,
            InvocationStatus::ExecutionError,
            InvocationStatus::ContractViolation,
            InvocationStatus::TransportError,
            InvocationStatus::Unauthorized,
            InvocationStatus::Untrusted,
            InvocationStatus::VerificationFailed,
        ];
        for s in &all_statuses {
            // Must not panic — every variant is handled
            let outcome = invocation_to_outcome(*s);
            // Every status produces a defined outcome
            assert!(outcome.is_terminal());
        }
    }

    #[test]
    fn no_two_failure_classes_collapse_in_contract() {
        // Trust failures → RejectedTrust
        let trust_outcomes: std::collections::HashSet<_> = [
            InvocationStatus::Unauthorized,
            InvocationStatus::Untrusted,
            InvocationStatus::VerificationFailed,
        ].iter().map(|s| invocation_to_outcome(*s)).collect();
        assert_eq!(trust_outcomes.len(), 1); // All map to RejectedTrust
        assert!(trust_outcomes.contains(&OperationOutcome::RejectedTrust));

        // Transport failures → FailedTerminal
        let transport_outcomes: std::collections::HashSet<_> = [
            InvocationStatus::Unreachable,
            InvocationStatus::TransportError,
        ].iter().map(|s| invocation_to_outcome(*s)).collect();
        assert_eq!(transport_outcomes.len(), 1);
        assert!(transport_outcomes.contains(&OperationOutcome::FailedTerminal));

        // Trust and transport are DIFFERENT contract classes
        assert_ne!(
            invocation_to_outcome(InvocationStatus::Unauthorized),
            invocation_to_outcome(InvocationStatus::Unreachable),
        );

        // Timeout is its own class
        assert_ne!(
            invocation_to_outcome(InvocationStatus::Timeout),
            invocation_to_outcome(InvocationStatus::Unreachable),
        );
        assert_ne!(
            invocation_to_outcome(InvocationStatus::Timeout),
            invocation_to_outcome(InvocationStatus::Unauthorized),
        );
    }

    // ================================================================
    // Round-trip: internal → contract → operator surface
    // ================================================================

    #[test]
    fn outcome_names_are_unique() {
        let outcomes = [
            OperationOutcome::Completed,
            OperationOutcome::RejectedAdmission,
            OperationOutcome::RejectedTrust,
            OperationOutcome::RejectedRouting,
            OperationOutcome::TimedOut,
            OperationOutcome::FailedTerminal,
            OperationOutcome::Canceled,
            OperationOutcome::PartiallyApplied,
            OperationOutcome::Quarantined,
            OperationOutcome::Restored,
        ];
        let names: std::collections::HashSet<&str> =
            outcomes.iter().map(|o| o.name()).collect();
        assert_eq!(names.len(), outcomes.len(), "duplicate outcome names");
    }

    #[test]
    fn contract_names_are_non_empty_and_kebab() {
        // Every contract enum's name() must be non-empty, lowercase, kebab-case
        let names: Vec<&str> = vec![
            OperationOutcome::Completed.name(),
            OperationOutcome::RejectedTrust.name(),
            TransientState::Retrying.name(),
            CancellationMode::HardCancel.name(),
            ExecutionClass::Idempotent.name(),
            EffectClass::ReadOnly.name(),
            DurabilityClass::Durable.name(),
            RoutingClass::Dynamic.name(),
            FairnessScope::PerService.name(),
        ];
        for name in names {
            assert!(!name.is_empty());
            assert_eq!(name, name.to_lowercase(), "not lowercase: {}", name);
            assert!(!name.contains(' '), "contains space: {}", name);
        }
    }

    #[test]
    fn round_trip_admission_rejection_to_operator_name() {
        // Internal: RejectedPoolCapacity
        // Contract: RejectedAdmission
        // Operator name: "rejected-admission"
        let internal = AdmissionOutcome::RejectedPoolCapacity;
        let contract = admission_to_outcome(internal).unwrap();
        let operator_name = contract.name();
        assert_eq!(operator_name, "rejected-admission");
    }

    #[test]
    fn round_trip_trust_failure_to_operator_name() {
        let internal = InvocationStatus::Untrusted;
        let contract = invocation_to_outcome(internal);
        let operator_name = contract.name();
        assert_eq!(operator_name, "rejected-trust");
        // Verify distinction preserved
        assert_ne!(operator_name, "failed-terminal");
        assert_ne!(operator_name, "timed-out");
    }

    #[test]
    fn round_trip_timeout_to_operator_name() {
        let internal = InvocationStatus::Timeout;
        let contract = invocation_to_outcome(internal);
        assert_eq!(contract.name(), "timed-out");
    }

    // ================================================================
    // Commitment boundary tests
    // ================================================================

    #[test]
    fn commitment_state_before_effects() {
        let state = CommitmentState::new(
            EffectClass::MayPartiallyApply,
            ExecutionClass::Idempotent,
            RoutingClass::StickyRequired,
            DurabilityClass::Durable,
        );
        assert!(!state.has_crossed_commitment_boundary());
        assert!(state.allows_failover());
        assert_eq!(state.cancellation_mode(), CancellationMode::HardCancel);
        assert_eq!(state.cancel_outcome(), OperationOutcome::Canceled);
        assert!(state.allows_auto_retry());
    }

    #[test]
    fn commitment_state_after_effects() {
        let mut state = CommitmentState::new(
            EffectClass::MayPartiallyApply,
            ExecutionClass::Idempotent,
            RoutingClass::StickyRequired,
            DurabilityClass::Durable,
        );
        state.mark_effects_emitted();

        assert!(state.has_crossed_commitment_boundary());
        assert!(!state.allows_failover()); // StickyRequired + effects = no failover
        assert_eq!(state.cancellation_mode(), CancellationMode::BestEffort);
        assert_eq!(state.cancel_outcome(), OperationOutcome::PartiallyApplied);
    }

    #[test]
    fn commitment_state_dynamic_routing_allows_failover_after_effects() {
        let mut state = CommitmentState::new(
            EffectClass::MayPartiallyApply,
            ExecutionClass::Idempotent,
            RoutingClass::Dynamic,
            DurabilityClass::Durable,
        );
        state.mark_effects_emitted();

        // Dynamic allows failover even after effects
        assert!(state.allows_failover());
    }

    #[test]
    fn commitment_state_non_idempotent_suppresses_retry() {
        let state = CommitmentState::new(
            EffectClass::ExternallyCommitted,
            ExecutionClass::NonIdempotent,
            RoutingClass::Dynamic,
            DurabilityClass::Ephemeral,
        );
        assert!(!state.allows_auto_retry());
    }

    #[test]
    fn commitment_state_explain_readable() {
        let state = CommitmentState::new(
            EffectClass::AtomicBeforeCommit,
            ExecutionClass::RetrySafe,
            RoutingClass::StickyPreferred,
            DurabilityClass::RehydratableControlPlane,
        );
        let explain = state.explain();
        assert!(explain.contains("effects=false"));
        assert!(explain.contains("atomic-before-commit"));
        assert!(explain.contains("retry-safe"));
        assert!(explain.contains("sticky-preferred"));
        assert!(explain.contains("rehydratable-control-plane"));
    }

    // ================================================================
    // Subsystem alignment verification
    // ================================================================

    #[test]
    fn failover_cancellation_retry_agree_on_commitment() {
        // The key invariant: all three systems use the same commitment
        // state to make decisions, so they cannot disagree.
        let mut state = CommitmentState::new(
            EffectClass::MayPartiallyApply,
            ExecutionClass::RetrySafe,
            RoutingClass::StickyRequired,
            DurabilityClass::Durable,
        );

        // Before effects: all three are permissive
        assert!(state.allows_failover());
        assert_eq!(state.cancellation_mode(), CancellationMode::HardCancel);
        assert!(state.allows_auto_retry());

        // After effects: failover blocked, cancel becomes best-effort
        state.mark_effects_emitted();
        assert!(!state.allows_failover());
        assert_eq!(state.cancellation_mode(), CancellationMode::BestEffort);
        // Retry still allowed (RetrySafe class)
        assert!(state.allows_auto_retry());
    }
}
