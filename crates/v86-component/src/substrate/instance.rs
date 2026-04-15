//! Instance manager — Phase 2 of the Execution Substrate Interface.
//!
//! Owns the set of [`MachineInstanceRecord`]s for the running host.
//! Drives the early lifecycle states
//! ([`LifecycleState::Declared`] → [`LifecycleState::Instantiated`] →
//! [`LifecycleState::BootReady`]) and stores the bound boot handoff,
//! resource map, execution config, and attached-device roster so
//! later phases (execution control, dispatch) can reach them.
//!
//! ## Runtime validation order (§23.6)
//!
//! [`InstanceManager::instantiate`] performs these checks in order so
//! failures are easy to interpret:
//!
//!   1. validate instantiation request structure
//!   2. validate resource map completeness
//!   3. validate boot handoff completeness
//!   4. validate required device runtime hooks are available
//!   5. allocate runtime instance and transition to `Instantiated`
//!
//! [`InstanceManager::load_handoff`] then performs step 6 —
//! transition `Instantiated` → `BootReady`.  Phase 4 will wire actual
//! memory-segment copying into v86-core; for Phase 2 the load step
//! just marks `boot_loaded = true` and flips the lifecycle state.

use std::collections::HashMap;

use super::resource_map::{MemoryRegionKind, ResourceMap};
use super::types::{
    AccountingState, ExecutionConfig, LifecycleState, MachineInstanceRecord,
};
use crate::boot::types::BootHandoff;
use crate::profile::types::DeviceClass;

/// Backend identifier the Phase 2 instance manager assigns to every
/// new record.  Will become a request-supplied field once multiple
/// execution cores exist.
pub const DEFAULT_BACKEND_ID: &str = "v86-core";

// ----------------------------------------------------------------
// AttachedDevice
// ----------------------------------------------------------------

/// Minimal summary of one attached device, as the instance manager
/// needs to see it.
///
/// Phase 4 will translate a [`crate::device::ContractRegistry`]
/// diagnostics snapshot into a `Vec<AttachedDevice>` before handing
/// it to [`InstanceManager::instantiate`].  Phase 2 accepts the list
/// directly so it can be tested independently of the device plane.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct AttachedDevice {
    pub device_id: String,
    pub device_class: DeviceClass,
    /// `true` when the device contract is in `Ready` — the substrate
    /// refuses instantiation unless every referenced device is ready.
    pub ready: bool,
}

// ----------------------------------------------------------------
// MachineInstantiationRequest
// ----------------------------------------------------------------

/// Inputs to [`InstanceManager::instantiate`].  See §23.3.1.
#[derive(Debug, Clone)]
pub struct MachineInstantiationRequest {
    /// Unique id for this machine instance.
    pub machine_id: String,
    /// Profile id the instance targets, validated upstream by the
    /// profile component.
    pub profile_id: String,
    /// Profile version.  Stored for diagnostics; mismatch is not
    /// re-checked here — the boot manager already rejected it.
    pub profile_version: u32,
    /// Declared guest RAM.  The resource map must cover at least
    /// this many RAM bytes.
    pub guest_memory_bytes: u64,
    pub boot_handoff: BootHandoff,
    pub attached_devices: Vec<AttachedDevice>,
    pub resource_map: ResourceMap,
    pub execution_config: ExecutionConfig,
}

// ----------------------------------------------------------------
// SubstrateError
// ----------------------------------------------------------------

/// Errors raised by the instance manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubstrateError {
    /// The request structure failed initial sanity checks
    /// (empty machine id, zero guest memory, etc).
    InvalidRequest { reason: String },
    /// A machine with the given id is already registered.
    AlreadyExists { machine_id: String },
    /// No machine with the given id is known.
    NotFound { machine_id: String },
    /// The operation is not valid in the current lifecycle state.
    InvalidState {
        machine_id: String,
        expected: &'static str,
        actual: LifecycleState,
    },
    /// Requested lifecycle transition is not allowed (§12.2).
    InvalidTransition {
        machine_id: String,
        from: LifecycleState,
        to: LifecycleState,
    },
    /// Resource map does not cover the declared guest memory or
    /// references devices that were not attached.
    ResourceMapIncomplete { reason: String },
    /// Boot handoff has missing or conflicting fields.
    BootHandoffInvalid { reason: String },
    /// An attached device referenced by the resource map is missing
    /// from the roster or is not yet in `Ready`.
    MissingDevice {
        device_id: String,
        reason: String,
    },
    /// Dispatch against the resource map failed — unmapped address,
    /// unregistered handler, or device-side error.  Raised by
    /// Phase 4 [`super::executor::ExecutionController::mmio_read`]
    /// and friends; carries the stringified [`super::dispatch::DispatchFault`].
    DispatchFault {
        machine_id: String,
        reason: String,
    },
}

