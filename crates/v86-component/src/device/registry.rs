//! Contract registry — the central ledger for device contracts.
//!
//! [`ContractRegistry`] owns the set of registered devices for one
//! machine instance.  It drives lifecycle transitions, snapshots
//! resource declarations, and surfaces per-device diagnostics.
//!
//! ## Usage
//!
//! ```ignore
//! let mut reg = ContractRegistry::new();
//! reg.register(Box::new(MyNic::new("ne2k-0")))?;
//! reg.attach("ne2k-0")?;
//! reg.ready("ne2k-0")?;
//! // … machine runs …
//! reg.detach("ne2k-0")?;
//! ```
//!
//! ## v1 constraints
//!
//! * No concurrent access — the registry is `&mut` for all
//!   mutating operations.  A future pass will add a lock model if
//!   the host runtime requires it.
//! * Resource declarations are advisory — overlapping MMIO ranges
//!   are recorded but not rejected in v1.
//! * One contract per device id.  A device that covers multiple
//!   [`DeviceClass`]es registers once; the primary class is the
//!   registry's lookup key, aux classes are stored for
//!   diagnostics.

use std::collections::HashMap;

use super::contract::DeviceContract;
use super::types::{ContractDiagnostics, ContractError, LifecycleState, ResourceDeclaration};
use crate::profile::types::DeviceClass;

// ----------------------------------------------------------------
// Internal entry
// ----------------------------------------------------------------

struct ContractEntry {
    contract: Box<dyn DeviceContract>,
    state: LifecycleState,
    resources: ResourceDeclaration,
    last_error: Option<String>,
}

// ----------------------------------------------------------------
// ContractRegistry
// ----------------------------------------------------------------

/// Central ledger for device contracts in one machine instance.
pub struct ContractRegistry {
    entries: HashMap<String, ContractEntry>,
}

impl ContractRegistry {
    pub fn new() -> Self {
        Self { entries: HashMap::new() }
    }

    // ---- Registration --------------------------------------------

    /// Register a device contract.  The device starts in
    /// [`LifecycleState::Declared`].
    ///
    /// Returns [`ContractError::AlreadyRegistered`] if a device
    /// with the same id is already present.
    pub fn register(
        &mut self,
        contract: Box<dyn DeviceContract>,
    ) -> Result<(), ContractError> {
        let id = contract.device_id().to_string();
        if self.entries.contains_key(&id) {
            return Err(ContractError::AlreadyRegistered { device_id: id });
        }
        self.entries.insert(
            id,
            ContractEntry {
                contract,
                state: LifecycleState::Declared,
                resources: ResourceDeclaration::new(),
                last_error: None,
            },
        );
        Ok(())
    }

    // ---- Lifecycle transitions -----------------------------------

    /// Transition a device from `Declared` → `Attached`.
    ///
    /// Calls [`DeviceContract::on_attach`] and snapshots
    /// [`DeviceContract::resources`] into the registry entry.
    pub fn attach(&mut self, device_id: &str) -> Result<(), ContractError> {
        self.get_entry_mut(device_id)?;
        self.transition(device_id, LifecycleState::Attached)?;
        let entry = self.entries.get_mut(device_id).unwrap();
        match entry.contract.on_attach() {
            Ok(()) => {
                entry.resources = entry.contract.resources();
                Ok(())
            }
            Err(msg) => {
                // Roll back: return to Declared, record error.
                entry.state = LifecycleState::Declared;
                entry.last_error = Some(msg.clone());
                Err(ContractError::DeviceFault {
                    device_id: device_id.to_string(),
                    message: msg,
                })
            }
        }
    }

    /// Transition a device from `Attached` → `Ready`.
    ///
    /// Calls [`DeviceContract::on_ready`].
    pub fn ready(&mut self, device_id: &str) -> Result<(), ContractError> {
        self.transition(device_id, LifecycleState::Ready)?;
        let entry = self.entries.get_mut(device_id).unwrap();
        match entry.contract.on_ready() {
            Ok(()) => Ok(()),
            Err(msg) => {
                entry.state = LifecycleState::Attached;
                entry.last_error = Some(msg.clone());
                Err(ContractError::DeviceFault {
                    device_id: device_id.to_string(),
                    message: msg,
                })
            }
        }
    }

