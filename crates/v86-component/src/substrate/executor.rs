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

use std::collections::{HashMap, VecDeque};

use super::accounting::{
    AccountingReport, LifecycleTransition, NOTE_LOG_CAPACITY, TRANSITION_LOG_CAPACITY,
};
use super::backend::{BackendOutcome, BackendStopReason, ExecutionBackend};
use super::dispatch::{AccessWidth, DeviceDispatch, DispatchFault, DispatchRouter};
use super::events::PendingEvent;
use super::instance::{
    InstanceManager, MachineInstantiationRequest, SubstrateError,
};
use super::resource_map::IoKind;
use super::snapshot::{SnapshotError, SnapshotHandle, SnapshotMetadata};
use super::types::{
    FaultClass, FaultReport, LifecycleState, MachineInstanceRecord, RunRequest,
    RunResult, StopReason,
};

// ----------------------------------------------------------------
// ExecutionController
// ----------------------------------------------------------------

/// The execution control surface.  Owns an [`InstanceManager`], a
/// per-machine backend registry (Phase 3), a per-machine
/// [`DispatchRouter`] (Phase 4) for MMIO/PIO dispatch and event
/// collection, and a per-machine lifecycle transition log (Phase 5)
/// for accounting and diagnostics.
pub struct ExecutionController {
    instances: InstanceManager,
    backends: HashMap<String, Box<dyn ExecutionBackend>>,
    routers: HashMap<String, DispatchRouter>,
    transition_logs: HashMap<String, VecDeque<LifecycleTransition>>,
    note_logs: HashMap<String, VecDeque<String>>,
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
            routers: HashMap::new(),
            transition_logs: HashMap::new(),
            note_logs: HashMap::new(),
        }
    }

    /// Shared read-only access to the underlying instance manager
    /// (for diagnostics, listing, introspection).
    pub fn manager(&self) -> &InstanceManager {
        &self.instances
    }

    // ---- Phase 2 passthroughs ------------------------------------

    /// Delegate to the underlying instance manager AND build a
    /// [`DispatchRouter`] from the request's resource map so Phase 4
    /// MMIO/PIO dispatch has somewhere to route to.
    pub fn instantiate(
        &mut self,
        req: MachineInstantiationRequest,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        let resource_map = req.resource_map.clone();
        let rec = self.instances.instantiate(req)?;
        self.routers
            .insert(rec.machine_id.clone(), DispatchRouter::new(resource_map));
        self.transition_logs
            .insert(rec.machine_id.clone(), VecDeque::new());
        self.note_logs
            .insert(rec.machine_id.clone(), VecDeque::new());
        // Instance manager already moved us Declared → Instantiated
        // internally; synthesize the transition so the log captures
        // the whole lifecycle from creation onwards.
        self.record_transition(
            &rec.machine_id,
            LifecycleState::Declared,
            LifecycleState::Instantiated,
            Some("instantiated"),
        );
        Ok(rec)
    }

    pub fn load_handoff(
        &mut self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        let rec = self.instances.load_handoff(machine_id)?;
        self.record_transition(
            machine_id,
            LifecycleState::Instantiated,
            LifecycleState::BootReady,
            Some("handoff-loaded"),
        );
        Ok(rec)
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
    ///
    /// Phase 4 addition: pending events in the per-machine
    /// [`DispatchRouter`] are drained and delivered to the backend
    /// via [`ExecutionBackend::deliver_events`] right before the
    /// backend's `run` is invoked.
    pub fn run(
        &mut self,
        req: RunRequest,
    ) -> Result<RunResult, SubstrateError> {
        let machine_id = req.machine_id.clone();
        self.enter_running(&machine_id)?;
        self.deliver_pending_events(&machine_id)?;
        let backend = self.backend_mut(&machine_id)?;
        let outcome = backend.run(&req);
        self.apply_outcome(&machine_id, outcome)
    }

    /// Execute exactly one atomic step.  Events are delivered first,
    /// same as for `run`.
    pub fn step(
        &mut self,
        machine_id: &str,
    ) -> Result<RunResult, SubstrateError> {
        self.enter_running(machine_id)?;
        self.deliver_pending_events(machine_id)?;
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
            LifecycleState::Running => {
                let to = self
                    .instances
                    .transition_to(machine_id, LifecycleState::Paused)?;
                self.record_transition(machine_id, current, to, Some("pause"));
                Ok(to)
            }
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
            LifecycleState::Paused => {
                let to = self
                    .instances
                    .transition_to(machine_id, LifecycleState::Running)?;
                self.record_transition(machine_id, current, to, Some("resume"));
                Ok(to)
            }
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
    /// [`InstanceManager::mark_reset`].  Logged as a single
    /// transition in the Phase 5 log (the intermediate `Resetting`
    /// state is not recorded separately).
    pub fn reset(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        // Backend reset is idempotent and always safe to call first.
        if let Some(b) = self.backends.get_mut(machine_id) {
            b.reset();
        }
        let from = self.lifecycle(machine_id)?;
        let rec = self.instances.mark_reset(machine_id)?;
        self.record_transition(
            machine_id,
            from,
            rec.lifecycle_state,
            Some("reset"),
        );
        Ok(rec.lifecycle_state)
    }

    /// Stop a machine.  Terminal transition; backend and dispatch
    /// router are dropped to release any resources they held.  The
    /// transition log is kept so the control plane can still call
    /// [`ExecutionController::accounting_report`] after stop.
    pub fn stop(
        &mut self,
        machine_id: &str,
    ) -> Result<LifecycleState, SubstrateError> {
        let from = self.lifecycle(machine_id)?;
        let rec = self.instances.mark_stopped(machine_id)?;
        self.record_transition(
            machine_id,
            from,
            rec.lifecycle_state,
            Some("stop"),
        );
        // Drop the backend and router once we're confident the
        // machine is terminal — no further run / step / dispatch
        // calls can reach it.
        self.backends.remove(machine_id);
        self.routers.remove(machine_id);
        Ok(rec.lifecycle_state)
    }

    // ---- Phase 4: dispatch + events ------------------------------

    /// Register a device dispatch handler for `machine_id`.  The
    /// device id must be referenced by the machine's resource map.
    pub fn register_dispatch(
        &mut self,
        machine_id: &str,
        device_id: &str,
        dispatch: Box<dyn DeviceDispatch>,
    ) -> Result<(), SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router
            .register_device(device_id, dispatch)
            .map_err(|f| SubstrateError::DispatchFault {
                machine_id: machine_id.into(),
                reason: f.to_string(),
            })
    }

    /// Returns `true` if `device_id` has a dispatch handler
    /// registered for `machine_id`.
    pub fn has_dispatch(&self, machine_id: &str, device_id: &str) -> bool {
        self.routers
            .get(machine_id)
            .map(|r| r.has_device(device_id))
            .unwrap_or(false)
    }

    /// Read `width` bytes from the MMIO space of `machine_id`.
    pub fn mmio_read(
        &mut self,
        machine_id: &str,
        addr: u64,
        width: AccessWidth,
    ) -> Result<u64, SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router
            .read(addr, IoKind::Mmio, width)
            .map_err(|f| Self::wrap_dispatch_fault(machine_id, f))
    }

    /// Write `width` bytes to the MMIO space of `machine_id`.
    pub fn mmio_write(
        &mut self,
        machine_id: &str,
        addr: u64,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router
            .write(addr, IoKind::Mmio, width, value)
            .map_err(|f| Self::wrap_dispatch_fault(machine_id, f))
    }

    /// Read `width` bytes from the PIO port space of `machine_id`.
    pub fn pio_read(
        &mut self,
        machine_id: &str,
        port: u16,
        width: AccessWidth,
    ) -> Result<u64, SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router
            .read(port as u64, IoKind::Pio, width)
            .map_err(|f| Self::wrap_dispatch_fault(machine_id, f))
    }

    /// Write `width` bytes to the PIO port space of `machine_id`.
    pub fn pio_write(
        &mut self,
        machine_id: &str,
        port: u16,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router
            .write(port as u64, IoKind::Pio, width, value)
            .map_err(|f| Self::wrap_dispatch_fault(machine_id, f))
    }

    /// Inject an edge-triggered host-side interrupt.  The event
    /// queues on the router until the next `run` / `step` call,
    /// which drains it into the backend via `deliver_events`.
    pub fn inject_interrupt(
        &mut self,
        machine_id: &str,
        irq: u8,
    ) -> Result<(), SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router.inject_interrupt(irq);
        Ok(())
    }

    /// Inject an arbitrary pending event (custom device callback,
    /// level-triggered IRQ, etc.).
    pub fn inject_event(
        &mut self,
        machine_id: &str,
        event: PendingEvent,
    ) -> Result<(), SubstrateError> {
        let router = self.router_mut(machine_id)?;
        router.inject_event(event);
        Ok(())
    }

    /// Peek at host-injected events without draining.  Intended for
    /// diagnostics; does not include device-originated events
    /// (those only materialise at `drain_events` time, inside
    /// `run`/`step`).
    pub fn peek_pending_events(
        &self,
        machine_id: &str,
    ) -> Result<Vec<PendingEvent>, SubstrateError> {
        self.routers
            .get(machine_id)
            .map(|r| r.peek_injected_events())
            .ok_or_else(|| SubstrateError::NotFound {
                machine_id: machine_id.into(),
            })
    }

    // ---- Phase 5: accounting + snapshot --------------------------

    /// Return the recorded lifecycle transitions for `machine_id`,
    /// oldest first.  Up to
    /// [`super::accounting::TRANSITION_LOG_CAPACITY`] entries.
    pub fn recent_transitions(
        &self,
        machine_id: &str,
    ) -> Result<Vec<LifecycleTransition>, SubstrateError> {
        self.transition_logs
            .get(machine_id)
            .map(|q| q.iter().cloned().collect())
            .ok_or_else(|| SubstrateError::NotFound {
                machine_id: machine_id.into(),
            })
    }

    /// Record a free-form diagnostic note for `machine_id`.  Used by
    /// host-side observers (wedge detectors, OVMF spin-patchers) to
    /// surface observations through the substrate's accounting layer
    /// without needing new first-class fields.  Bounded at
    /// [`super::accounting::NOTE_LOG_CAPACITY`] entries per machine;
    /// notes beyond the capacity displace the oldest.  Silently
    /// drops notes for machines that don't have a log (e.g. already
    /// stopped and dropped).
    pub fn record_note(
        &mut self,
        machine_id: &str,
        note: impl Into<String>,
    ) {
        let Some(log) = self.note_logs.get_mut(machine_id) else {
            return;
        };
        log.push_back(note.into());
        while log.len() > NOTE_LOG_CAPACITY {
            log.pop_front();
        }
    }

    /// Return the recorded diagnostic notes for `machine_id`,
    /// oldest first.
    pub fn recent_notes(
        &self,
        machine_id: &str,
    ) -> Result<Vec<String>, SubstrateError> {
        self.note_logs
            .get(machine_id)
            .map(|q| q.iter().cloned().collect())
            .ok_or_else(|| SubstrateError::NotFound {
                machine_id: machine_id.into(),
            })
    }

    /// Produce an [`AccountingReport`] snapshot of the machine's
    /// cumulative execution metrics.  See §14.3 and §23.2.7.
    pub fn accounting_report(
        &self,
        machine_id: &str,
    ) -> Result<AccountingReport, SubstrateError> {
        let rec = self.instances.get(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;
        let transitions = self
            .transition_logs
            .get(machine_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        let notes = self
            .note_logs
            .get(machine_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        Ok(AccountingReport {
            machine_id: rec.machine_id.clone(),
            backend_id: rec.backend_id.clone(),
            lifecycle_state: rec.lifecycle_state,
            total_steps: rec.accounting_state.steps_executed,
            total_interrupts: rec.accounting_state.interrupts_delivered,
            total_faults: rec.accounting_state.faults_raised,
            virtual_ticks: rec.accounting_state.elapsed_virtual_ticks,
            last_stop_reason: rec.accounting_state.last_stop_reason,
            recent_transitions: transitions,
            recent_notes: notes,
        })
    }

    /// Take a snapshot of the machine's backend state.  Phase 5
    /// ships as a stub — backends default to
    /// [`SnapshotError::UnsupportedByBackend`].
    ///
    /// Machines must be in a non-running, non-terminal state
    /// (`BootReady`, `Paused`, or `Halted`) before snapshotting —
    /// live `Running` snapshots would require thread interlocks we
    /// don't have yet.
    pub fn snapshot(
        &mut self,
        machine_id: &str,
        snapshot_id: impl Into<String>,
    ) -> Result<SnapshotHandle, SnapshotError> {
        let rec = self.instances.get(machine_id).ok_or_else(|| {
            SnapshotError::BackendError {
                reason: format!("machine '{machine_id}' not found"),
            }
        })?;
        let state = rec.lifecycle_state;
        if !matches!(
            state,
            LifecycleState::BootReady
                | LifecycleState::Paused
                | LifecycleState::Halted
        ) {
            return Err(SnapshotError::InvalidState {
                machine_id: machine_id.into(),
                state,
            });
        }
        let total_steps = rec.accounting_state.steps_executed;
        let backend = self.backends.get_mut(machine_id).ok_or_else(|| {
            SnapshotError::BackendError {
                reason: format!("no backend registered for '{machine_id}'"),
            }
        })?;
        let backend_id = backend.backend_id().to_string();
        let bytes = backend.snapshot()?;
        Ok(SnapshotHandle {
            metadata: SnapshotMetadata {
                machine_id: machine_id.into(),
                snapshot_id: snapshot_id.into(),
                lifecycle_state: state,
                total_steps,
                backend_id,
                notes: Vec::new(),
            },
            bytes,
        })
    }

    /// Restore a machine from a previously-captured snapshot.  Same
    /// stub behaviour as [`ExecutionController::snapshot`].  Refuses
    /// cross-backend restores.
    pub fn restore(
        &mut self,
        machine_id: &str,
        handle: &SnapshotHandle,
    ) -> Result<(), SnapshotError> {
        let rec = self.instances.get(machine_id).ok_or_else(|| {
            SnapshotError::BackendError {
                reason: format!("machine '{machine_id}' not found"),
            }
        })?;
        let state = rec.lifecycle_state;
        if !matches!(
            state,
            LifecycleState::BootReady
                | LifecycleState::Paused
                | LifecycleState::Halted
        ) {
            return Err(SnapshotError::InvalidState {
                machine_id: machine_id.into(),
                state,
            });
        }
        let backend = self.backends.get_mut(machine_id).ok_or_else(|| {
            SnapshotError::BackendError {
                reason: format!("no backend registered for '{machine_id}'"),
            }
        })?;
        if backend.backend_id() != handle.metadata.backend_id {
            return Err(SnapshotError::InvalidSnapshot {
                reason: format!(
                    "snapshot backend '{}' does not match registered backend '{}'",
                    handle.metadata.backend_id,
                    backend.backend_id(),
                ),
            });
        }
        backend.restore(&handle.bytes)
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

    fn router_mut(
        &mut self,
        machine_id: &str,
    ) -> Result<&mut DispatchRouter, SubstrateError> {
        self.routers.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })
    }

    fn wrap_dispatch_fault(
        machine_id: &str,
        fault: DispatchFault,
    ) -> SubstrateError {
        SubstrateError::DispatchFault {
            machine_id: machine_id.into(),
            reason: fault.to_string(),
        }
    }

    /// Drain the per-machine dispatch router's pending-event queue
    /// and hand the collected events to the backend.  Called at the
    /// start of every `run` / `step`.  A missing router is not an
    /// error (machine may have been instantiated before the router
    /// existed in older code paths).
    fn deliver_pending_events(
        &mut self,
        machine_id: &str,
    ) -> Result<(), SubstrateError> {
        let events = self
            .routers
            .get_mut(machine_id)
            .map(|r| r.drain_events())
            .unwrap_or_default();
        if events.is_empty() {
            return Ok(());
        }
        if let Some(backend) = self.backends.get_mut(machine_id) {
            backend.deliver_events(events);
        }
        Ok(())
    }

    /// Append a lifecycle transition to the per-machine ring buffer.
    /// Silently drops transitions for machines that don't have a log
    /// (e.g. stopped machines whose log was already cleared) — the
    /// common path always has a log because `instantiate` creates
    /// one.
    fn record_transition(
        &mut self,
        machine_id: &str,
        from: LifecycleState,
        to: LifecycleState,
        note: Option<&str>,
    ) {
        let at_step = self
            .instances
            .get(machine_id)
            .map(|r| r.accounting_state.steps_executed)
            .unwrap_or(0);
        let Some(log) = self.transition_logs.get_mut(machine_id) else {
            return;
        };
        let mut tx = LifecycleTransition::new(from, to, at_step);
        if let Some(n) = note {
            tx = tx.with_note(n);
        }
        log.push_back(tx);
        while log.len() > TRANSITION_LOG_CAPACITY {
            log.pop_front();
        }
    }

    /// Transition into `Running` from `BootReady` / `Paused`, or
    /// accept that the machine is already `Running` (continuation
    /// of a prior yielded run).
    fn enter_running(&mut self, machine_id: &str) -> Result<(), SubstrateError> {
        let current = self.lifecycle(machine_id)?;
        match current {
            LifecycleState::Running => Ok(()),
            LifecycleState::BootReady | LifecycleState::Paused => {
                let to = self
                    .instances
                    .transition_to(machine_id, LifecycleState::Running)?;
                self.record_transition(
                    machine_id,
                    current,
                    to,
                    Some("run-entry"),
                );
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
        let mut transition_log_entry: Option<(LifecycleState, LifecycleState, &'static str)> = None;
        if rec.lifecycle_state != target_state {
            if !rec.lifecycle_state.can_transition_to(target_state) {
                return Err(SubstrateError::InvalidTransition {
                    machine_id: machine_id.into(),
                    from: rec.lifecycle_state,
                    to: target_state,
                });
            }
            let from = rec.lifecycle_state;
            rec.lifecycle_state = target_state;
            let note = match stop_reason {
                StopReason::GuestShutdown => "shutdown",
                StopReason::GuestReboot => "reboot",
                StopReason::Faulted => "fault",
                _ => "transition",
            };
            transition_log_entry = Some((from, target_state, note));
        }

        let result = RunResult {
            machine_id: machine_id.into(),
            cpu_id: 0,
            stop_reason,
            steps_executed: outcome.steps_executed,
            events_processed: outcome.events_processed,
            new_state: rec.lifecycle_state,
            fault,
        };

        // Record the transition after dropping the record borrow.
        if let Some((from, to, note)) = transition_log_entry {
            self.record_transition(machine_id, from, to, Some(note));
        }

        Ok(result)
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

    // ---- Phase 4: dispatch + events ----

    use crate::substrate::dispatch::{
        AccessWidth, DeviceDispatch, DispatchContext, DispatchError,
    };
    use crate::substrate::events::PendingEvent;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::collections::VecDeque as StdVecDeque;

    /// Minimal dispatch mock used by Phase 4 tests.  Holds a
    /// byte store and records every call.
    struct DispatchMock {
        state: Rc<RefCell<DispatchMockState>>,
    }

    struct DispatchMockState {
        reads: u32,
        writes: u32,
        last_write_value: u64,
        events_to_emit: StdVecDeque<PendingEvent>,
    }

    impl DispatchMock {
        fn new() -> (Self, Rc<RefCell<DispatchMockState>>) {
            let state = Rc::new(RefCell::new(DispatchMockState {
                reads: 0,
                writes: 0,
                last_write_value: 0,
                events_to_emit: StdVecDeque::new(),
            }));
            (Self { state: state.clone() }, state)
        }
    }

    unsafe impl Send for DispatchMock {}

    impl DeviceDispatch for DispatchMock {
        fn read(&mut self, _ctx: &DispatchContext) -> Result<u64, DispatchError> {
            self.state.borrow_mut().reads += 1;
            Ok(0xAB)
        }
        fn write(
            &mut self,
            _ctx: &DispatchContext,
            value: u64,
        ) -> Result<(), DispatchError> {
            let mut s = self.state.borrow_mut();
            s.writes += 1;
            s.last_write_value = value;
            Ok(())
        }
        fn poll_events(&mut self) -> Vec<PendingEvent> {
            self.state.borrow_mut().events_to_emit.drain(..).collect()
        }
    }

    /// Backend that records every event it received.
    struct EventCapturingBackend {
        captured: Rc<RefCell<Vec<PendingEvent>>>,
    }

    unsafe impl Send for EventCapturingBackend {}

    impl ExecutionBackend for EventCapturingBackend {
        fn run(&mut self, _req: &RunRequest) -> BackendOutcome {
            BackendOutcome::waiting()
        }
        fn step(&mut self) -> BackendOutcome {
            BackendOutcome::waiting()
        }
        fn reset(&mut self) {}
        fn deliver_events(&mut self, events: Vec<PendingEvent>) {
            self.captured.borrow_mut().extend(events);
        }
    }

    // ---- instantiate wires up a router ----

    #[test]
    fn instantiate_creates_router() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        // Router exists: we can call mmio_read and get an UnmappedIo error
        // rather than NotFound.
        let err = ctrl
            .mmio_read("m0", 0xDEAD_BEEF, AccessWidth::Byte)
            .unwrap_err();
        match err {
            SubstrateError::DispatchFault { reason, .. } => {
                assert!(reason.contains("unmapped"));
            }
            other => panic!("expected DispatchFault, got {other:?}"),
        }
    }

    // ---- register_dispatch ----

    #[test]
    fn register_dispatch_unknown_machine_fails() {
        let mut ctrl = ExecutionController::new();
        let (mock, _state) = DispatchMock::new();
        let err = ctrl
            .register_dispatch("nope", "pit", Box::new(mock))
            .unwrap_err();
        assert!(matches!(err, SubstrateError::NotFound { .. }));
    }

    #[test]
    fn register_dispatch_unknown_device_fails() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        let (mock, _state) = DispatchMock::new();
        let err = ctrl
            .register_dispatch("m0", "mystery", Box::new(mock))
            .unwrap_err();
        match err {
            SubstrateError::DispatchFault { reason, .. } => {
                assert!(reason.contains("mystery"));
            }
            other => panic!("expected DispatchFault, got {other:?}"),
        }
    }

    #[test]
    fn register_dispatch_happy_path() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        let (mock, _state) = DispatchMock::new();
        ctrl.register_dispatch("m0", "pit", Box::new(mock)).unwrap();
        assert!(ctrl.has_dispatch("m0", "pit"));
    }

    // ---- MMIO / PIO dispatch ----

    #[test]
    fn pio_read_delegates_to_registered_device() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        let (mock, state) = DispatchMock::new();
        ctrl.register_dispatch("m0", "pit", Box::new(mock)).unwrap();
        let value = ctrl.pio_read("m0", 0x40, AccessWidth::Byte).unwrap();
        assert_eq!(value, 0xAB);
        assert_eq!(state.borrow().reads, 1);
    }

    #[test]
    fn pio_write_delegates_to_registered_device() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        let (mock, state) = DispatchMock::new();
        ctrl.register_dispatch("m0", "pit", Box::new(mock)).unwrap();
        ctrl.pio_write("m0", 0x40, AccessWidth::Byte, 0x5A).unwrap();
        assert_eq!(state.borrow().writes, 1);
        assert_eq!(state.borrow().last_write_value, 0x5A);
    }

    #[test]
    fn mmio_read_on_unmapped_addr_returns_dispatch_fault() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        let err = ctrl
            .mmio_read("m0", 0xFEED_FACE, AccessWidth::Long)
            .unwrap_err();
        assert!(matches!(err, SubstrateError::DispatchFault { .. }));
    }

    #[test]
    fn pio_on_unknown_machine_returns_not_found() {
        let mut ctrl = ExecutionController::new();
        let err = ctrl
            .pio_read("ghost", 0x40, AccessWidth::Byte)
            .unwrap_err();
        assert!(matches!(err, SubstrateError::NotFound { .. }));
    }

    // ---- inject_interrupt + deliver_events ----

    #[test]
    fn inject_interrupt_delivered_to_backend_on_next_run() {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let backend = Box::new(EventCapturingBackend {
            captured: captured.clone(),
        });
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.load_handoff("m0").unwrap();
        ctrl.register_backend("m0", backend).unwrap();

        ctrl.inject_interrupt("m0", 11).unwrap();
        // Peek before running.
        let peeked = ctrl.peek_pending_events("m0").unwrap();
        assert_eq!(peeked.len(), 1);

        ctrl.run(RunRequest::unbounded("m0")).unwrap();

        // Backend should have seen the interrupt.
        let events = captured.borrow();
        assert_eq!(events.len(), 1);
        match &events[0] {
            PendingEvent::Interrupt(pi) => assert_eq!(pi.irq, 11),
            _ => panic!("expected Interrupt"),
        }

        // And the peek queue is drained.
        assert!(ctrl.peek_pending_events("m0").unwrap().is_empty());
    }

    #[test]
    fn device_events_flow_through_to_backend() {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.load_handoff("m0").unwrap();
        ctrl.register_backend(
            "m0",
            Box::new(EventCapturingBackend { captured: captured.clone() }),
        )
        .unwrap();

        let (mock, state) = DispatchMock::new();
        state
            .borrow_mut()
            .events_to_emit
            .push_back(PendingEvent::interrupt_from(0, "pit"));
        ctrl.register_dispatch("m0", "pit", Box::new(mock)).unwrap();

        ctrl.run(RunRequest::unbounded("m0")).unwrap();

        let events = captured.borrow();
        assert_eq!(events.len(), 1);
        match &events[0] {
            PendingEvent::Interrupt(pi) => {
                assert_eq!(pi.irq, 0);
                assert_eq!(pi.device_id.as_deref(), Some("pit"));
            }
            _ => panic!("expected Interrupt"),
        }
    }

    #[test]
    fn inject_event_accepts_custom_events() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.inject_event("m0", PendingEvent::custom("ide0", "media-changed"))
            .unwrap();
        let peeked = ctrl.peek_pending_events("m0").unwrap();
        assert_eq!(peeked.len(), 1);
        assert!(matches!(peeked[0], PendingEvent::Custom { .. }));
    }

    // ---- stop drops router ----

    #[test]
    fn stop_drops_router() {
        let mut ctrl = ExecutionController::new();
        ctrl.instantiate(basic_request("m0")).unwrap();
        ctrl.load_handoff("m0").unwrap();
        ctrl.register_backend("m0", Box::new(NullBackend)).unwrap();
        let (mock, _state) = DispatchMock::new();
        ctrl.register_dispatch("m0", "pit", Box::new(mock)).unwrap();
        ctrl.stop("m0").unwrap();
        assert!(!ctrl.has_dispatch("m0", "pit"));
        // And dispatch calls now return NotFound.
        assert!(matches!(
            ctrl.pio_read("m0", 0x40, AccessWidth::Byte),
            Err(SubstrateError::NotFound { .. })
        ));
    }

    // ---- Phase 5: accounting + transition log + snapshot stubs ----

    use crate::substrate::accounting::TRANSITION_LOG_CAPACITY;
    use crate::substrate::snapshot::{SnapshotError, SnapshotHandle, SnapshotMetadata};

    #[test]
    fn transition_log_captures_full_boot_sequence() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let log = ctrl.recent_transitions("m0").unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(log[0].from, LifecycleState::Declared);
        assert_eq!(log[0].to, LifecycleState::Instantiated);
        assert_eq!(log[0].note.as_deref(), Some("instantiated"));
        assert_eq!(log[1].from, LifecycleState::Instantiated);
        assert_eq!(log[1].to, LifecycleState::BootReady);
        assert_eq!(log[1].note.as_deref(), Some("handoff-loaded"));
        assert_eq!(log[2].from, LifecycleState::BootReady);
        assert_eq!(log[2].to, LifecycleState::Running);
        assert_eq!(log[2].note.as_deref(), Some("run-entry"));
    }

    #[test]
    fn transition_log_captures_pause_resume_cycle() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        ctrl.pause("m0").unwrap();
        ctrl.resume("m0").unwrap();
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let notes: Vec<_> = ctrl
            .recent_transitions("m0")
            .unwrap()
            .into_iter()
            .filter_map(|t| t.note)
            .collect();
        assert!(notes.contains(&"pause".to_string()));
        assert!(notes.contains(&"resume".to_string()));
    }

    #[test]
    fn transition_log_captures_shutdown() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::guest_shutdown(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let log = ctrl.recent_transitions("m0").unwrap();
        let last = log.last().unwrap();
        assert_eq!(last.from, LifecycleState::Running);
        assert_eq!(last.to, LifecycleState::Halted);
        assert_eq!(last.note.as_deref(), Some("shutdown"));
    }

    #[test]
    fn transition_log_captures_fault() {
        let fr = FaultReport::new(
            FaultClass::IllegalInstruction,
            "m0",
            LifecycleState::Running,
            "opcode 0xFF",
        );
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::fault(fr),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let log = ctrl.recent_transitions("m0").unwrap();
        let last = log.last().unwrap();
        assert_eq!(last.to, LifecycleState::Faulted);
        assert_eq!(last.note.as_deref(), Some("fault"));
    }

    #[test]
    fn transition_log_captures_reset_as_single_entry() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        ctrl.pause("m0").unwrap();
        ctrl.reset("m0").unwrap();
        let log = ctrl.recent_transitions("m0").unwrap();
        let reset_entries: Vec<_> = log
            .iter()
            .filter(|t| t.note.as_deref() == Some("reset"))
            .collect();
        assert_eq!(reset_entries.len(), 1);
        assert_eq!(reset_entries[0].to, LifecycleState::BootReady);
    }

    #[test]
    fn transition_log_bounded_to_capacity() {
        let outcomes: Vec<_> = (0..250)
            .map(|_| BackendOutcome::waiting())
            .collect();
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(outcomes)));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        for _ in 0..100 {
            ctrl.pause("m0").unwrap();
            ctrl.run(RunRequest::unbounded("m0")).unwrap();
        }
        let log = ctrl.recent_transitions("m0").unwrap();
        assert_eq!(log.len(), TRANSITION_LOG_CAPACITY);
    }

    // ---- Diagnostic notes ----

    #[test]
    fn record_note_appends_to_log() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        ctrl.record_note("m0", "stuck at eip=0xDEADBEEF");
        ctrl.record_note("m0", "post-reset loop observed");
        let notes = ctrl.recent_notes("m0").unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0], "stuck at eip=0xDEADBEEF");
        assert_eq!(notes[1], "post-reset loop observed");
    }

    #[test]
    fn record_note_bounded_to_capacity() {
        use crate::substrate::accounting::NOTE_LOG_CAPACITY;
        let mut ctrl = controller_with(Box::new(NullBackend));
        for i in 0..(NOTE_LOG_CAPACITY + 20) {
            ctrl.record_note("m0", format!("note-{}", i));
        }
        let notes = ctrl.recent_notes("m0").unwrap();
        assert_eq!(notes.len(), NOTE_LOG_CAPACITY);
        // Oldest entries should have been evicted.
        assert_eq!(notes[0], format!("note-{}", 20));
    }

    #[test]
    fn record_note_for_unknown_machine_is_silent_noop() {
        let mut ctrl = ExecutionController::new();
        // No panic, no error — just a silent drop.
        ctrl.record_note("ghost", "should be ignored");
    }

    #[test]
    fn accounting_report_includes_recent_notes() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        ctrl.record_note("m0", "first observation");
        ctrl.record_note("m0", "second observation");
        let report = ctrl.accounting_report("m0").unwrap();
        assert_eq!(report.recent_notes.len(), 2);
        assert_eq!(report.recent_notes[0], "first observation");
    }

    // ---- AccountingReport ----

    #[test]
    fn accounting_report_projects_record_state() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::budget_exhausted(1500),
        ])));
        ctrl.run(RunRequest::with_steps("m0", 1500)).unwrap();

        let report = ctrl.accounting_report("m0").unwrap();
        assert_eq!(report.machine_id, "m0");
        assert_eq!(report.backend_id, "v86-core");
        assert_eq!(report.lifecycle_state, LifecycleState::Running);
        assert_eq!(report.total_steps, 1500);
        assert_eq!(
            report.last_stop_reason,
            Some(StopReason::BudgetExhausted)
        );
        assert!(report
            .recent_transitions
            .iter()
            .any(|t| t.note.as_deref() == Some("run-entry")));
    }

    #[test]
    fn accounting_report_unknown_machine_fails() {
        let ctrl = ExecutionController::new();
        assert!(matches!(
            ctrl.accounting_report("ghost"),
            Err(SubstrateError::NotFound { .. })
        ));
    }

    // ---- Snapshot stubs ----

    #[test]
    fn snapshot_returns_unsupported_for_null_backend() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        let err = ctrl.snapshot("m0", "snap0").unwrap_err();
        match err {
            SnapshotError::UnsupportedByBackend { backend_id } => {
                assert_eq!(backend_id, "null");
            }
            other => panic!("expected UnsupportedByBackend, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_refuses_running_state() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        let err = ctrl.snapshot("m0", "snap0").unwrap_err();
        assert!(matches!(err, SnapshotError::InvalidState { .. }));
    }

    #[test]
    fn snapshot_accepts_paused_state() {
        let mut ctrl = controller_with(Box::new(ScriptedBackend::with(vec![
            BackendOutcome::waiting(),
        ])));
        ctrl.run(RunRequest::unbounded("m0")).unwrap();
        ctrl.pause("m0").unwrap();
        let err = ctrl.snapshot("m0", "snap0").unwrap_err();
        assert!(matches!(err, SnapshotError::UnsupportedByBackend { .. }));
    }

    #[test]
    fn restore_refuses_cross_backend_handle() {
        let mut ctrl = controller_with(Box::new(NullBackend));
        let bogus = SnapshotHandle {
            metadata: SnapshotMetadata {
                machine_id: "m0".into(),
                snapshot_id: "snap0".into(),
                lifecycle_state: LifecycleState::BootReady,
                total_steps: 0,
                backend_id: "v86-core".into(),
                notes: vec![],
            },
            bytes: vec![],
        };
        let err = ctrl.restore("m0", &bogus).unwrap_err();
        match err {
            SnapshotError::InvalidSnapshot { reason } => {
                assert!(reason.contains("does not match"));
            }
            other => panic!("expected InvalidSnapshot, got {other:?}"),
        }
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
