//! Boot manager — top-level orchestration of provider lookup,
//! validation, preparation, and chaining.
//!
//! Provider lookup is a function-pointer parameter rather than a
//! global registry.  Production code calls [`run`] which uses the
//! built-in [`default_lookup`]; tests inject their own via
//! [`run_with_lookup`] to exercise chain behavior without polluting
//! the production provider list.
//!
//! Chaining (§22.9): if a provider returns `BootStageResult::Chain`,
//! the manager synthesizes a fresh `BootRequest` from the
//! `NextStageRequest` payload, reruns the full validation /
//! preparation pipeline against the next provider, and counts hops.
//! Hop counting is enforced by [`MAX_CHAIN_HOPS`] to prevent
//! pathological loops.  The first stage is hop 0; a linux kernel
//! loaded via `ipxe -> seabios -> linux` would reach hop 2.

use std::time::Instant;

use super::ipxe_script::{IpxeScriptProvider, PROVIDER_ID as IPXE_SCRIPT_ID};
use super::linux_direct::{LinuxDirectProvider, PROVIDER_ID as LINUX_DIRECT_ID};
use super::ovmf::{OvmfProvider, PROVIDER_ID as OVMF_ID};
use super::pcitest::{PciTestProvider, PROVIDER_ID as PCITEST_ID};
use super::provider::BootProvider;
use super::seabios::{SeabiosProvider, PROVIDER_ID as SEABIOS_ID};
use super::test_payload::{TestPayloadProvider, PROVIDER_ID as TEST_PAYLOAD_ID};
use super::types::{
    BootConfig, BootDiagnostics, BootError, BootHandoff, BootPhase, BootPhaseRecord, BootRequest,
    BootStageResult, CapabilitySet, NextStageRequest, ProviderMetadata, ResolvedArtifactRecord,
    TimedCheckpoint,
};

/// Maximum depth for `BootStageResult::Chain` dispatch.  Deep chains
/// are pathological (`ipxe -> seabios -> linux` is only 2 hops); a
/// limit of 4 leaves headroom for future layered boot flows while
/// still catching loops fast.
pub const MAX_CHAIN_HOPS: u32 = 4;

/// Signature of a provider lookup function.  Returns a freshly-boxed
/// provider, or a `BootError::Unsupported` for an unknown id.  The
/// production implementation is [`default_lookup`]; tests can pass
/// their own to register synthetic providers.
pub type ProviderLookup = fn(&str) -> Result<Box<dyn super::provider::BootProvider>, BootError>;

/// Run a boot request to completion using the built-in provider
/// registry.  Always returns a populated `BootDiagnostics` alongside
/// the result so callers can inspect what happened on both success
/// and failure.
pub fn run(request: &BootRequest) -> (Result<BootHandoff, BootError>, BootDiagnostics) {
    run_with_lookup(request, default_lookup)
}

/// Run a boot request using a caller-supplied lookup.  Exists so the
/// test suite can register synthetic chaining providers without
/// adding them to the production `default_lookup` arms.
pub fn run_with_lookup(
    request: &BootRequest,
    lookup: ProviderLookup,
) -> (Result<BootHandoff, BootError>, BootDiagnostics) {
    let mut diag = Diagnostics::new(request);
    let result = run_stage(request, &mut diag, lookup, 0);
    (result, diag.finish())
}

