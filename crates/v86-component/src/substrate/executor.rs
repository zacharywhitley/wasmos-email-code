//! Execution controller — Phase 3 of the Execution Substrate
//! Interface.
//!
//! [`ExecutionController`] composes a [`super::instance::InstanceManager`]
//! with a per-machine backend registry and exposes the canonical
//! execution surface from §8 and §23.2.2:
//!
//!   * [`ExecutionController::run`] / [`ExecutionController::step`]
//!   * [`ExecutionController::pause`] / [`ExecutionController::resume`]
//!   * [`ExecutionController::reset`] / [`ExecutionController::stop`]
//!   * [`ExecutionController::query_state`]
//!
//! Plus the instance-manager passthroughs
//! ([`ExecutionController::instantiate`] and
//! [`ExecutionController::load_handoff`]) so callers only need to
//! hold the controller.
//!
//! ## Lifecycle contract
//!
//! `run` / `step` are valid when the machine is in `BootReady`,
//! `Paused`, or already `Running`.  The controller:
//!
//!   1. enters `Running` (from `BootReady` / `Paused`);
//!   2. dispatches to the registered [`super::backend::ExecutionBackend`];
//!   3. translates the backend's [`super::backend::BackendOutcome`]
//!      into a [`super::types::RunResult`];
//!   4. updates accounting, applies any fault, and transitions the
//!      lifecycle state for terminal outcomes
//!      (`GuestShutdown`/`GuestReboot` → `Halted`, `Faulted` →
//!      `Faulted`).
//!
//! Non-terminal outcomes (`BudgetExhausted`, `WaitingForEvent`,
//! `Halted`) leave the record in `Running` so the caller can loop.
//!
//! ## What Phase 3 does *not* do
//!
//! * Actual guest execution — Phase 4 wires up `V86CoreBackend`.
//! * Interrupt injection — Phase 4.
//! * MMIO/PIO dispatch — Phase 4.
//! * Accounting exposure to WIT / external callers — Phase 5.

use std::collections::HashMap;

use super::backend::{BackendOutcome, BackendStopReason, ExecutionBackend};
use super::instance::{
    InstanceManager, MachineInstantiationRequest, SubstrateError,
};
use super::types::{
    FaultClass, FaultReport, LifecycleState, MachineInstanceRecord, RunRequest,
    RunResult, StopReason,
};

// ----------------------------------------------------------------
// ExecutionController
// ----------------------------------------------------------------

/// The execution control surface.  Owns an [`InstanceManager`] and
/// a map of registered backends keyed by `machine_id`.
pub struct ExecutionController {
    instances: InstanceManager,
    backends: HashMap<String, Box<dyn ExecutionBackend>>,
}

impl Default for ExecutionController {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutionController {
    pub fn new() -> Self {
        Self {
            instances: InstanceManager::new(),
            backends: HashMap::new(),
        }
    }

    /// Shared read-only access to the underlying instance manager
    /// (for diagnostics, listing, introspection).
    pub fn manager(&self) -> &InstanceManager {
        &self.instances
    }

    // ---- Phase 2 passthroughs ------------------------------------

    pub fn instantiate(
        &mut self,
        req: MachineInstantiationRequest,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        self.instances.instantiate(req)
    }

    pub fn load_handoff(
        &mut self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        self.instances.load_handoff(machine_id)
    }

    // ---- backend registry ----------------------------------------

    /// Register the execution backend that will drive guest
    /// execution for `machine_id`.  Must be called after
    /// `load_handoff` and before the first `run` / `step`.
    pub fn register_backend(
        &mut self,
        machine_id: &str,
        backend: Box<dyn ExecutionBackend>,
    ) -> Result<(), SubstrateError> {
        if self.instances.get(machine_id).is_none() {
            return Err(SubstrateError::NotFound {
                machine_id: machine_id.into(),
            });
        }
        self.backends.insert(machine_id.to_string(), backend);
        Ok(())
    }

    pub fn has_backend(&self, machine_id: &str) -> bool {
        self.backends.contains_key(machine_id)
    }

    // ---- execution control ---------------------------------------

    /// Run the guest up to the budget carried by `req`.  Returns
    /// the structured [`RunResult`] plus the updated lifecycle state.
    pub fn run(
        &mut self,
        req: RunRequest,
    ) -> Result<RunResult, SubstrateError> {
        let machine_id = req.machine_id.clone();
        self.enter_running(&machine_id)?;
        let backend = self.backend_mut(&machine_id)?;
        let outcome = backend.run(&req);
        self.apply_outcome(&machine_id, outcome)
    }

