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

    // ---- Determinism hooks ---------------------------------------

    /// Return all devices that introduce host-side non-determinism.
    ///
    /// Queries [`super::contract::DeviceContract::non_determinism_sources`]
    /// on every registered device and collects those with at least
    /// one source.  The result is sorted by `device_id`.
    ///
    /// The caller applies mode-dependent severity; this method is
    /// policy-free:
    ///
    /// | [`crate::boot::types::DeterminismMode`] | Suggested handling |
    /// |-----------------------------------------|--------------------|
    /// | `BestEffort`                            | Log as info/note   |
    /// | `Pinned`                                | Log as warning     |
    /// | `Strict`                                | Treat as fatal     |
    pub fn determinism_violations(
        &self,
    ) -> Vec<super::types::DeterminismViolation> {
        let mut out: Vec<super::types::DeterminismViolation> = self
            .entries
            .values()
            .filter_map(|e| {
                let sources = e.contract.non_determinism_sources();
                if sources.is_empty() {
                    None
                } else {
                    Some(super::types::DeterminismViolation {
                        device_id: e.contract.device_id().to_string(),
                        device_class: e.contract.device_class(),
                        sources,
                    })
                }
            })
            .collect();
        out.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        out
    }

    // ---- Conflict detection --------------------------------------

    /// Scan all attached devices' MMIO declarations for overlapping
    /// ranges.  Returns one [`MmioConflict`] per overlapping pair.
    ///
    /// Only devices that have been attached (resource snapshot
    /// populated) are included.  The result is sorted by
    /// `(device_a, device_b)` for deterministic output.
    pub fn mmio_conflicts(&self) -> Vec<super::types::MmioConflict> {
        // Collect (device_id, MmioRange) pairs from all attached devices.
        let mut ranges: Vec<(&str, &super::types::MmioRange)> = self
            .entries
            .values()
            .flat_map(|e| e.resources.mmio.iter().map(move |r| (e.contract.device_id(), r)))
            .collect();
        // Sort for deterministic pair generation.
        ranges.sort_by_key(|(id, r)| (*id, r.base));

        let mut out = Vec::new();
        for i in 0..ranges.len() {
            for j in (i + 1)..ranges.len() {
                let (id_a, ra) = ranges[i];
                let (id_b, rb) = ranges[j];
                if id_a == id_b {
                    continue; // same device, skip
                }
                // Overlap check: [base_a, base_a+size_a) ∩ [base_b, base_b+size_b)
                let start = ra.base.max(rb.base);
                let end_a = ra.base.saturating_add(ra.size);
                let end_b = rb.base.saturating_add(rb.size);
                let end = end_a.min(end_b);
                if start < end {
                    // Canonical order: lexicographically lower id first.
                    let (da, la, db, lb) = if id_a <= id_b {
                        (id_a, ra.label, id_b, rb.label)
                    } else {
                        (id_b, rb.label, id_a, ra.label)
                    };
                    out.push(super::types::MmioConflict {
                        device_a: da.to_string(),
                        range_a_label: la,
                        device_b: db.to_string(),
                        range_b_label: lb,
                        overlap_base: start,
                        overlap_size: end - start,
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            a.device_a.cmp(&b.device_a).then(a.device_b.cmp(&b.device_b))
        });
        out
    }

    /// Scan all attached devices' IRQ declarations for lines claimed
    /// by more than one device.  Returns one [`IrqConflict`] per
    /// conflicting pair.
    ///
    /// The result is sorted by `(irq, device_a, device_b)`.
    pub fn irq_conflicts(&self) -> Vec<super::types::IrqConflict> {
        let mut lines: Vec<(&str, &super::types::IrqLine)> = self
            .entries
            .values()
            .flat_map(|e| e.resources.irq.iter().map(move |l| (e.contract.device_id(), l)))
            .collect();
        lines.sort_by_key(|(id, l)| (l.irq, *id));

        let mut out = Vec::new();
        for i in 0..lines.len() {
            for j in (i + 1)..lines.len() {
                let (id_a, la) = lines[i];
                let (id_b, lb) = lines[j];
                if la.irq != lb.irq {
                    continue;
                }
                if id_a == id_b {
                    continue;
                }
                let (da, db) = if id_a <= id_b { (id_a, id_b) } else { (id_b, id_a) };
                out.push(super::types::IrqConflict {
                    device_a: da.to_string(),
                    device_b: db.to_string(),
                    irq: la.irq,
                    both_level_triggered: la.level_triggered && lb.level_triggered,
                });
            }
        }
        out.sort_by(|a, b| {
            a.irq.cmp(&b.irq).then(a.device_a.cmp(&b.device_a))
        });
        out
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

    // ---- Determinism tests ----

    struct NonDetDevice {
        id: &'static str,
        sources: Vec<crate::device::types::NonDeterminismSource>,
    }

    impl DeviceContract for NonDetDevice {
        fn device_id(&self) -> &str { self.id }
        fn device_class(&self) -> DeviceClass { DeviceClass::Timer }
        fn resources(&self) -> ResourceDeclaration { ResourceDeclaration::new() }
        fn non_determinism_sources(
            &self,
        ) -> Vec<crate::device::types::NonDeterminismSource> {
            self.sources.clone()
        }
    }

    fn nd_dev(
        id: &'static str,
        sources: &[crate::device::types::NonDeterminismSource],
    ) -> Box<dyn DeviceContract> {
        Box::new(NonDetDevice { id, sources: sources.to_vec() })
    }

    use crate::device::types::NonDeterminismSource;

    #[test]
    fn determinism_violations_empty_for_all_deterministic() {
        let mut reg = ContractRegistry::new();
        reg.register(stub("timer0")).unwrap();
        reg.attach("timer0").unwrap();
        assert!(reg.determinism_violations().is_empty());
    }

    #[test]
    fn determinism_violations_reports_nondeterministic_device() {
        let mut reg = ContractRegistry::new();
        reg.register(nd_dev("rtc", &[NonDeterminismSource::WallClock]))
            .unwrap();
        reg.attach("rtc").unwrap();
        let v = reg.determinism_violations();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].device_id, "rtc");
        assert_eq!(v[0].sources, vec![NonDeterminismSource::WallClock]);
    }

    #[test]
    fn determinism_violations_multi_source() {
        let mut reg = ContractRegistry::new();
        reg.register(nd_dev(
            "nic",
            &[NonDeterminismSource::HostNetwork, NonDeterminismSource::HostEntropy],
        ))
        .unwrap();
        reg.attach("nic").unwrap();
        let v = reg.determinism_violations();
        assert_eq!(v[0].sources.len(), 2);
    }

    #[test]
    fn determinism_violations_sorted_by_id() {
        let mut reg = ContractRegistry::new();
        reg.register(nd_dev("z-dev", &[NonDeterminismSource::HostNetwork]))
            .unwrap();
        reg.register(nd_dev("a-dev", &[NonDeterminismSource::WallClock]))
            .unwrap();
        reg.attach("z-dev").unwrap();
        reg.attach("a-dev").unwrap();
        let v = reg.determinism_violations();
        assert_eq!(v[0].device_id, "a-dev");
        assert_eq!(v[1].device_id, "z-dev");
    }

    #[test]
    fn declared_but_not_attached_device_still_checked() {
        // non_determinism_sources is queried regardless of lifecycle
        // state — a device in Declared state is still part of the machine.
        let mut reg = ContractRegistry::new();
        reg.register(nd_dev("rtc", &[NonDeterminismSource::WallClock]))
            .unwrap();
        // Do NOT attach — device stays in Declared.
        let v = reg.determinism_violations();
        assert_eq!(v.len(), 1);
    }

    // ---- Conflict detection tests ----

    struct MmioDevice {
        id: &'static str,
        class: DeviceClass,
        base: u64,
        size: u64,
        irq: Option<u8>,
    }

    impl DeviceContract for MmioDevice {
        fn device_id(&self) -> &str { self.id }
        fn device_class(&self) -> DeviceClass { self.class }
        fn resources(&self) -> ResourceDeclaration {
            let mut r = ResourceDeclaration::new()
                .with_mmio(crate::device::types::MmioRange {
                    base: self.base,
                    size: self.size,
                    label: "test-range",
                });
            if let Some(irq) = self.irq {
                r = r.with_irq(crate::device::types::IrqLine {
                    irq,
                    level_triggered: false,
                    label: "test-irq",
                });
            }
            r
        }
    }

    fn mmio_dev(
        id: &'static str,
        base: u64,
        size: u64,
        irq: Option<u8>,
    ) -> Box<dyn DeviceContract> {
        Box::new(MmioDevice { id, class: DeviceClass::Timer, base, size, irq })
    }

    fn attach_all(reg: &mut ContractRegistry, devs: Vec<Box<dyn DeviceContract>>) {
        for d in devs {
            let id = d.device_id().to_string();
            reg.register(d).unwrap();
            reg.attach(&id).unwrap();
            reg.ready(&id).unwrap();
        }
    }

    #[test]
    fn no_conflicts_when_ranges_are_disjoint() {
        let mut reg = ContractRegistry::new();
        attach_all(&mut reg, vec![
            mmio_dev("a", 0x100, 8, None),
            mmio_dev("b", 0x200, 8, None),
        ]);
        assert!(reg.mmio_conflicts().is_empty());
        assert!(reg.irq_conflicts().is_empty());
    }

    #[test]
    fn detects_exact_overlap() {
        let mut reg = ContractRegistry::new();
        attach_all(&mut reg, vec![
            mmio_dev("a", 0x3F8, 8, None),
            mmio_dev("b", 0x3F8, 8, None),
        ]);
        let c = reg.mmio_conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].overlap_base, 0x3F8);
        assert_eq!(c[0].overlap_size, 8);
    }

    #[test]
    fn detects_partial_overlap() {
        let mut reg = ContractRegistry::new();
        // a: 0x100..0x108, b: 0x104..0x10C → overlap 0x104..0x108 (4 bytes)
        attach_all(&mut reg, vec![
            mmio_dev("a", 0x100, 8, None),
            mmio_dev("b", 0x104, 8, None),
        ]);
        let c = reg.mmio_conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].overlap_base, 0x104);
        assert_eq!(c[0].overlap_size, 4);
    }

    #[test]
    fn detects_containment_overlap() {
        let mut reg = ContractRegistry::new();
        // a: 0x100..0x120 contains b: 0x104..0x108
        attach_all(&mut reg, vec![
            mmio_dev("large", 0x100, 0x20, None),
            mmio_dev("small", 0x104, 4, None),
        ]);
        let c = reg.mmio_conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].overlap_base, 0x104);
        assert_eq!(c[0].overlap_size, 4);
    }

    #[test]
    fn adjacent_ranges_do_not_conflict() {
        let mut reg = ContractRegistry::new();
        // a ends exactly where b starts — no overlap.
        attach_all(&mut reg, vec![
            mmio_dev("a", 0x100, 8, None), // 0x100..0x108
            mmio_dev("b", 0x108, 8, None), // 0x108..0x110
        ]);
        assert!(reg.mmio_conflicts().is_empty());
    }

    #[test]
    fn detects_irq_conflict() {
        let mut reg = ContractRegistry::new();
        attach_all(&mut reg, vec![
            mmio_dev("uart", 0x3F8, 8, Some(4)),
            mmio_dev("other", 0x300, 8, Some(4)),
        ]);
        let c = reg.irq_conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].irq, 4);
    }

    #[test]
    fn distinct_irqs_no_conflict() {
        let mut reg = ContractRegistry::new();
        attach_all(&mut reg, vec![
            mmio_dev("a", 0x100, 8, Some(3)),
            mmio_dev("b", 0x200, 8, Some(4)),
        ]);
        assert!(reg.irq_conflicts().is_empty());
    }

    #[test]
    fn conflict_result_canonical_order() {
        let mut reg = ContractRegistry::new();
        // Register b before a — result should still have a first.
        attach_all(&mut reg, vec![
            mmio_dev("beta", 0x100, 8, Some(5)),
            mmio_dev("alpha", 0x100, 8, Some(5)),
        ]);
        let mc = reg.mmio_conflicts();
        assert_eq!(mc[0].device_a, "alpha");
        assert_eq!(mc[0].device_b, "beta");
        let ic = reg.irq_conflicts();
        assert_eq!(ic[0].device_a, "alpha");
        assert_eq!(ic[0].device_b, "beta");
    }
}