/// Run one pipeline stage: locate the provider, validate, prepare,
/// then either return the final handoff or recurse on the next stage.
/// `hop` is the zero-indexed depth within a chain; the top-level
/// caller passes 0.
fn run_stage(
    request: &BootRequest,
    diag: &mut Diagnostics,
    lookup: ProviderLookup,
    hop: u32,
) -> Result<BootHandoff, BootError> {
    diag.record_phase(
        BootPhase::Configured,
        if hop == 0 {
            None
        } else {
            Some(format!(
                "chain hop {}: provider={} profile={}",
                hop, request.provider_id, request.machine_profile.id,
            ))
        },
    );

    // Step 1: locate the provider.
    let provider = lookup(&request.provider_id).inspect_err(|e| {
        diag.record_error(e);
    })?;

    // Step 2: metadata-driven compatibility checks.  These run BEFORE
    // provider.validate() so providers don't have to repeat profile
    // / capability boilerplate in their own validation logic.
    let metadata = provider.metadata();
    check_profile_supported(&metadata, request).inspect_err(|e| diag.record_error(e))?;
    check_capabilities_satisfied(&metadata, request).inspect_err(|e| diag.record_error(e))?;

    // Step 3: provider-specific validation (artifact presence, format
    // sanity, anything the provider needs beyond the metadata layer).
    let validation = provider.validate(request);
    if !validation.ok {
        let messages: Vec<String> = validation
            .messages
            .iter()
            .map(|m| m.message.clone())
            .collect();
        let err = BootError::ConfigurationError(messages.join("; "));
        diag.record_error(&err);
        return Err(err);
    }
    diag.record_phase(BootPhase::Validated, None);

    // Step 3: catalog resolved artifacts (the resolver has already
    // populated each as ArtifactSource::Bytes — we just record the
    // sizes).
    for a in &request.artifacts {
        diag.inner.artifacts.push(ResolvedArtifactRecord {
            artifact_id: a.artifact_id.clone(),
            artifact_type: a.artifact_type,
            size: a.bytes().len(),
            hash: a.content_hash.clone(),
        });
    }
    diag.record_phase(BootPhase::ArtifactsResolved, None);

    // Step 4: prepare.
    diag.record_phase(BootPhase::Preparing, None);
    let stage = provider.prepare(request).inspect_err(|e| {
        diag.record_error(e);
    })?;

    // Step 5: handle the result.
    match stage {
        BootStageResult::Final(handoff) => {
            diag.record_phase(
                BootPhase::HandoffReady,
                Some(format!(
                    "{} memory segments, entry={}",
                    handoff.memory.len(),
                    handoff.metadata.entry_point_description,
                )),
            );
            // Merge the provider's report into the diagnostics.
            let report = provider.report();
            diag.inner.warnings.extend(report.warnings);
            diag.inner.notes.extend(report.notes);
            Ok(handoff)
        }
        BootStageResult::Chain(next) => {
            // Drain the current provider's report before we drop it
            // — chained stages are still part of the same boot and
            // their warnings belong in the top-level diagnostics.
            let report = provider.report();
            diag.inner.warnings.extend(report.warnings);
            diag.inner.notes.extend(report.notes);
            drop(provider);

            if hop + 1 > MAX_CHAIN_HOPS {
                let err = BootError::ChainHopLimitExceeded { limit: MAX_CHAIN_HOPS };
                diag.record_error(&err);
                return Err(err);
            }

            let next_request = build_chained_request(request, next);
            run_stage(&next_request, diag, lookup, hop + 1)
        }
    }
}

/// Synthesize the next-stage `BootRequest` from the predecessor's
/// request plus the `NextStageRequest` the provider handed us.
/// Capabilities, fallback policy, and determinism are *inherited*
/// from the parent — chained stages never get more authority than
/// what the control plane granted up front.
fn build_chained_request(parent: &BootRequest, next: NextStageRequest) -> BootRequest {
    BootRequest {
        machine_profile: next.machine_profile,
        provider_id: next.provider_id,
        artifacts: next.artifacts,
        config: BootConfig { cmdline: next.config.cmdline },
        capabilities: parent.capabilities,
        fallback_policy: parent.fallback_policy,
        determinism: parent.determinism,
    }
}

/// Confirm that the provider's metadata declares support for the
/// machine profile in the request.
fn check_profile_supported(
    metadata: &ProviderMetadata,
    request: &BootRequest,
) -> Result<(), BootError> {
    if metadata
        .supported_profiles
        .iter()
        .any(|p| *p == request.machine_profile.id)
    {
        Ok(())
    } else {
        Err(BootError::ProfileIncompatibility(format!(
            "provider {:?} does not support machine profile {:?} \
             (supported: {:?})",
            metadata.provider_id, request.machine_profile.id, metadata.supported_profiles,
        )))
    }
}