    /// Execute exactly one atomic step.  Equivalent to `run` with a
    /// single-step budget, but dispatches through the backend's
    /// `step` entry so implementations can use a separate code path
    /// when it matters (e.g. for a JIT that wants to fall back to
    /// the interpreter for single-stepping).
    pub fn step(
        &mut self,
        machine_id: &str,
    ) -> Result<RunResult, SubstrateError> {
        self.enter_running(machine_id)?;
        let backend = self.backend_mut(machine_id)?;
        let outcome = backend.step();
        self.apply_outcome(machine_id, outcome)
    }

    /// Pause a running machine.  Only valid from `Running`.
    pub fn pause(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        let current = self.lifecycle(machine_id)?;
        match current {
            LifecycleState::Running => self
                .instances
                .transition_to(machine_id, LifecycleState::Paused),
            LifecycleState::Paused => Ok(LifecycleState::Paused),
            other => Err(SubstrateError::InvalidState {
                machine_id: machine_id.into(),
                expected: "running",
                actual: other,
            }),
        }
    }

    /// Resume a paused machine.  Only valid from `Paused`.
    pub fn resume(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        let current = self.lifecycle(machine_id)?;
        match current {
            LifecycleState::Paused => self
                .instances
                .transition_to(machine_id, LifecycleState::Running),
            LifecycleState::Running => Ok(LifecycleState::Running),
            other => Err(SubstrateError::InvalidState {
                machine_id: machine_id.into(),
                expected: "paused",
                actual: other,
            }),
        }
    }

    /// Reset a machine back to `BootReady`.  Drives the backend's
    /// `reset` hook and then clears accounting + fault state via
    /// [`InstanceManager::mark_reset`].
    pub fn reset(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        // Backend reset is idempotent and always safe to call first.
        if let Some(b) = self.backends.get_mut(machine_id) {
            b.reset();
        }
        let rec = self.instances.mark_reset(machine_id)?;
        Ok(rec.lifecycle_state)
    }

    /// Stop a machine.  Terminal transition; backend is dropped to
    /// release any resources it was holding.
    pub fn stop(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        let rec = self.instances.mark_stopped(machine_id)?;
        // Drop the backend once we're confident the machine is
        // terminal — no further run / step calls can reach it.
        self.backends.remove(machine_id);
        Ok(rec.lifecycle_state)
    }

    /// Return a snapshot of the machine's current record.
    pub fn query_state(
        &self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        self.instances
            .get(machine_id)
            .cloned()
            .ok_or_else(|| SubstrateError::NotFound {
                machine_id: machine_id.into(),
            })
    }

    // ---- internals -----------------------------------------------

    fn lifecycle(
        &self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        self.instances
            .get(machine_id)
            .map(|r| r.lifecycle_state)
            .ok_or_else(|| SubstrateError::NotFound {
                machine_id: machine_id.into(),
            })
    }

