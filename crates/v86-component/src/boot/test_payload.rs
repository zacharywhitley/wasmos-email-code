#![allow(dead_code)]
//! Test payload provider — the smallest possible reference provider.
//!
//! Wraps a hand-assembled real-mode payload in a 64 KiB firmware
//! window at 0xFFFF0000..0x100000000 so the CPU's reset vector
//! (linear 0xFFFFFFF0) lands inside it and a short backward near
//! jump hands control to the caller's payload at IP 0x0000.  CPU
//! starts at v86's IBM-PC-standard reset defaults (CS base =
//! 0xFFFF0000).

use super::provider::BootProvider;
use super::types::{
    ArtifactType, BootError, BootHandoff, BootMetadata, BootReport, BootRequest, BootStageResult,
    CapabilitySet, CpuStartState, MemorySegment, ProviderMetadata, ValidationResult,
};

pub const PROVIDER_ID: &str = "test-payload-v1";
const SUPPORTED_PROFILES: &[&str] = &["test-payload-v1"];

pub struct TestPayloadProvider;

impl TestPayloadProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for TestPayloadProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BootProvider for TestPayloadProvider {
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
            return ValidationResult::fail("test-payload provider requires artifact id 'payload'");
        }
        ValidationResult::pass()
    }

    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
        let payload = req.artifact("payload").unwrap();
        let payload_bytes = payload.bytes();

        // Wrap the caller's payload in a 64 KiB firmware window at the
        // top of the 32-bit address space.  Payload sits at offset 0
        // (IP 0x0000 with CS.base = 0xFFFF0000); a 3-byte near jump at
        // offset 0xFFF0 (linear 0xFFFFFFF0, the reset vector) takes
        // the first-fetched CPU to the payload.  Padding is 0xCC
        // (int3) so any stray fetch into a gap is visibly broken.
        const WINDOW_BASE: u32 = 0xFFFF_0000;
        const WINDOW_SIZE: usize = 0x1_0000; // 64 KiB
        const RESET_OFFSET: usize = 0xFFF0; // linear 0xFFFFFFF0

        if payload_bytes.len() > RESET_OFFSET {
            return Err(BootError::ProviderPreparationFailed(format!(
                "test payload is {} bytes; must fit before the reset \
                 vector trampoline at offset 0x{:x}",
                payload_bytes.len(),
                RESET_OFFSET,
            )));
        }

        let mut window = vec![0xCC_u8; WINDOW_SIZE];
        window[..payload_bytes.len()].copy_from_slice(payload_bytes);

        // Near jump back to IP 0x0000 from IP 0xFFF3 (just past the
        // 3-byte `E9 0D 00` instruction): disp16 = 0x0000 - 0xFFF3 =
        // 0x000D (mod 0x10000).  Next IP = 0xFFF3 + 0x000D = 0x10000
        // → wraps to 0x0000.
        window[RESET_OFFSET] = 0xE9;
        window[RESET_OFFSET + 1] = 0x0D;
        window[RESET_OFFSET + 2] = 0x00;

        let memory = vec![MemorySegment {
            guest_pa: WINDOW_BASE as u64,
            data: window,
            artifact_id: Some("payload".into()),
            writable: false,
            executable: true,
            tag: Some("test payload ROM window".into()),
        }];

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.profile_id.to_string(),
            entry_point_description: format!(
                "test-payload: {} bytes at 0x{:08x} (IP 0x0000) via reset \
                 vector trampoline at 0x{:08x}",
                payload_bytes.len(),
                WINDOW_BASE,
                WINDOW_BASE + RESET_OFFSET as u32,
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

    fn payload_artifact() -> BootArtifact {
        BootArtifact {
            artifact_id: "payload".into(),
            artifact_type: ArtifactType::ConfigBlob,
            source: ArtifactSource::Bytes(vec![0xCC; 16]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        }
    }

    fn make_request(artifacts: Vec<BootArtifact>) -> BootRequest {
        BootRequest {
            profile_id: "test-payload-v1",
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
    fn validate_passes_with_payload() {
        let p = TestPayloadProvider::new();
        assert!(p.validate(&make_request(vec![payload_artifact()])).ok);
    }

    #[test]
    fn validate_rejects_missing_payload() {
        let p = TestPayloadProvider::new();
        assert!(!p.validate(&make_request(vec![])).ok);
    }

    #[test]
    fn prepare_wraps_payload_in_64kib_firmware_window() {
        let p = TestPayloadProvider::new();
        let stage = p.prepare(&make_request(vec![payload_artifact()])).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                assert_eq!(handoff.memory.len(), 1);
                let seg = &handoff.memory[0];
                assert_eq!(seg.guest_pa, 0xFFFF_0000);
                assert_eq!(seg.data.len(), 0x1_0000);
                // Payload at offset 0 (16 bytes of 0xCC in the test fixture).
                assert_eq!(&seg.data[..16], &[0xCC; 16]);
                // Near jump at offset 0xFFF0.
                assert_eq!(&seg.data[0xFFF0..0xFFF3], &[0xE9, 0x0D, 0x00]);
                assert!(matches!(handoff.cpu, CpuStartState::Reset));
            }
            _ => panic!("expected Final"),
        }
    }

    #[test]
    fn prepare_rejects_oversized_payload() {
        let p = TestPayloadProvider::new();
        let big = BootArtifact {
            artifact_id: "payload".into(),
            artifact_type: ArtifactType::ConfigBlob,
            source: ArtifactSource::Bytes(vec![0x90; 0xFFFF]),
            content_hash: None,
            format_hint: None,
            trust_state: TrustState::Verified,
        };
        let result = p.prepare(&make_request(vec![big]));
        assert!(matches!(result, Err(BootError::ProviderPreparationFailed(_))));
    }
}