/// Confirm that the request's capability set is a superset of every
/// capability the provider's metadata says it needs.  In v1 the
/// CapabilitySet is just a record of bools, so the check is
/// field-wise.  Future revisions will replace these with typed
/// handles for per-artifact least-privilege.
fn check_capabilities_satisfied(
    metadata: &ProviderMetadata,
    request: &BootRequest,
) -> Result<(), BootError> {
    let need = &metadata.required_capabilities;
    let have = &request.capabilities;
    let missing = missing_capabilities(need, have);
    if missing.is_empty() {
        Ok(())
    } else {
        Err(BootError::CapabilityDenied(format!(
            "provider {:?} requires capabilities the request did not grant: {}",
            metadata.provider_id,
            missing.join(", "),
        )))
    }
}

fn missing_capabilities(need: &CapabilitySet, have: &CapabilitySet) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if need.artifact_read && !have.artifact_read {
        missing.push("artifact_read");
    }
    if need.storage_read && !have.storage_read {
        missing.push("storage_read");
    }
    if need.storage_write && !have.storage_write {
        missing.push("storage_write");
    }
    if need.network_read && !have.network_read {
        missing.push("network_read");
    }
    if need.network_write && !have.network_write {
        missing.push("network_write");
    }
    if need.persistent_vars && !have.persistent_vars {
        missing.push("persistent_vars");
    }
    missing
}

/// Convenience: print the human-readable parts of a diagnostics
/// record to stderr.  Used by main.rs's `run_boot_or_exit` instead
/// of the manager poking eprintln directly.  Keeps the manager
/// substrate-agnostic and the I/O shape decided by the caller.
pub fn log_diagnostics(diag: &BootDiagnostics) {
    eprintln!(
        "v86 boot: provider={} profile={}",
        diag.provider_id, diag.machine_profile_id,
    );
    for ph in &diag.phases {
        match &ph.note {
            Some(n) => eprintln!(
                "v86 boot: [{:>4} ms] {:?} — {}",
                ph.at.as_millis(),
                ph.phase,
                n,
            ),
            None => eprintln!(
                "v86 boot: [{:>4} ms] {:?}",
                ph.at.as_millis(),
                ph.phase,
            ),
        }
    }
    for a in &diag.artifacts {
        eprintln!(
            "v86 boot:   artifact {} ({:?}) {} bytes",
            a.artifact_id, a.artifact_type, a.size,
        );
    }
    for w in &diag.warnings {
        eprintln!("v86 boot:   warning: {}", w);
    }
    for e in &diag.errors {
        eprintln!("v86 boot:   error: {}", e);
    }
}

// ---- internal builder ------------------------------------------------------

struct Diagnostics {
    started: Instant,
    inner: BootDiagnostics,
}

impl Diagnostics {
    fn new(request: &BootRequest) -> Self {
        let mut inner = BootDiagnostics::default();
        inner.provider_id = request.provider_id.clone();
        inner.machine_profile_id = request.machine_profile.id.to_string();
        Self {
            started: Instant::now(),
            inner,
        }
    }

    fn record_phase(&mut self, phase: BootPhase, note: Option<String>) {
        let at = self.started.elapsed();
        self.inner
            .timeline
            .push(TimedCheckpoint { label: format!("{:?}", phase), at });
        self.inner.phases.push(BootPhaseRecord { phase, at, note });
    }

    fn record_error(&mut self, err: &BootError) {
        self.inner.errors.push(err.clone());
        self.record_phase(BootPhase::Failed, Some(format!("{}", err)));
    }

    fn finish(mut self) -> BootDiagnostics {
        self.inner.timeline.push(TimedCheckpoint {
            label: "manager.run finished".into(),
            at: self.started.elapsed(),
        });
        self.inner
    }
}