    fn backend_mut(
        &mut self,
        machine_id: &str,
    ) -> Result<&mut Box<dyn ExecutionBackend>, SubstrateError> {
        self.backends.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::InvalidRequest {
                reason: format!("no backend registered for '{machine_id}'"),
            }
        })
    }

    /// Transition into `Running` from `BootReady` / `Paused`, or
    /// accept that the machine is already `Running` (continuation
    /// of a prior yielded run).
    fn enter_running(&mut self, machine_id: &str) -> Result<(), SubstrateError> {
        let current = self.lifecycle(machine_id)?;
        match current {
            LifecycleState::Running => Ok(()),
            LifecycleState::BootReady | LifecycleState::Paused => {
                self.instances
                    .transition_to(machine_id, LifecycleState::Running)?;
                Ok(())
            }
            other => Err(SubstrateError::InvalidState {
                machine_id: machine_id.into(),
                expected: "boot-ready, paused, or running",
                actual: other,
            }),
        }
    }

    /// Translate a [`BackendOutcome`] into a [`RunResult`] and
    /// update the record in place.
    fn apply_outcome(
        &mut self,
        machine_id: &str,
        outcome: BackendOutcome,
    ) -> Result<RunResult, SubstrateError> {
        // Determine target state + externally-visible StopReason.
        let (target_state, stop_reason) = match outcome.reason {
            BackendStopReason::BudgetExhausted => {
                (LifecycleState::Running, StopReason::BudgetExhausted)
            }
            BackendStopReason::WaitingForEvent => {
                (LifecycleState::Running, StopReason::WaitingForEvent)
            }
            BackendStopReason::Halted => {
                (LifecycleState::Running, StopReason::Halted)
            }
            BackendStopReason::GuestShutdown => {
                (LifecycleState::Halted, StopReason::GuestShutdown)
            }
            BackendStopReason::GuestReboot => {
                (LifecycleState::Halted, StopReason::GuestReboot)
            }
            BackendStopReason::Faulted => {
                (LifecycleState::Faulted, StopReason::Faulted)
            }
        };

        // Defend against malformed backends: `Faulted` must carry a
        // report.  If not, synthesize a substrate-internal failure.
        let fault = if outcome.reason == BackendStopReason::Faulted {
            outcome.fault.clone().or_else(|| {
                Some(FaultReport::new(
                    FaultClass::SubstrateInternalFailure,
                    machine_id,
                    LifecycleState::Running,
                    "backend returned Faulted with no fault report",
                ))
            })
        } else {
            None
        };

        let rec = self.instances.record_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound {
                machine_id: machine_id.into(),
            }
        })?;

        // Accounting.
        rec.accounting_state.steps_executed =
            rec.accounting_state.steps_executed.saturating_add(outcome.steps_executed);
        rec.accounting_state.interrupts_delivered = rec
            .accounting_state
            .interrupts_delivered
            .saturating_add(outcome.events_processed);
        rec.accounting_state.last_stop_reason = Some(stop_reason);

        if let Some(f) = fault.as_ref() {
            rec.accounting_state.faults_raised =
                rec.accounting_state.faults_raised.saturating_add(1);
            rec.fault_state = Some(f.clone());
        }

        // Lifecycle transition (only if different from current).
        if rec.lifecycle_state != target_state {
            if !rec.lifecycle_state.can_transition_to(target_state) {
                return Err(SubstrateError::InvalidTransition {
                    machine_id: machine_id.into(),
                    from: rec.lifecycle_state,
                    to: target_state,
                });
            }
            rec.lifecycle_state = target_state;
        }

        Ok(RunResult {
            machine_id: machine_id.into(),
            cpu_id: 0,
            stop_reason,
            steps_executed: outcome.steps_executed,
            events_processed: outcome.events_processed,
            new_state: rec.lifecycle_state,
            fault,
        })
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::boot::types::{BootHandoff, BootMetadata, CpuStartState};
    use crate::profile::types::DeviceClass;
    use crate::substrate::backend::NullBackend;
    use crate::substrate::instance::{AttachedDevice, MachineInstantiationRequest};
    use crate::substrate::resource_map::{
        IoKind, IoRange, IrqBinding, MemoryRegion, ResourceMap,
    };
    use crate::substrate::types::{BudgetKind, ExecutionConfig, FaultClass};

    // ---- scripted backend ----

    /// Test backend that plays back a scripted sequence of
    /// `BackendOutcome`s.  When the script is exhausted it returns
    /// `BudgetExhausted` with zero steps forever.
    struct ScriptedBackend {
        script: VecDeque<BackendOutcome>,
        run_calls: u32,
        step_calls: u32,
        reset_calls: u32,
    }

    impl ScriptedBackend {
        fn with(script: Vec<BackendOutcome>) -> Self {
            Self {
                script: script.into(),
                run_calls: 0,
                step_calls: 0,
                reset_calls: 0,
            }
        }

        fn next_outcome(&mut self) -> BackendOutcome {
            self.script.pop_front().unwrap_or_else(|| {
                BackendOutcome::budget_exhausted(0)
            })
        }
    }

    impl ExecutionBackend for ScriptedBackend {
        fn run(&mut self, _req: &RunRequest) -> BackendOutcome {
            self.run_calls += 1;
            self.next_outcome()
        }
        fn step(&mut self) -> BackendOutcome {
            self.step_calls += 1;
            self.next_outcome()
        }
        fn reset(&mut self) {
            self.reset_calls += 1;
        }
    }

    // ---- fixtures ----

    fn basic_map() -> ResourceMap {
        ResourceMap::new()
            .with_memory_region(MemoryRegion::ram(0, 64 * 1024 * 1024, "main"))
            .with_io_range(IoRange {
                base: 0x0040,
                size: 4,
                kind: IoKind::Pio,
                device_id: "pit".into(),
                label: "PIT".into(),
            })
            .with_irq_binding(IrqBinding {
                irq: 0,
                device_id: "pit".into(),
                level_triggered: false,
                label: "PIT IRQ0".into(),
            })
    }

    fn basic_request(id: &str) -> MachineInstantiationRequest {
        MachineInstantiationRequest {
            machine_id: id.into(),
            profile_id: "linux-direct-v1".into(),
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            boot_handoff: BootHandoff {
                cpu: CpuStartState::Reset,
                memory: vec![],
                metadata: BootMetadata::default(),
                next_stage: None,
            },
            attached_devices: vec![AttachedDevice {
                device_id: "pit".into(),
                device_class: DeviceClass::Timer,
                ready: true,
            }],
            resource_map: basic_map(),
            execution_config: ExecutionConfig::default(),
        }
    }

    /// Build an instantiated + loaded + backend-registered controller
    /// for one machine `m0` with the given backend.
    fn controller_with(backend: Box<dyn ExecutionBackend>) -> ExecutionController {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.load_handoff("m0").unwrap();
        ctrl.register_backend("m0", backend).unwrap();
        ctrl
    }

    // ---- backend registration ----

    #[test]
    fn register_backend_rejects_unknown_machine() {
        let mut ctrl = ExecutionController::new();
        assert!(matches!(
            ctrl.register_backend("nope", Box::new(NullBackend)),
            Err(SubstrateError::NotFound { .. })
        ));
    }

    #[test]
    fn run_without_backend_fails() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.load_handoff("m0").unwrap();
        // No backend registered.
        let err = ctrl.run(RunRequest::unbounded("m0")).unwrap_err();
        assert!(matches!(err, SubstrateError::InvalidRequest { .. }));
    }

    // ---- run outcomes ----

    #[test]
    fn run_waiting_keeps_machine_running() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(result.stop_reason, StopReason::WaitingForEvent);
        assert_eq!(result.new_state, LifecycleState::Running);
        assert!(result.fault.is_none());
    }

    #[test]
    fn run_budget_exhausted_accounts_steps() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::budget_exhausted(1000),
        ])));
        let result = ctrl
            .run(RunRequest::with_steps("m0", 1000))
            .unwrap();
        assert_eq!(result.stop_reason, StopReason::BudgetExhausted);
        assert_eq!(result.steps_executed, 1000);
        assert_eq!(result.new_state, LifecycleState::Running);

        // Accounting should have accumulated.
        let rec = ctrl.query_state("m0").unwrap();
        assert_eq!(rec.accounting_state.steps_executed, 1000);
        assert_eq!(
            rec.accounting_state.last_stop_reason,
            Some(StopReason::BudgetExhausted)
        );
    }

    #[test]
    fn run_halted_keeps_machine_running_for_irq_wait() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::halted(),
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(result.stop_reason, StopReason::Halted);
        // Transient HLT — machine stays Running so the next run
        // call can pick up after an interrupt arrives.
        assert_eq!(result.new_state, LifecycleState::Running);
    }

    #[test]
    fn run_guest_shutdown_transitions_to_halted() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::guest_shutdown(),
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(result.stop_reason, StopReason::GuestShutdown);
        assert_eq!(result.new_state, LifecycleState::Halted);
    }

    #[test]
    fn run_guest_reboot_transitions_to_halted() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::guest_reboot(),
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(result.stop_reason, StopReason::GuestReboot);
        assert_eq!(result.new_state, LifecycleState::Halted);
    }

    #[test]
    fn run_fault_transitions_to_faulted_and_records_report() {
        let fr = FaultReport::new(
            FaultClass::IllegalInstruction,
            "m0",
            LifecycleState::Running,
            "opcode 0xFF",
        );
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::fault(fr.clone()),
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(result.stop_reason, StopReason::Faulted);
        assert_eq!(result.new_state, LifecycleState::Faulted);
        assert_eq!(result.fault.as_ref().unwrap(), &fr);

        let rec = ctrl.query_state("m0").unwrap();
        assert_eq!(rec.fault_state.as_ref(), Some(&fr));
        assert_eq!(rec.accounting_state.faults_raised, 1);
    }

    #[test]
    fn run_fault_without_report_synthesizes_substrate_failure() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            // Malformed outcome: Faulted with no fault report.
            BackendOutcome {
                steps_executed: 0,
                events_processed: 0,
                reason: BackendStopReason::Faulted,
                fault: None,
            },
        ])));
        let result = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let fault = result.fault.expect("synthesized fault present");
        assert_eq!(fault.fault_class, FaultClass::SubstrateInternalFailure);
    }

    // ---- run continuation ----

    #[test]
    fn run_can_be_called_repeatedly_from_running_state() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
            BackendOutcome::budget_exhausted(42),
            BackendOutcome::halted(),
        ])));
        let r1 = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(r1.stop_reason, StopReason::WaitingForEvent);
        let r2 = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(r2.stop_reason, StopReason::BudgetExhausted);
        let r3 = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(r3.stop_reason, StopReason::Halted);

        let rec = ctrl.query_state("m0").unwrap();
        assert_eq!(rec.accounting_state.steps_executed, 42);
    }

    #[test]
    fn run_from_halted_lifecycle_fails() {
        // Force record into terminal Halted state after a shutdown.
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::guest_shutdown(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(
            ctrl.query_state("m0").unwrap().lifecycle_state,
            LifecycleState::Halted
        );
        let err = ctrl.run(RunRequest::unbounded("m0")).unwrap_err();
        assert!(matches!(err, SubstrateError::InvalidState { .. }));
    }

    // ---- step ----

    #[test]
    fn step_dispatches_to_backend_step() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::budget_exhausted(1),
        ])));
        let r = ctrl.step("m0").unwrap();
        assert_eq!(r.stop_reason, StopReason::BudgetExhausted);
        assert_eq!(r.steps_executed, 1);
    }

    // ---- pause / resume ----

    #[test]
    fn pause_from_running_transitions_to_paused() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap(); // enter Running
        let state = ctrl.pause("m0").unwrap();
        assert_eq!(state, LifecycleState::Paused);
    }

    #[test]
    fn pause_from_boot_ready_fails() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        // Don't run yet — state is BootReady.
        let err = ctrl.pause("m0").unwrap_err();
        assert!(matches!(err, SubstrateError::InvalidState { .. }));
    }

    #[test]
    fn resume_from_paused_transitions_to_running() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        ctrl.pause("m0").unwrap();
        let state = ctrl.resume("m0").unwrap();
        assert_eq!(state, LifecycleState::Running);
    }

    #[test]
    fn run_from_paused_state_resumes_execution() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
            BackendOutcome::budget_exhausted(5),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        ctrl.pause("m0").unwrap();
        // run() from Paused should transition to Running and continue.
        let r = ctrl.run(RunRequest::unbounded("m0")).unwrap();
        assert_eq!(r.stop_reason, StopReason::BudgetExhausted);
        assert_eq!(r.new_state, LifecycleState::Running);
    }

    // ---- reset ----

    #[test]
    fn reset_clears_accounting_and_calls_backend_reset() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::budget_exhausted(100),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        // Go via Paused to satisfy §12.2: Running → Paused → Resetting.
        ctrl.pause("m0").unwrap();
        let state = ctrl.reset("m0").unwrap();
        assert_eq!(state, LifecycleState::BootReady);
        let rec = ctrl.query_state("m0").unwrap();
        assert_eq!(rec.accounting_state.steps_executed, 0);
        assert!(rec.fault_state.is_none());
    }

    // ---- stop ----

    #[test]
    fn stop_transitions_to_stopped_and_drops_backend() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        let state = ctrl.stop("m0").unwrap();
        assert_eq!(state, LifecycleState::Stopped);
        assert!(!ctrl.has_backend("m0"));
    }

    #[test]
    fn stop_from_running_transitions_to_stopped() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let state = ctrl.stop("m0").unwrap();
        assert_eq!(state, LifecycleState::Stopped);
    }

    // ---- query_state ----

    #[test]
    fn query_state_returns_current_record() {
        let ctrl = controller_with(Box::new(NullBackend));
        let rec = ctrl.query_state("m0").unwrap();
        assert_eq!(rec.lifecycle_state, LifecycleState::BootReady);
        assert!(rec.boot_loaded);
    }

    #[test]
    fn query_state_unknown_machine_not_found() {
        let ctrl = ExecutionController::new();
        assert!(matches!(
            ctrl.query_state("nope"),
            Err(SubstrateError::NotFound { .. })
        ));
    }

    // ---- deterministic run request ----

    #[test]
    fn deterministic_flag_propagates_to_backend() {
        struct AssertDeterministic;
        impl ExecutionBackend for AssertDeterministic {
            fn run(&mut self, req: &RunRequest) -> BackendOutcome {
                assert!(req.deterministic);
                assert_eq!(req.budget_kind, BudgetKind::Steps);
                assert_eq!(req.budget_value, 100);
                BackendOutcome::budget_exhausted(100)
            }
            fn step(&mut self) -> BackendOutcome {
                BackendOutcome::budget_exhausted(1)
            }
            fn reset(&mut self) {}
        }
        let mut ctrl = controller_with(Box::new(AssertDeterministic));
        let req = RunRequest::with_steps("m0", 100).deterministic();
        ctrl.run(req).unwrap();
    }
}
