#![allow(dead_code)]
//! Test payload provider — the smallest possible reference provider.
//!
//! Loads a hand-assembled real-mode payload at the reset vector
//! (0xFFFF0).  CPU starts at v86's reset defaults; the payload runs
//! immediately because the reset vector points right at it.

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
        let load_addr = payload
            .format_hint
            .as_deref()
            .and_then(|s| s.strip_prefix("load_addr="))
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0xF_FFF0);

        let memory = vec![MemorySegment {
            guest_pa: load_addr as u64,
            data: payload.bytes().to_vec(),
            artifact_id: Some("payload".into()),
            writable: false,
            executable: true,
            tag: Some("test payload".into()),
        }];

        let metadata = BootMetadata {
            provider_id: PROVIDER_ID.into(),
            machine_profile_id: req.machine_profile.id.to_string(),
            entry_point_description: format!(
                "test-payload: {} bytes loaded at 0x{:08x} (CPU at v86 reset state)",
                payload.len(),
                load_addr,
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
        FallbackPolicy, MachineProfile, TrustState,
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
            machine_profile: MachineProfile::test_payload_v1(),
            provider_id: PROVIDER_ID.into(),
            artifacts,
            config: BootConfig::default(),
            capabilities: CapabilitySet { artifact_read: true, ..CapabilitySet::default() },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::Strict,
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
    fn prepare_returns_one_segment_at_reset_vector_by_default() {
        let p = TestPayloadProvider::new();
        let stage = p.prepare(&make_request(vec![payload_artifact()])).unwrap();
        match stage {
            BootStageResult::Final(handoff) => {
                assert_eq!(handoff.memory.len(), 1);
                assert_eq!(handoff.memory[0].guest_pa, 0xF_FFF0);
                assert!(matches!(handoff.cpu, CpuStartState::Reset));
            }
            _ => panic!("expected Final"),
        }
    }
}