/// Production provider lookup.  Matches the four compiled-in
/// providers.  Additional providers are added here as they land; the
/// function pointer shape lets tests register synthetic providers
/// without editing this match.
pub fn default_lookup(provider_id: &str) -> Result<Box<dyn BootProvider>, BootError> {
    match provider_id {
        LINUX_DIRECT_ID => Ok(Box::new(LinuxDirectProvider::new())),
        SEABIOS_ID => Ok(Box::new(SeabiosProvider::new())),
        OVMF_ID => Ok(Box::new(OvmfProvider::new())),
        IPXE_SCRIPT_ID => Ok(Box::new(IpxeScriptProvider::new())),
        TEST_PAYLOAD_ID => Ok(Box::new(TestPayloadProvider::new())),
        PCITEST_ID => Ok(Box::new(PciTestProvider::new())),
        other => Err(BootError::Unsupported(format!(
            "unknown boot provider {:?} (known: {}, {}, {}, {}, {}, {})",
            other, LINUX_DIRECT_ID, SEABIOS_ID, OVMF_ID, IPXE_SCRIPT_ID,
            TEST_PAYLOAD_ID, PCITEST_ID,
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::types::{
        ArtifactSource, ArtifactType, BootArtifact, BootConfig, CapabilitySet, DeterminismMode,
        FallbackPolicy, MachineProfile, TrustState,
    };

    #[test]
    fn lookup_recognises_all_six_provider_ids() {
        for id in [
            LINUX_DIRECT_ID,
            SEABIOS_ID,
            OVMF_ID,
            IPXE_SCRIPT_ID,
            TEST_PAYLOAD_ID,
            PCITEST_ID,
        ] {
            assert!(default_lookup(id).is_ok(), "lookup failed for {}", id);
        }
    }

    #[test]
    fn lookup_rejects_unknown_provider_id() {
        match default_lookup("not-a-real-provider") {
            Err(BootError::Unsupported(_)) => {}
            other => panic!(
                "expected BootError::Unsupported, got Ok or different error variant: {}",
                other.is_ok()
            ),
        }
    }

    fn build_pcitest_request() -> BootRequest {
        BootRequest {
            machine_profile: MachineProfile::pcitest_v1(),
            provider_id: PCITEST_ID.into(),
            artifacts: vec![
                BootArtifact {
                    artifact_id: "payload".into(),
                    artifact_type: ArtifactType::ConfigBlob,
                    source: ArtifactSource::Bytes(vec![0; 44]),
                    content_hash: None,
                    format_hint: None,
                    trust_state: TrustState::Verified,
                },
                BootArtifact {
                    artifact_id: "reset_jump".into(),
                    artifact_type: ArtifactType::ConfigBlob,
                    source: ArtifactSource::Bytes(vec![0xEA; 5]),
                    content_hash: None,
                    format_hint: None,
                    trust_state: TrustState::Verified,
                },
            ],
            config: BootConfig::default(),
            capabilities: CapabilitySet {
                artifact_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::Strict,
        }
    }

    #[test]
    fn run_succeeds_for_well_formed_pcitest_request() {
        let (result, diag) = run(&build_pcitest_request());
        assert!(result.is_ok(), "run failed: {:?}", result.err());
        assert!(diag
            .phases
            .iter()
            .any(|p| p.phase == BootPhase::HandoffReady));
        assert_eq!(diag.artifacts.len(), 2);
    }

    #[test]
    fn run_rejects_unsupported_profile_via_metadata_check() {
        let mut req = build_pcitest_request();
        // Swap in a profile whose id pcitest-v1 doesn't advertise support for.
        req.machine_profile = MachineProfile::linux_direct_v1();
        let (result, diag) = run(&req);
        assert!(matches!(result, Err(BootError::ProfileIncompatibility(_))));
        // The Validated phase should NOT have been recorded — we
        // failed before that.
        assert!(!diag.phases.iter().any(|p| p.phase == BootPhase::Validated));
    }

    #[test]
    fn run_rejects_missing_capability_via_metadata_check() {
        let mut req = build_pcitest_request();
        req.capabilities.artifact_read = false;
        let (result, diag) = run(&req);
        match result {
            Err(BootError::CapabilityDenied(msg)) => assert!(msg.contains("artifact_read")),
            other => panic!("expected CapabilityDenied, got {:?}", other),
        }
        assert!(diag.errors.iter().any(|e| matches!(e, BootError::CapabilityDenied(_))));
    }

    #[test]
    fn run_rejects_unknown_provider_id() {
        let mut req = build_pcitest_request();
        req.provider_id = "not-real".into();
        let (result, _diag) = run(&req);
        assert!(matches!(result, Err(BootError::Unsupported(_))));
    }

    // ---- chain tests -------------------------------------------------------
    //
    // Synthetic providers that exercise BootStageResult::Chain without
    // polluting the production default_lookup.  The shape models the
    // eventual iPXE -> SeaBIOS -> Linux path: a first-stage provider
    // hands the manager a NextStageRequest, and the manager re-runs
    // the full validate/prepare pipeline against the second provider.

    use crate::boot::provider::BootProvider;
    use crate::boot::types::{
        BootHandoff, BootMetadata, BootReport, BootStageResult, CpuStartState, MemorySegment,
        NextStageRequest, ProviderMetadata, ValidationResult,
    };

    const STAGE_ALPHA_ID: &str = "test-stage-alpha";
    const STAGE_BETA_ID: &str = "test-stage-beta";
    const LOOP_ID: &str = "test-loop";

    /// Returns Chain(beta).  Profile: test-payload-v1 (so the
    /// manager-side metadata check passes trivially).
    struct StageAlphaProvider;
    impl BootProvider for StageAlphaProvider {
        fn metadata(&self) -> ProviderMetadata {
            ProviderMetadata {
                provider_id: STAGE_ALPHA_ID,
                provider_version: "test",
                supported_profiles: &["test-payload-v1"],
                required_artifact_types: &[],
                required_capabilities: CapabilitySet {
                    artifact_read: true,
                    ..CapabilitySet::default()
                },
            }
        }
        fn validate(&self, _req: &BootRequest) -> ValidationResult {
            ValidationResult::pass()
        }
        fn prepare(&self, _req: &BootRequest) -> Result<BootStageResult, BootError> {
            Ok(BootStageResult::Chain(NextStageRequest {
                provider_id: STAGE_BETA_ID.into(),
                machine_profile: MachineProfile::test_payload_v1(),
                artifacts: vec![],
                config: BootConfig::default(),
            }))
        }
        fn report(&self) -> BootReport {
            BootReport {
                provider_id: STAGE_ALPHA_ID.into(),
                warnings: vec!["alpha warn".into()],
                notes: vec![],
            }
        }
    }

    /// Returns Final(handoff with one dummy segment).
    struct StageBetaProvider;
    impl BootProvider for StageBetaProvider {
        fn metadata(&self) -> ProviderMetadata {
            ProviderMetadata {
                provider_id: STAGE_BETA_ID,
                provider_version: "test",
                supported_profiles: &["test-payload-v1"],
                required_artifact_types: &[],
                required_capabilities: CapabilitySet {
                    artifact_read: true,
                    ..CapabilitySet::default()
                },
            }
        }
        fn validate(&self, _req: &BootRequest) -> ValidationResult {
            ValidationResult::pass()
        }
        fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError> {
            Ok(BootStageResult::Final(BootHandoff {
                cpu: CpuStartState::Reset,
                memory: vec![MemorySegment {
                    guest_pa: 0xF_FFF0,
                    data: vec![0xCC; 16],
                    artifact_id: None,
                    writable: false,
                    executable: true,
                    tag: Some("stage-beta".into()),
                }],
                metadata: BootMetadata {
                    provider_id: STAGE_BETA_ID.into(),
                    machine_profile_id: req.machine_profile.id.into(),
                    entry_point_description: "stage-beta final".into(),
                    notes: vec![],
                },
                next_stage: None,
            }))
        }
        fn report(&self) -> BootReport {
            BootReport::default()
        }
    }

    /// Always chains to itself — exercises the hop limit.
    struct LoopProvider;
    impl BootProvider for LoopProvider {
        fn metadata(&self) -> ProviderMetadata {
            ProviderMetadata {
                provider_id: LOOP_ID,
                provider_version: "test",
                supported_profiles: &["test-payload-v1"],
                required_artifact_types: &[],
                required_capabilities: CapabilitySet {
                    artifact_read: true,
                    ..CapabilitySet::default()
                },
            }
        }
        fn validate(&self, _req: &BootRequest) -> ValidationResult {
            ValidationResult::pass()
        }
        fn prepare(&self, _req: &BootRequest) -> Result<BootStageResult, BootError> {
            Ok(BootStageResult::Chain(NextStageRequest {
                provider_id: LOOP_ID.into(),
                machine_profile: MachineProfile::test_payload_v1(),
                artifacts: vec![],
                config: BootConfig::default(),
            }))
        }
        fn report(&self) -> BootReport {
            BootReport::default()
        }
    }

    fn test_lookup(id: &str) -> Result<Box<dyn BootProvider>, BootError> {
        match id {
            STAGE_ALPHA_ID => Ok(Box::new(StageAlphaProvider)),
            STAGE_BETA_ID => Ok(Box::new(StageBetaProvider)),
            LOOP_ID => Ok(Box::new(LoopProvider)),
            other => Err(BootError::Unsupported(format!(
                "unknown test provider {:?}",
                other
            ))),
        }
    }

    fn chain_request(provider_id: &str) -> BootRequest {
        BootRequest {
            machine_profile: MachineProfile::test_payload_v1(),
            provider_id: provider_id.into(),
            artifacts: vec![],
            config: BootConfig::default(),
            capabilities: CapabilitySet {
                artifact_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
        }
    }

    #[test]
    fn chain_dispatches_alpha_to_beta() {
        let (result, diag) = run_with_lookup(&chain_request(STAGE_ALPHA_ID), test_lookup);
        let handoff = result.expect("chain should reach a Final handoff");
        assert_eq!(handoff.metadata.provider_id, STAGE_BETA_ID);

        // Two Configured records: hop 0 (alpha) and hop 1 (beta).
        let configured = diag
            .phases
            .iter()
            .filter(|p| p.phase == BootPhase::Configured)
            .count();
        assert_eq!(configured, 2, "expected two Configured hops, got {}", configured);

        // Alpha's warning should have been preserved in the rolled-up diagnostics.
        assert!(diag.warnings.iter().any(|w| w == "alpha warn"));

        // HandoffReady must fire exactly once — only the final stage.
        let handoff_ready = diag
            .phases
            .iter()
            .filter(|p| p.phase == BootPhase::HandoffReady)
            .count();
        assert_eq!(handoff_ready, 1);
    }

    #[test]
    fn chain_hop_limit_stops_runaway_loops() {
        let (result, diag) = run_with_lookup(&chain_request(LOOP_ID), test_lookup);
        match result {
            Err(BootError::ChainHopLimitExceeded { limit }) => {
                assert_eq!(limit, MAX_CHAIN_HOPS);
            }
            other => panic!("expected ChainHopLimitExceeded, got {:?}", other),
        }
        // Exactly MAX_CHAIN_HOPS + 1 Configured records: one per hop
        // up to and including the hop that overflows.
        let configured = diag
            .phases
            .iter()
            .filter(|p| p.phase == BootPhase::Configured)
            .count();
        assert_eq!(configured as u32, MAX_CHAIN_HOPS + 1);
    }

    #[test]
    fn chain_rejects_unknown_next_stage_provider() {
        // Alpha chains to beta, but we give it a lookup that only
        // knows alpha — so the second-stage lookup must fail with
        // Unsupported.
        fn alpha_only(id: &str) -> Result<Box<dyn BootProvider>, BootError> {
            match id {
                STAGE_ALPHA_ID => Ok(Box::new(StageAlphaProvider)),
                other => Err(BootError::Unsupported(format!("unknown {}", other))),
            }
        }
        let (result, _diag) = run_with_lookup(&chain_request(STAGE_ALPHA_ID), alpha_only);
        assert!(matches!(result, Err(BootError::Unsupported(_))));
    }
}
