#![allow(dead_code)]
//! OVMF (IA-32) UEFI firmware provider.
//!
//! Loads an OVMF firmware image as a ROM window at the top of the
//! 32-bit address space so the reset vector at 0xFFFFFFF0 lands
//! inside it.  CPU state is left at v86's IBM-PC reset defaults —
//! OVMF does its own SEC/PEI/DXE phase setup.
//!
//! This provider is experimental.  Known substrate gaps that may
//! prevent a full OVMF POST:
//!   * No ACPI tables (RSDP/RSDT/FADT/DSDT/MADT)
//!   * No HPET
//!   * No SMM
//!   * v86 is an interpreter-only 32-bit x86 — no x86-64, no VT-x
//!
//! What v86 DOES have that OVMF can use:
//!   * Legacy PCI config space (0xCF8/CFC)
//!   * PIT timer (channel 0 @ 0x40)
//!   * PIC (8259A master/slave)
//!   * UART at 0x3F8 (COM1)

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootArtifact, BootError, BootHandoff, BootMetadata, BootReport, BootRequest,
    BootStageResult, CapabilitySet, CpuStartState, MemorySegment, ProviderMetadata,
    ValidationResult,
};

pub const PROVIDER_ID: &str = "ovmf-ia32-v1";
const SUPPORTED_PROFILES: &[&str] = &["uefi-pc-v1"];
const REQUIRED_ARTIFACT_TYPES: &[ArtifactType] = &[ArtifactType::FirmwareImage];

const REQUIRED_CAPABILITIES: CapabilitySet = CapabilitySet {
    artifact_read: true,
    storage_read: true,
    storage_write: false,
    network_read: false,
    network_write: false,
    persistent_vars: false,
};

/// Top of the 32-bit physical address space.  The firmware image is
/// loaded so its last byte aligns with 0xFFFFFFFF, putting the reset
/// vector at 0xFFFFFFF0 inside the image.
const PHYS_TOP: u64 = 0x1_0000_0000;

/// Maximum firmware image size (4 MiB).  Typical OVMF IA-32 builds
/// are 2–4 MiB; anything larger is suspicious.
const MAX_FIRMWARE_SIZE: usize = 4 * 1024 * 1024;

pub struct OvmfProvider;

impl OvmfProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for OvmfProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for OvmfProvider {
    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            provider_id: PROVIDER_ID,
            provider_version: env!("CARGO_PKG_VERSION"),
            supported_profiles: SUPPORTED_PROFILES,
            required_artifact_types: REQUIRED_ARTIFACT_TYPES,
            required_capabilities: REQUIRED_CAPABILITIES,
        }
    }

    fn validate(&self, req: &BootRequest) -> ValidationResult {
        if req.artifact("ovmf").is_none() {
            return ValidationResult::fail(
                "ovmf-ia32 provider requires artifact id 'ovmf' \
                 (the OVMF_CODE or combined firmware image)",
            );
        }
        ValidationResult::pass()
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let ovmf = req
            .artifact("ovmf")
            .ok_or_else(|| BootError::ArtifactMissing { artifact_id: "ovmf".into() })?;
        verify_artifact_type(ovmf, ArtifactType::FirmwareImage)?;

        if ovmf.len() == 0 || ovmf.len() > MAX_FIRMWARE_SIZE {
            return Err(BootError::ProviderPreparationFailed(format!(
                "OVMF image size {} bytes is invalid (max {})",
                ovmf.len(),
                MAX_FIRMWARE_SIZE,
            )));
        }

        // Firmware is loaded so its last byte aligns with 0xFFFFFFFF.
        let firmware_base = (PHYS_TOP - ovmf.len() as u64) as u32;

        let memory = vec![MemorySegment {
            guest_pa: firmware_base as u64,
            data: ovmf.bytes().to_vec(),
            artifact_id: Some("ovmf".into()),
            writable: true,
            executable: true,
            tag: Some("OVMF IA-32 firmware (pflash)".into()),
        }];

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.profile_id.to_string(),
            entry_point_description: format!(
                "ovmf-ia32: {} bytes at 0x{:08x}..0x100000000, \
                 reset vector 0xFFFFFFF0",
                ovmf.len(),
                firmware_base,
            ),
            notes: vec![format!(
                "OVMF image {} bytes loaded at 0x{:08x}",
                ovmf.len(),
                firmware_base,
            )],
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
            warnings: vec![
                "OVMF support is experimental — v86 lacks ACPI/HPET/SMM \
                 which may prevent a full UEFI POST"
                    .into(),
            ],
            notes: vec![],
        }
    }
}

fn verify_artifact_type(a: &BootArtifact, want: ArtifactType) -> Result<(), BootError> {
    if a.artifact_type != want {
        return Err(BootError::ArtifactTypeMismatch {
            artifact_id: a.artifact_id.clone(),
            expected: want,
            actual: a.artifact_type,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{
        ArtifactSource, BootArtifact, BootConfig, BootRequest, CapabilitySet, DeterminismMode,
        FallbackPolicy, TrustState,
    };

    fn ovmf_artifact(size: usize) -> BootArtifact {
        BootArtifact {
            artifact_id: "ovmf".into(),
            artifact_type: ArtifactType::FirmwareImage,
            source: ArtifactSource::Bytes(vec![0xCCu8; size]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn make_request(artifacts: Vec<BootArtifact>) -> BootRequest {
        BootRequest {
            profile_id: "uefi-pc-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig::default(),
            capabilities: CapabilitySet {
                artifact_read: true,
                storage_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
            devices: Vec::new(),
        }
    }

    #[test]
    fn metadata_advertises_uefi_pc_profile() {
        let p = OvmfProvider::new();
        let m = p.metadata();
        assert_eq!(m.provider_id, "ovmf-ia32-v1");
        assert!(m.supported_profiles.contains(&"uefi-pc-v1"));
        assert!(m.required_capabilities.storage_read);
    }

    #[test]
    fn validate_passes_with_ovmf_artifact() {
        let p = OvmfProvider::new();
        assert!(p.validate(&make_request(vec![ovmf_artifact(2 * 1024 * 1024)])).ok);
    }

    #[test]
    fn validate_rejects_missing_ovmf_artifact() {
        let p = OvmfProvider::new();
        assert!(!p.validate(&make_request(vec![])).ok);
    }

    #[test]
    fn prepare_maps_firmware_at_top_of_32bit_space() {
        let p = OvmfProvider::new();
        let size = 2 * 1024 * 1024; // 2 MiB
        let req = make_request(vec![ovmf_artifact(size)]);
        let stage = p.prepare(&req).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                assert_eq!(handoff.memory.len(), 1);
                let expected_base = 0x1_0000_0000_u64 - size as u64;
                assert_eq!(handoff.memory[0].guest_pa, expected_base);
                assert_eq!(handoff.memory[0].data.len(), size);
                assert!(matches!(handoff.cpu, CpuStartState::Reset));
            }
            _ => panic!("expected Final"),
        }
    }

    #[test]
    fn prepare_rejects_oversized_firmware() {
        let p = OvmfProvider::new();
        let req = make_request(vec![ovmf_artifact(5 * 1024 * 1024)]);
        assert!(matches!(
            p.prepare(&req),
            Err(BootError::ProviderPreparationFailed(_))
        ));
    }

    #[test]
    fn report_includes_experimental_warning() {
        let p = OvmfProvider::new();
        let r = p.report();
        assert!(!r.warnings.is_empty());
        assert!(r.warnings[0].contains("experimental"));
    }
}
