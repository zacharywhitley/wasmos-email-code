#![allow(dead_code)]
//! SeaBIOS firmware provider.
//!
//! Loads SeaBIOS into the top of conventional memory (so the reset
//! vector at 0xFFFF0 lands inside the SeaBIOS image) and VGA BIOS at
//! the canonical 0xC0000 window.  CPU state is left at v86's reset
//! defaults — SeaBIOS does its own real-mode setup from the reset
//! vector.
//!
//! IDE disk install is NOT handled by this provider.  Disks are
//! device-plane resources with a different lifetime than artifacts
//! (per the spec clarification round); the control plane installs
//! the disk via `v86_devices::ide::install_disk` BEFORE running the
//! boot manager.

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootArtifact, BootError, BootHandoff, BootMetadata, BootReport, BootRequest,
    BootStageResult, CapabilitySet, CpuStartState, MemorySegment, ProviderMetadata,
    ValidationResult,
};

pub const PROVIDER_ID: &str = "seabios-v1";

const SUPPORTED_PROFILES: &[&str] = &["legacy-pc-v1"];
const REQUIRED_ARTIFACT_TYPES: &[ArtifactType] = &[ArtifactType::FirmwareImage];

const REQUIRED_CAPABILITIES: CapabilitySet = CapabilitySet {
    artifact_read: true,
    storage_read: true, // SeaBIOS reads sectors via int 13h → IDE
    storage_write: false,
    network_read: false,
    network_write: false,
    persistent_vars: false,
};

/// VGA BIOS sits at the canonical 0xC0000 ISA video ROM window.
const VGABIOS_LOAD_ADDR: u32 = 0xC_0000;

/// Top of the low-memory window where the BIOS lives.  SeaBIOS is
/// 128 KiB and is loaded so its end aligns with 0x100000, putting
/// the reset vector at 0xFFFF0 inside the image.
const LOW_MEM_TOP: u32 = 0x10_0000;

pub struct SeabiosProvider;

impl SeabiosProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for SeabiosProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for SeabiosProvider {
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
        // Profile + capability checks happen in the manager.
        if req.artifact("seabios").is_none() {
            return ValidationResult::fail("seabios provider requires artifact id 'seabios'");
        }
        // vgabios is optional — text-only setups can omit it.
        ValidationResult::pass()
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let seabios = req
            .artifact("seabios")
            .ok_or_else(|| BootError::ArtifactMissing { artifact_id: "seabios".into() })?;
        verify_artifact_type(seabios, ArtifactType::FirmwareImage)?;

        if seabios.len() == 0 || seabios.len() > LOW_MEM_TOP as usize {
            return Err(BootError::ProviderPreparationFailed(format!(
                "seabios image size {} bytes is invalid (max {})",
                seabios.len(),
                LOW_MEM_TOP,
            )));
        }
        let seabios_load_addr = LOW_MEM_TOP - seabios.len() as u32;

        // VGA BIOS is optional but conventional — most SeaBIOS builds
        // expect it.  We accept its absence (firmware will skip the
        // text console init) but warn.
        let vgabios = req.artifact("vgabios");
        if let Some(v) = vgabios {
            verify_artifact_type(v, ArtifactType::FirmwareImage)?;
        }

        let mut memory: Vec<MemorySegment> = Vec::new();

        memory.push(MemorySegment {
            guest_pa: seabios_load_addr as u64,
            data: seabios.bytes().to_vec(),
            artifact_id: Some("seabios".into()),
            writable: false,
            executable: true,
            tag: Some("seabios firmware".into()),
        });

        if let Some(v) = vgabios {
            memory.push(MemorySegment {
                guest_pa: VGABIOS_LOAD_ADDR as u64,
                data: v.bytes().to_vec(),
                artifact_id: Some("vgabios".into()),
                writable: false,
                executable: true,
                tag: Some("VGA BIOS option ROM".into()),
            });
        }

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.machine_profile_id.clone(),
            entry_point_description: format!(
                "seabios: reset vector at 0xF000:0xFFF0 (linear 0xFFFF0), \
                 firmware loaded at 0x{:05x}",
                seabios_load_addr,
            ),
            notes: vec![
                format!(
                    "seabios {} bytes loaded at 0x{:05x}..0x{:05x}",
                    seabios.len(),
                    seabios_load_addr,
                    LOW_MEM_TOP,
                ),
                if let Some(v) = vgabios {
                    format!(
                        "vgabios {} bytes loaded at 0x{:05x}",
                        v.len(),
                        VGABIOS_LOAD_ADDR
                    )
                } else {
                    "no vgabios provided".into()
                },
            ],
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

    fn seabios_artifact(size: usize) -> BootArtifact {
        BootArtifact {
            artifact_id: "seabios".into(),
            artifact_type: ArtifactType::FirmwareImage,
            source: ArtifactSource::Bytes(vec![0xCCu8; size]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn make_request(artifacts: Vec<BootArtifact>) -> BootRequest {
        BootRequest {
            machine_profile_id: "legacy-pc-v1".into(),
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig {
                guest_memory_bytes: 64 * 1024 * 1024,
                cmdline: String::new(),
            },
            capabilities: CapabilitySet {
                artifact_read: true,
                storage_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
        }
    }

    #[test]
    fn metadata_advertises_legacy_pc_profile() {
        let p = SeabiosProvider::new();
        let m = p.metadata();
        assert_eq!(m.provider_id, "seabios-v1");
        assert!(m.supported_profiles.contains(&"legacy-pc-v1"));
        assert!(m.required_capabilities.storage_read);
    }

    #[test]
    fn validate_passes_with_seabios_only() {
        let p = SeabiosProvider::new();
        let req = make_request(vec![seabios_artifact(64 * 1024)]);
        assert!(p.validate(&req).ok);
    }

    #[test]
    fn validate_rejects_missing_seabios_artifact() {
        let p = SeabiosProvider::new();
        let req = make_request(vec![]);
        let v = p.validate(&req);
        assert!(!v.ok);
        assert!(v.messages[0].message.contains("seabios"));
    }

    #[test]
    fn prepare_loads_firmware_at_top_of_low_mem() {
        let p = SeabiosProvider::new();
        let size = 0x20000; // 128 KiB
        let req = make_request(vec![seabios_artifact(size)]);
        let stage = p.prepare(&req).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                assert_eq!(handoff.memory.len(), 1); // no vgabios in this request
                assert_eq!(handoff.memory[0].guest_pa, (LOW_MEM_TOP - size as u32) as u64);
                assert!(matches!(handoff.cpu, CpuStartState::Reset));
            }
            BootStageResult::Chain(_) => panic!("seabios should never return Chain"),
        }
    }

    #[test]
    fn prepare_rejects_oversized_firmware() {
        let p = SeabiosProvider::new();
        // 2 MiB image is bigger than the 1 MiB low-memory window.
        let req = make_request(vec![seabios_artifact(0x20_0000)]);
        let result = p.prepare(&req);
        assert!(matches!(result, Err(BootError::ProviderPreparationFailed(_))));
    }
}
