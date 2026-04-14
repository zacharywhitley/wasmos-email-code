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

/// Top of the low-memory F-segment alias where the BIOS is shadowed
/// in RAM.  Real hardware maps the BIOS ROM at BOTH the top of the
/// low 1 MiB window AND near the top of the 32-bit address space —
/// the chipset aliases the same physical ROM at both locations.
/// SeaBIOS relies on this: its reset vector lives in the high copy,
/// but its data / tables / real-mode entry points live in the low
/// copy accessed via CS=0xF000 segment-relative addressing.
const LOW_MEM_TOP: u32 = 0x10_0000;

/// Base of the high-memory firmware window.  A 128 KiB SeaBIOS image
/// lives at 0xFFFE0000..0x100000000, so the reset vector at linear
/// 0xFFFFFFF0 falls at offset 0x1FFF0 inside the image.
const FIRMWARE_WINDOW_BASE: u32 = 0xFFFE_0000;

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
        // F-segment shadow: same image loaded so its top aligns with
        // 0x100000.  SeaBIOS uses this via CS=0xF000 real-mode accesses.
        let shadow_load_addr = LOW_MEM_TOP - seabios.len() as u32;
        // Firmware window: same image loaded so its top aligns with
        // 0x100000000.  CPU reset vector at 0xFFFFFFF0 lands inside.
        let firmware_base =
            (0x1_0000_0000_u64 - seabios.len() as u64) as u32;

        // VGA BIOS is optional but conventional — most SeaBIOS builds
        // expect it.  We accept its absence (firmware will skip the
        // text console init) but warn.
        let vgabios = req.artifact("vgabios");
        if let Some(v) = vgabios {
            verify_artifact_type(v, ArtifactType::FirmwareImage)?;
        }

        let mut memory: Vec<MemorySegment> = Vec::new();

        // (1) High firmware window — chipset-style ROM mapping at the
        // top of the 32-bit address space.  This is where the reset
        // vector at 0xFFFFFFF0 lives; IBM-PC boot starts here.
        memory.push(MemorySegment {
            guest_pa: firmware_base as u64,
            data: seabios.bytes().to_vec(),
            artifact_id: Some("seabios".into()),
            writable: false,
            executable: true,
            tag: Some("seabios firmware (ROM window)".into()),
        });

        // (2) Low F-segment shadow — aliased copy in RAM for the
        // segment-relative accesses SeaBIOS does after it reloads CS.
        memory.push(MemorySegment {
            guest_pa: shadow_load_addr as u64,
            data: seabios.bytes().to_vec(),
            artifact_id: Some("seabios".into()),
            writable: false,
            executable: true,
            tag: Some("seabios F-segment shadow".into()),
        });

        // (3) VGA BIOS at the canonical 0xC0000 ISA video ROM window.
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
            machine_profile_id: req.profile_id.to_string(),
            entry_point_description: format!(
                "seabios: reset vector 0xFFFFFFF0 inside ROM window at \
                 0x{:08x}; F-segment shadow at 0x{:05x}",
                firmware_base, shadow_load_addr,
            ),
            notes: vec![
                format!(
                    "seabios {} bytes mapped at 0x{:08x}..0x100000000 (ROM) \
                     and 0x{:05x}..0x{:05x} (F-seg shadow)",
                    seabios.len(),
                    firmware_base,
                    shadow_load_addr,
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
            profile_id: "legacy-pc-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig {
                cmdline: String::new(),
            },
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
    fn prepare_maps_firmware_as_rom_window_plus_shadow() {
        let p = SeabiosProvider::new();
        let size = 0x20000; // 128 KiB
        let req = make_request(vec![seabios_artifact(size)]);
        let stage = p.prepare(&req).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                // No vgabios in this request: two segments (ROM window +
                // F-segment shadow).
                assert_eq!(handoff.memory.len(), 2);
                // High ROM window at 0x100000000 - 0x20000 = 0xFFFE0000.
                let rom = handoff
                    .memory
                    .iter()
                    .find(|s| s.guest_pa == 0xFFFE_0000)
                    .expect("ROM window segment");
                assert_eq!(rom.data.len(), size);
                // Low F-segment shadow at 0x100000 - 0x20000 = 0xE0000.
                let shadow = handoff
                    .memory
                    .iter()
                    .find(|s| s.guest_pa == (LOW_MEM_TOP - size as u32) as u64)
                    .expect("F-seg shadow segment");
                assert_eq!(shadow.data.len(), size);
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