    /// Transition a device to [`LifecycleState::Detached`] from
    /// any active state.
    ///
    /// Calls [`DeviceContract::on_detach`].  Even if the hook
    /// returns an error, the device is moved to `Detached` (detach
    /// is unconditional — see trait doc).
    pub fn detach(&mut self, device_id: &str) -> Result<(), ContractError> {
        self.transition(device_id, LifecycleState::Detached)?;
        let entry = self.entries.get_mut(device_id).unwrap();
        match entry.contract.on_detach() {
            Ok(()) => Ok(()),
            Err(msg) => {
                entry.last_error = Some(msg.clone());
                // State stays Detached; report the fault but don't
                // re-raise it as a fatal error.
                Err(ContractError::DeviceFault {
                    device_id: device_id.to_string(),
                    message: msg,
                })
            }
        }
    }

    /// Transition a device from `Ready` → `Suspended`.
    pub fn suspend(&mut self, device_id: &str) -> Result<(), ContractError> {
        self.transition(device_id, LifecycleState::Suspended)
    }

    /// Transition a device from `Suspended` → `Ready`.
    pub fn resume(&mut self, device_id: &str) -> Result<(), ContractError> {
        self.transition(device_id, LifecycleState::Ready)
    }

    // ---- Queries -------------------------------------------------

    /// Return the current lifecycle state of a device.
    pub fn state(&self, device_id: &str) -> Option<LifecycleState> {
        self.entries.get(device_id).map(|e| e.state)
    }

    /// Return all device ids registered for a given class.
    pub fn devices_for_class(&self, class: DeviceClass) -> Vec<&str> {
        self.entries
            .values()
            .filter(|e| {
                e.contract.device_class() == class
                    || e.contract.aux_classes().contains(&class)
            })
            .map(|e| e.contract.device_id())
            .collect()
    }

    /// Return a diagnostics snapshot for every registered device,
    /// sorted by device id for deterministic output.
    pub fn diagnostics(&self) -> Vec<ContractDiagnostics> {
        let mut out: Vec<ContractDiagnostics> = self
            .entries
            .values()
            .map(|e| ContractDiagnostics {
                device_id: e.contract.device_id().to_string(),
                device_class: e.contract.device_class(),
                state: e.state,
                last_error: e.last_error.clone(),
                resources: e.resources.clone(),
            })
            .collect();
        out.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        out
    }

    /// Return a diagnostics snapshot for one device.
    pub fn device_diagnostics(
        &self,
        device_id: &str,
    ) -> Option<ContractDiagnostics> {
        self.entries.get(device_id).map(|e| ContractDiagnostics {
            device_id: e.contract.device_id().to_string(),
            device_class: e.contract.device_class(),
            state: e.state,
            last_error: e.last_error.clone(),
            resources: e.resources.clone(),
        })
    }

    // ---- Internals -----------------------------------------------

    fn get_entry_mut(
        &mut self,
        device_id: &str,
    ) -> Result<&mut ContractEntry, ContractError> {
        self.entries.get_mut(device_id).ok_or_else(|| ContractError::NotFound {
            device_id: device_id.to_string(),
        })
    }

    fn transition(
        &mut self,
        device_id: &str,
        next: LifecycleState,
    ) -> Result<(), ContractError> {
        let entry = self
            .entries
            .get_mut(device_id)
            .ok_or_else(|| ContractError::NotFound { device_id: device_id.to_string() })?;
        if !entry.state.can_transition_to(next) {
            return Err(ContractError::InvalidTransition {
                device_id: device_id.to_string(),
                from: entry.state,
                to: next,
            });
        }
        entry.state = next;
        Ok(())
    }
}

