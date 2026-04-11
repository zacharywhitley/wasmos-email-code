#![allow(dead_code)]
//! PCI dispatch test provider — sub-second iteration loop for PCI work.
//!
//! Loads two segments: a 5-byte far jump at the reset vector
//! (0xFFFF0) and the 44-byte verification payload at 0xF8000.  The
//! payload reads vendor:device of the test PCI device at (0,0,0)
//! via CONFIG_ADDRESS / CONFIG_DATA, prints the four bytes via the
//! QEMU debug port (0xE9), and triggers a CF9 reset.
//!
//! The test PCI device itself (whose config space spells "PCI!") is
//! registered by the control plane via `v86_devices::pci::register_device`
//! BEFORE the boot manager runs.  PCI device registration is a
//! device-plane concern, not a boot artifact — same lifetime story
//! as the IDE disk in seabios mode.

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootError, BootHandoff, BootMetadata, BootReport, BootRequest, BootStageResult,
    CapabilitySet, CpuStartState, MemorySegment, ProviderMetadata, ValidationResult,
};

pub const PROVIDER_ID: &str = "pcitest-v1";
const SUPPORTED_PROFILES: &[&str] = &["pcitest-v1"];

pub struct PciTestProvider;

impl PciTestProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for PciTestProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for PciTestProvider {
    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            provider_id: PROVIDER_ID,
            provider_version: env!("CARGO_PKG_VERSION"),
            supported_profiles: SUPPORTED_PROFILES,
            required_artifact_types: &[ArtifactType::ConfigBlob],
            required_capabilities: CapabilitySet {
                artifact_read: true,
                ..Default::default()
            },
        }
    }

    fn validate(&self, req: &BootRequest) -> ValidationResult {
        if !SUPPORTED_PROFILES.contains(&req.machine_profile_id.as_str()) {
            return ValidationResult::fail(format!(
                "machine profile {:?} not supported by pcitest provider",
                req.machine_profile_id,
            ));
        }
        if req.artifact("payload").is_none() {
            return ValidationResult::fail("pcitest provider requires artifact id 'payload'");
        }
        if req.artifact("reset_jump").is_none() {
            return ValidationResult::fail("pcitest provider requires artifact id 'reset_jump'");
        }
        ValidationResult::pass()
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let payload = req.artifact("payload").unwrap();
        let reset_jump = req.artifact("reset_jump").unwrap();

        // Hardcoded for v1: payload at 0xF8000, reset jump at 0xFFFF0.
        // Future versions could read these from the artifact format_hint.
        const PAYLOAD_ADDR: u32 = 0xF_8000;
        const RESET_VECTOR: u32 = 0xF_FFF0;

        let memory = vec![
            MemorySegment {
                guest_pa: PAYLOAD_ADDR as u64,
                data: payload.bytes().to_vec(),
                artifact_id: Some("payload".into()),
                writable: false,
                executable: true,
                tag: Some("pcitest payload".into()),
            },
            MemorySegment {
                guest_pa: RESET_VECTOR as u64,
                data: reset_jump.bytes().to_vec(),
                artifact_id: Some("reset_jump".into()),
                writable: false,
                executable: true,
                tag: Some("reset vector far jump".into()),
            },
        ];

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.machine_profile_id.clone(),
            entry_point_description: format!(
                "pcitest: payload at 0x{:08x} via far jump from reset vector",
                PAYLOAD_ADDR,
            ),
            notes: vec![],
        };

        Ok(BootStageResult::Final(BootHandoff {
            cpu: CpuStartState::Reset,
            memory,
            metadata,
            next_stage: None,
        }))
    }

    fn report(&self) -> BootReport {
        BootReport {
            provider_id: PROVIDER_ID.into(),
            warnings: vec![],
            notes: vec![],
        }
    }
}