impl std::fmt::Display for SubstrateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRequest { reason } => {
                write!(f, "invalid instantiation request: {reason}")
            }
            Self::AlreadyExists { machine_id } => {
                write!(f, "machine '{machine_id}' is already registered")
            }
            Self::NotFound { machine_id } => {
                write!(f, "machine '{machine_id}' not found")
            }
            Self::InvalidState { machine_id, expected, actual } => write!(
                f,
                "machine '{machine_id}': expected state {expected}, found {actual}"
            ),
            Self::InvalidTransition { machine_id, from, to } => write!(
                f,
                "machine '{machine_id}': invalid lifecycle transition {from} → {to}"
            ),
            Self::ResourceMapIncomplete { reason } => {
                write!(f, "resource map incomplete: {reason}")
            }
            Self::BootHandoffInvalid { reason } => {
                write!(f, "boot handoff invalid: {reason}")
            }
            Self::MissingDevice { device_id, reason } => write!(
                f,
                "attached device '{device_id}' missing or not ready: {reason}"
            ),
            Self::DispatchFault { machine_id, reason } => write!(
                f,
                "machine '{machine_id}' dispatch fault: {reason}"
            ),
        }
    }
}

impl std::error::Error for SubstrateError {}

// ----------------------------------------------------------------
// Internal instance entry
// ----------------------------------------------------------------

/// Everything the substrate remembers about one machine instance.
///
/// Kept private — callers only ever see the
/// [`MachineInstanceRecord`] projection.
#[derive(Debug, Clone)]
struct InstanceEntry {
    record: MachineInstanceRecord,
    /// The handoff provided at instantiation time.  Stored for
    /// `ResetPolicy::ReapplyHandoff` (§21.4) and for phase-4 memory
    /// segment loading.
    handoff: BootHandoff,
    resource_map: ResourceMap,
    execution_config: ExecutionConfig,
    attached_devices: Vec<AttachedDevice>,
}

// ----------------------------------------------------------------
// InstanceManager
// ----------------------------------------------------------------

/// Owns every machine instance visible to the substrate.
///
/// One `InstanceManager` per host; `main.rs` instantiates it at
/// startup and hands machines to it before execution begins.
#[derive(Debug, Default)]
pub struct InstanceManager {
    instances: HashMap<String, InstanceEntry>,
}