impl Default for ContractRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::contract::DeviceContract;
    use crate::device::types::{ContractError, LifecycleState};
    use crate::profile::types::DeviceClass;

    // ---- Test helpers ----

    struct StubDevice {
        id: &'static str,
        class: DeviceClass,
        fail_attach: bool,
        fail_ready: bool,
    }

    impl StubDevice {
        fn new(id: &'static str, class: DeviceClass) -> Self {
            Self { id, class, fail_attach: false, fail_ready: false }
        }

        fn failing_attach(mut self) -> Self {
            self.fail_attach = true;
            self
        }

        fn failing_ready(mut self) -> Self {
            self.fail_ready = true;
            self
        }
    }

    impl DeviceContract for StubDevice {
        fn device_id(&self) -> &str {
            self.id
        }
        fn device_class(&self) -> DeviceClass {
            self.class
        }
        fn resources(&self) -> ResourceDeclaration {
            ResourceDeclaration::new()
        }
        fn on_attach(&mut self) -> Result<(), String> {
            if self.fail_attach {
                Err("attach failed".into())
            } else {
                Ok(())
            }
        }
        fn on_ready(&mut self) -> Result<(), String> {
            if self.fail_ready {
                Err("ready failed".into())
            } else {
                Ok(())
            }
        }
    }

    fn stub(id: &'static str) -> Box<dyn DeviceContract> {
        Box::new(StubDevice::new(id, DeviceClass::Timer))
    }

    // ---- Tests ----

    #[test]
    fn register_and_state_starts_declared() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Declared));
    }

    #[test]
    fn duplicate_registration_rejected() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        let err = reg.register(stub("timer0")).unwrap_err();
        assert!(matches!(err, ContractError::AlreadyRegistered { .. }));
    }

    #[test]
    fn full_happy_path() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        reg.attach("timer0").unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Attached));
        reg.ready("timer0").unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Ready));
        reg.detach("timer0").unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Detached));
    }

    #[test]
    fn suspend_resume_cycle() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        reg.attach("timer0").unwrap();
        reg.ready("timer0").unwrap();
        reg.suspend("timer0").unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Suspended));
        reg.resume("timer0").unwrap();
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Ready));
    }

    #[test]
    fn invalid_transition_skipping_attach() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        let err = reg.ready("timer0").unwrap_err();
        assert!(matches!(err, ContractError::InvalidTransition { .. }));
        // State must not have changed.
        assert_eq!(reg.state("timer0"), Some(LifecycleState::Declared));
    }

    #[test]
    fn attach_hook_failure_rolls_back_to_declared() {
        let mut reg = ContractRegistry::new();
        reg.register(Box::new(
            StubDevice::new("bad", DeviceClass::Timer).failing_attach(),
        ))
        .unwrap();
        let err = reg.attach("bad").unwrap_err();
        assert!(matches!(err, ContractError::DeviceFault { .. }));
        assert_eq!(reg.state("bad"), Some(LifecycleState::Declared));
        let diag = reg.device_diagnostics("bad").unwrap();
        assert!(diag.last_error.is_some());
    }

    #[test]
    fn ready_hook_failure_rolls_back_to_attached() {
        let mut reg = ContractRegistry::new();
        reg.register(Box::new(
            StubDevice::new("bad", DeviceClass::Timer).failing_ready(),
        ))
        .unwrap();
        reg.attach("bad").unwrap();
        let err = reg.ready("bad").unwrap_err();
        assert!(matches!(err, ContractError::DeviceFault { .. }));
        assert_eq!(reg.state("bad"), Some(LifecycleState::Attached));
    }

    #[test]
    fn detach_proceeds_even_if_hook_fails() {
        struct FailDetach;
        impl DeviceContract for FailDetach {
            fn device_id(&self) -> &str { "fail-detach" }
            fn device_class(&self) -> DeviceClass { DeviceClass::Timer }
            fn resources(&self) -> ResourceDeclaration { ResourceDeclaration::new() }
            fn on_detach(&mut self) -> Result<(), String> {
                Err("detach exploded".into())
            }
        }

        let mut reg = ContractRegistry::new();
        reg.register(Box::new(FailDetach)).unwrap();
        reg.attach("fail-detach").unwrap();
        reg.ready("fail-detach").unwrap();
        // detach returns an error but still moves to Detached.
        let err = reg.detach("fail-detach").unwrap_err();
        assert!(matches!(err, ContractError::DeviceFault { .. }));
        assert_eq!(reg.state("fail-detach"), Some(LifecycleState::Detached));
    }

    #[test]
    fn devices_for_class_lookup() {
        let mut reg = ContractRegistry::new();
        reg.register(Box::new(StubDevice::new("nic0", DeviceClass::NetworkDevice)))
            .unwrap();
        reg.register(Box::new(StubDevice::new("nic1", DeviceClass::NetworkDevice)))
            .unwrap();
        reg.register(stub("timer0")).unwrap();

        let mut nics = reg.devices_for_class(DeviceClass::NetworkDevice);
        nics.sort();
        assert_eq!(nics, vec!["nic0", "nic1"]);
        assert_eq!(reg.devices_for_class(DeviceClass::Timer).len(), 1);
    }

    #[test]
    fn diagnostics_sorted_by_id() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("z-device")).unwrap();
        reg.register(stub("a-device")).unwrap();
        let diags = reg.diagnostics();
        assert_eq!(diags[0].device_id, "a-device");
        assert_eq!(diags[1].device_id, "z-device");
    }

    #[test]
    fn not_found_returns_error() {
        let mut reg = ContractRegistry::new();
        let err = reg.attach("ghost").unwrap_err();
        assert!(matches!(err, ContractError::NotFound { .. }));
    }
}
