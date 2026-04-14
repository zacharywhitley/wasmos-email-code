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
        // Profile + capability checks happen in the manager.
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

        // Payload lives in RAM at the legacy real-mode 0xF8000 window.
        // The reset jump is a tiny firmware window covering exactly the
        // reset vector at 0xFFFFFFF0: 5 bytes are enough for the far
        // jump (EA ip_lo ip_hi cs_lo cs_hi), and once CS is reloaded
        // execution continues in the RAM payload.
        const PAYLOAD_ADDR: u32 = 0xF_8000;
        const RESET_VECTOR: u32 = 0xFFFF_FFF0;

        if reset_jump.bytes().len() != 5 {
            return Err(BootError::ProviderPreparationFailed(format!(
                "pcitest reset_jump must be exactly 5 bytes (a far jump \
                 opcode EA + 4 operand bytes); got {} bytes",
                reset_jump.bytes().len(),
            )));
        }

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
                tag: Some("reset vector far jump (ROM window)".into()),
            },
        ];

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.profile_id.to_string(),
            entry_point_description: format!(
                "pcitest: reset vector 0x{:08x} (ROM) far jumps to \
                 payload at 0x{:08x} (RAM)",
                RESET_VECTOR, PAYLOAD_ADDR,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{
        ArtifactSource, BootArtifact, BootConfig, BootRequest, CapabilitySet, DeterminismMode,
        FallbackPolicy, TrustState,
    };

    fn artifact(id: &str, bytes: Vec<u8>) -> BootArtifact {
        BootArtifact {
            artifact_id: id.into(),
            artifact_type: ArtifactType::ConfigBlob,
            source: ArtifactSource::Bytes(bytes),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn make_request(artifacts: Vec<BootArtifact>) -> BootRequest {
        BootRequest {
            profile_id: "pcitest-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig::default(),
            capabilities: CapabilitySet { artifact_read: true, ..CapabilitySet::default() },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::Strict,
            devices: Vec::new(),
        }
    }

    #[test]
    fn validate_requires_both_payload_and_jump() {
        let p = PciTestProvider::new();
        assert!(!p.validate(&make_request(vec![])).ok);
        assert!(!p
            .validate(&make_request(vec![artifact("payload", vec![0; 16])]))
            .ok);
        assert!(p
            .validate(&make_request(vec![
                artifact("payload", vec![0; 16]),
                artifact("reset_jump", vec![0; 5]),
            ]))
            .ok);
    }

    #[test]
    fn prepare_returns_two_segments() {
        let p = PciTestProvider::new();
        let req = make_request(vec![
            artifact("payload", vec![0; 44]),
            artifact("reset_jump", vec![0xEA, 0x00, 0x80, 0x00, 0xF0]),
        ]);
        let stage = p.prepare(&req).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                assert_eq!(handoff.memory.len(), 2);
                // RAM payload at 0xF8000 (legacy real-mode segment:offset).
                let payload_seg = handoff
                    .memory
                    .iter()
                    .find(|s| s.guest_pa == 0xF_8000)
                    .expect("payload segment");
                assert_eq!(payload_seg.data.len(), 44);
                // Reset-vector far jump in a 5-byte ROM window at the
                // top of the 32-bit address space.
                let reset_seg = handoff
                    .memory
                    .iter()
                    .find(|s| s.guest_pa == 0xFFFF_FFF0)
                    .expect("reset jump segment");
                assert_eq!(reset_seg.data.len(), 5);
                assert!(matches!(handoff.cpu, CpuStartState::Reset));
            }
            _ => panic!("expected Final"),
        }
    }
}