impl InstanceManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate `req` per §23.6 and create a new instance record in
    /// [`LifecycleState::Instantiated`].  Returns a clone of the
    /// record so callers can observe the initial state without
    /// holding a borrow on the manager.
    pub fn instantiate(
        &mut self,
        req: MachineInstantiationRequest,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        // 1. request structure
        validate_request_structure(&req)?;
        if self.instances.contains_key(&req.machine_id) {
            return Err(SubstrateError::AlreadyExists {
                machine_id: req.machine_id.clone(),
            });
        }

        // 2. resource map completeness
        validate_resource_map(&req.resource_map, req.guest_memory_bytes)?;

        // 3. boot handoff completeness
        validate_boot_handoff(&req.boot_handoff, &req.resource_map)?;

        // 4. required device runtime hooks available
        validate_attached_devices(&req.attached_devices, &req.resource_map)?;

        // 5. allocate runtime instance and move to Instantiated.
        let mut record =
            MachineInstanceRecord::new(req.machine_id.clone(), DEFAULT_BACKEND_ID);
        transition(&mut record, LifecycleState::Instantiated)?;

        let entry = InstanceEntry {
            record: record.clone(),
            handoff: req.boot_handoff,
            resource_map: req.resource_map,
            execution_config: req.execution_config,
            attached_devices: req.attached_devices,
        };
        self.instances.insert(req.machine_id, entry);
        Ok(record)
    }

    /// Load the stored boot handoff into runtime state and transition
    /// `Instantiated → BootReady`.
    ///
    /// Phase 2 implementation: mark `boot_loaded = true` and flip the
    /// lifecycle state.  Phase 4 will wire memory segment copying to
    /// v86-core and apply `cpu_init` via `boot::apply`.
    pub fn load_handoff(
        &mut self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        let entry = self.instances.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;

        if entry.record.lifecycle_state != LifecycleState::Instantiated {
            return Err(SubstrateError::InvalidState {
                machine_id: machine_id.into(),
                expected: "instantiated",
                actual: entry.record.lifecycle_state,
            });
        }

        transition(&mut entry.record, LifecycleState::BootReady)?;
        entry.record.boot_loaded = true;
        Ok(entry.record.clone())
    }

    /// Drop the instance entirely.  Only permitted from terminal
    /// states (`Stopped`, `Faulted`) or when the instance has not
    /// yet progressed past `BootReady` — a running machine must be
    /// stopped first.
    pub fn destroy(
        &mut self,
        machine_id: &str,
    ) -> Result<(), SubstrateError> {
        let entry = self.instances.get(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;

        match entry.record.lifecycle_state {
            LifecycleState::Running | LifecycleState::Paused | LifecycleState::Resetting => {
                return Err(SubstrateError::InvalidState {
                    machine_id: machine_id.into(),
                    expected: "stopped or not yet running",
                    actual: entry.record.lifecycle_state,
                });
            }
            _ => {}
        }

        self.instances.remove(machine_id);
        Ok(())
    }

    pub fn get(&self, machine_id: &str) -> Option<&MachineInstanceRecord> {
        self.instances.get(machine_id).map(|e| &e.record)
    }

    /// Return a snapshot of every registered instance's record,
    /// sorted by machine id so diagnostics are deterministic.
    pub fn list(&self) -> Vec<MachineInstanceRecord> {
        let mut out: Vec<_> = self.instances.values().map(|e| e.record.clone()).collect();
        out.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));
        out
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Accessors used by Phase 3+ code (execution control, dispatch).
    pub fn resource_map(&self, machine_id: &str) -> Option<&ResourceMap> {
        self.instances.get(machine_id).map(|e| &e.resource_map)
    }

    pub fn handoff(&self, machine_id: &str) -> Option<&BootHandoff> {
        self.instances.get(machine_id).map(|e| &e.handoff)
    }

    pub fn execution_config(
        &self,
        machine_id: &str,
    ) -> Option<&ExecutionConfig> {
        self.instances.get(machine_id).map(|e| &e.execution_config)
    }

    pub fn attached_devices(
        &self,
        machine_id: &str,
    ) -> Option<&[AttachedDevice]> {
        self.instances
            .get(machine_id)
            .map(|e| e.attached_devices.as_slice())
    }

    /// Mutable access to the instance record.  Used by Phase 3+
    /// code (execution controller) to update accounting and fault
    /// state in place.  Returns `None` for unknown machines.
    pub fn record_mut(
        &mut self,
        machine_id: &str,
    ) -> Option<&mut MachineInstanceRecord> {
        self.instances.get_mut(machine_id).map(|e| &mut e.record)
    }

    /// Transition the machine's lifecycle state, validating against
    /// §12.2.  Used by the execution controller for run-entry and
    /// command transitions (`pause`, `resume`).
    pub fn transition_to(
        &mut self,
        machine_id: &str,
        next: LifecycleState,
    ) -> Result<LifecycleState, SubstrateError> {
        let entry = self.instances.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;
        transition(&mut entry.record, next)?;
        Ok(next)
    }

    /// Reset a machine back to `BootReady`.  Clears fault state and
    /// zeros the accounting counters so the next `run` starts fresh.
    /// Phase 2 only validates transition legality; Phase 3 will wire
    /// the `ResetPolicy::Rebuild` path into the boot manager.
    pub fn mark_reset(
        &mut self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        let entry = self.instances.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;

        // Enter Resetting first, per §12.2.
        transition(&mut entry.record, LifecycleState::Resetting)?;
        // Then Resetting → BootReady.
        transition(&mut entry.record, LifecycleState::BootReady)?;
        entry.record.fault_state = None;
        entry.record.accounting_state = AccountingState::new();
        Ok(entry.record.clone())
    }

    /// Stop a machine.  Allowed from any non-terminal state.
    pub fn mark_stopped(
        &mut self,
        machine_id: &str,
    ) -> Result<MachineInstanceRecord, SubstrateError> {
        let entry = self.instances.get_mut(machine_id).ok_or_else(|| {
            SubstrateError::NotFound { machine_id: machine_id.into() }
        })?;
        transition(&mut entry.record, LifecycleState::Stopped)?;
        Ok(entry.record.clone())
    }
}

// ----------------------------------------------------------------
// Validation helpers
// ----------------------------------------------------------------

fn validate_request_structure(
    req: &MachineInstantiationRequest,
) -> Result<(), SubstrateError> {
    if req.machine_id.is_empty() {
        return Err(SubstrateError::InvalidRequest {
            reason: "machine_id must not be empty".into(),
        });
    }
    if req.profile_id.is_empty() {
        return Err(SubstrateError::InvalidRequest {
            reason: "profile_id must not be empty".into(),
        });
    }
    if req.guest_memory_bytes == 0 {
        return Err(SubstrateError::InvalidRequest {
            reason: "guest_memory_bytes must be non-zero".into(),
        });
    }
    Ok(())
}

fn validate_resource_map(
    map: &ResourceMap,
    guest_memory_bytes: u64,
) -> Result<(), SubstrateError> {
    let total_ram = map.total_ram_bytes();
    if total_ram < guest_memory_bytes {
        return Err(SubstrateError::ResourceMapIncomplete {
            reason: format!(
                "declared guest_memory_bytes={} but resource map only covers {} \
                 bytes of RAM",
                guest_memory_bytes, total_ram,
            ),
        });
    }
    // Every I/O range must name a device id; the attached-device
    // check below cross-refs them.
    for r in &map.io_ranges {
        if r.device_id.is_empty() {
            return Err(SubstrateError::ResourceMapIncomplete {
                reason: format!(
                    "{:?} range at {:#x} has empty device_id", r.kind, r.base,
                ),
            });
        }
    }
    for b in &map.irq_bindings {
        if b.device_id.is_empty() {
            return Err(SubstrateError::ResourceMapIncomplete {
                reason: format!("IRQ {} binding has empty device_id", b.irq),
            });
        }
    }
    Ok(())
}

fn validate_boot_handoff(
    handoff: &BootHandoff,
    map: &ResourceMap,
) -> Result<(), SubstrateError> {
    // Every memory segment from the handoff must land inside a RAM
    // or BootData region — we refuse to splat bytes into a reserved
    // hole or an MMIO-backed window.
    for (idx, seg) in handoff.memory.iter().enumerate() {
        let Some(region) = map.find_memory_region(seg.guest_pa) else {
            return Err(SubstrateError::BootHandoffInvalid {
                reason: format!(
                    "memory segment[{idx}] guest_pa={:#x} is unmapped",
                    seg.guest_pa
                ),
            });
        };
        if !matches!(
            region.kind,
            MemoryRegionKind::Ram
                | MemoryRegionKind::BootData
                | MemoryRegionKind::Rom
        ) {
            return Err(SubstrateError::BootHandoffInvalid {
                reason: format!(
                    "memory segment[{idx}] at {:#x} lands in {} region '{}'",
                    seg.guest_pa, region.kind.as_str(), region.label,
                ),
            });
        }
        // Check the segment fits inside the region.
        let seg_end = seg
            .guest_pa
            .checked_add(seg.data.len() as u64)
            .ok_or_else(|| SubstrateError::BootHandoffInvalid {
                reason: format!(
                    "memory segment[{idx}] at {:#x} overflows u64",
                    seg.guest_pa
                ),
            })?;
        let region_end =
            region.base.checked_add(region.size).unwrap_or(u64::MAX);
        if seg_end > region_end {
            return Err(SubstrateError::BootHandoffInvalid {
                reason: format!(
                    "memory segment[{idx}] ({:#x}..{:#x}) overflows region '{}' \
                     ({:#x}..{:#x})",
                    seg.guest_pa,
                    seg_end,
                    region.label,
                    region.base,
                    region_end,
                ),
            });
        }
    }
    Ok(())
}

fn validate_attached_devices(
    attached: &[AttachedDevice],
    map: &ResourceMap,
) -> Result<(), SubstrateError> {
    let roster: HashMap<&str, &AttachedDevice> =
        attached.iter().map(|d| (d.device_id.as_str(), d)).collect();

    for referenced in map.referenced_device_ids() {
        let Some(dev) = roster.get(referenced.as_str()) else {
            return Err(SubstrateError::MissingDevice {
                device_id: referenced,
                reason: "referenced by resource map but not in attached roster"
                    .into(),
            });
        };
        if !dev.ready {
            return Err(SubstrateError::MissingDevice {
                device_id: referenced,
                reason: "device is not in Ready state".into(),
            });
        }
    }
    Ok(())
}

fn transition(
    record: &mut MachineInstanceRecord,
    next: LifecycleState,
) -> Result<(), SubstrateError> {
    if !record.lifecycle_state.can_transition_to(next) {
        return Err(SubstrateError::InvalidTransition {
            machine_id: record.machine_id.clone(),
            from: record.lifecycle_state,
            to: next,
        });
    }
    record.lifecycle_state = next;
    Ok(())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{BootHandoff, BootMetadata, CpuStartState, MemorySegment};
    use crate::substrate::resource_map::{IoKind, IoRange, IrqBinding, MemoryRegion};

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

    fn basic_handoff() -> BootHandoff {
        BootHandoff {
            cpu: CpuStartState::Reset,
            memory: vec![],
            metadata: BootMetadata::default(),
            next_stage: None,
        }
    }

    fn pit_attached() -> Vec<AttachedDevice> {
        vec![AttachedDevice {
            device_id: "pit".into(),
            device_class: DeviceClass::Timer,
            ready: true,
        }]
    }

    fn basic_request() -> MachineInstantiationRequest {
        MachineInstantiationRequest {
            machine_id: "m0".into(),
            profile_id: "linux-direct-v1".into(),
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            boot_handoff: basic_handoff(),
            attached_devices: pit_attached(),
            resource_map: basic_map(),
            execution_config: ExecutionConfig::default(),
        }
    }

    // ---- happy path ----

    #[test]
    fn instantiate_then_load_handoff_reaches_boot_ready() {
        let mut mgr = InstanceManager::new();
        let rec = mgr.instantiate(basic_request()).unwrap();
        assert_eq!(rec.lifecycle_state, LifecycleState::Instantiated);
        assert!(!rec.boot_loaded);

        let ready = mgr.load_handoff("m0").unwrap();
        assert_eq!(ready.lifecycle_state, LifecycleState::BootReady);
        assert!(ready.boot_loaded);
    }

    #[test]
    fn get_and_list_return_record_after_instantiate() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        assert_eq!(mgr.get("m0").unwrap().machine_id, "m0");
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.list().len(), 1);
    }

    #[test]
    fn accessors_expose_bound_state() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        assert!(mgr.resource_map("m0").is_some());
        assert!(mgr.handoff("m0").is_some());
        assert!(mgr.execution_config("m0").is_some());
        assert_eq!(mgr.attached_devices("m0").unwrap().len(), 1);
    }

    // ---- request structure ----

    #[test]
    fn rejects_empty_machine_id() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.machine_id.clear();
        match mgr.instantiate(req) {
            Err(SubstrateError::InvalidRequest { reason }) => {
                assert!(reason.contains("machine_id"));
            }
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn rejects_zero_guest_memory() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.guest_memory_bytes = 0;
        assert!(matches!(
            mgr.instantiate(req),
            Err(SubstrateError::InvalidRequest { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_machine_id() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        assert!(matches!(
            mgr.instantiate(basic_request()),
            Err(SubstrateError::AlreadyExists { .. })
        ));
    }

    // ---- resource map completeness ----

    #[test]
    fn rejects_insufficient_ram() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.resource_map = ResourceMap::new()
            .with_memory_region(MemoryRegion::ram(0, 1024, "tiny"));
        match mgr.instantiate(req) {
            Err(SubstrateError::ResourceMapIncomplete { reason }) => {
                assert!(reason.contains("guest_memory_bytes"));
            }
            other => panic!("expected ResourceMapIncomplete, got {other:?}"),
        }
    }

    // ---- boot handoff validation ----

    #[test]
    fn rejects_handoff_with_unmapped_memory_segment() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.boot_handoff.memory.push(MemorySegment {
            guest_pa: 0xDEAD_0000_0000,
            data: vec![0u8; 16],
            artifact_id: None,
            writable: true,
            executable: false,
            tag: None,
        });
        match mgr.instantiate(req) {
            Err(SubstrateError::BootHandoffInvalid { reason }) => {
                assert!(reason.contains("unmapped"));
            }
            other => panic!("expected BootHandoffInvalid, got {other:?}"),
        }
    }

    #[test]
    fn accepts_handoff_segment_inside_ram() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.boot_handoff.memory.push(MemorySegment {
            guest_pa: 0x10_0000,
            data: vec![0u8; 4096],
            artifact_id: Some("kernel".into()),
            writable: true,
            executable: true,
            tag: Some("kernel".into()),
        });
        assert!(mgr.instantiate(req).is_ok());
    }

    #[test]
    fn rejects_handoff_segment_overflowing_region() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        // Main RAM ends at 64MB; try to load a segment that spills past.
        req.boot_handoff.memory.push(MemorySegment {
            guest_pa: (64 * 1024 * 1024) - 16,
            data: vec![0u8; 64],
            artifact_id: None,
            writable: true,
            executable: false,
            tag: None,
        });
        assert!(matches!(
            mgr.instantiate(req),
            Err(SubstrateError::BootHandoffInvalid { .. })
        ));
    }

    // ---- attached device validation ----

    #[test]
    fn rejects_missing_device_referenced_by_map() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.attached_devices.clear();
        match mgr.instantiate(req) {
            Err(SubstrateError::MissingDevice { device_id, .. }) => {
                assert_eq!(device_id, "pit");
            }
            other => panic!("expected MissingDevice, got {other:?}"),
        }
    }

    #[test]
    fn rejects_device_not_ready() {
        let mut mgr = InstanceManager::new();
        let mut req = basic_request();
        req.attached_devices[0].ready = false;
        match mgr.instantiate(req) {
            Err(SubstrateError::MissingDevice { reason, .. }) => {
                assert!(reason.contains("Ready"));
            }
            other => panic!("expected MissingDevice, got {other:?}"),
        }
    }

    // ---- lifecycle control ----

    #[test]
    fn load_handoff_wrong_state_fails() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        mgr.load_handoff("m0").unwrap();
        // Calling load_handoff twice: the instance is now BootReady,
        // which is not `instantiated`.
        assert!(matches!(
            mgr.load_handoff("m0"),
            Err(SubstrateError::InvalidState { .. })
        ));
    }

    #[test]
    fn load_handoff_unknown_machine_fails() {
        let mut mgr = InstanceManager::new();
        assert!(matches!(
            mgr.load_handoff("nope"),
            Err(SubstrateError::NotFound { .. })
        ));
    }

    #[test]
    fn mark_reset_clears_accounting_and_fault() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        mgr.load_handoff("m0").unwrap();
        // Manually bump accounting so we can observe the reset clearing it.
        mgr.instances
            .get_mut("m0")
            .unwrap()
            .record
            .accounting_state
            .steps_executed = 42;
        // Pretend we halted, then reset (Halted → Resetting → BootReady).
        mgr.instances.get_mut("m0").unwrap().record.lifecycle_state =
            LifecycleState::Halted;

        let rec = mgr.mark_reset("m0").unwrap();
        assert_eq!(rec.lifecycle_state, LifecycleState::BootReady);
        assert_eq!(rec.accounting_state.steps_executed, 0);
        assert!(rec.fault_state.is_none());
    }

    #[test]
    fn mark_stopped_transitions_to_stopped() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        let rec = mgr.mark_stopped("m0").unwrap();
        assert_eq!(rec.lifecycle_state, LifecycleState::Stopped);
    }

    #[test]
    fn destroy_removes_instance() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        mgr.mark_stopped("m0").unwrap();
        mgr.destroy("m0").unwrap();
        assert!(mgr.is_empty());
    }

    #[test]
    fn destroy_refuses_while_running() {
        let mut mgr = InstanceManager::new();
        mgr.instantiate(basic_request()).unwrap();
        // Force state to Running to simulate an in-flight machine.
        mgr.instances.get_mut("m0").unwrap().record.lifecycle_state =
            LifecycleState::Running;
        assert!(matches!(
            mgr.destroy("m0"),
            Err(SubstrateError::InvalidState { .. })
        ));
    }
}
