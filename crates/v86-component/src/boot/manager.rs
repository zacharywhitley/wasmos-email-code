//! Boot manager — top-level orchestration of provider lookup,
//! validation, preparation, and chaining.
//!
//! v1 deliberately uses a compile-time `match` on `provider_id`
//! rather than a runtime registry.  Until we have more than one
//! provider, the registry adds complexity without delivering value.
//! When the second provider lands (SeaBIOS adapter — §22.12 step 5)
//! we'll grow this into a proper `HashMap<&'static str, Box<dyn
//! BootProvider>>`.
//!
//! Chaining (§22.9): if a provider returns `BootStageResult::Chain`,
//! the manager validates the next stage's policy and dispatches to
//! the next provider.  v1 has no providers that chain, so the chain
//! arm is a clearly-marked TODO that returns an error.

use std::time::Instant;

use super::linux_direct::{LinuxDirectProvider, PROVIDER_ID as LINUX_DIRECT_ID};
use super::pcitest::{PciTestProvider, PROVIDER_ID as PCITEST_ID};
use super::provider::BootProvider;
use super::seabios::{SeabiosProvider, PROVIDER_ID as SEABIOS_ID};
use super::test_payload::{TestPayloadProvider, PROVIDER_ID as TEST_PAYLOAD_ID};
use super::types::{
    BootDiagnostics, BootError, BootHandoff, BootPhase, BootPhaseRecord, BootRequest,
    BootStageResult, CapabilitySet, ProviderMetadata, ResolvedArtifactRecord, TimedCheckpoint,
};

/// Run a boot request to completion.  Always returns a populated
/// `BootDiagnostics` alongside the result so callers can inspect
/// what happened on both success and failure.
pub fn run(request: &BootRequest) -> (Result<BootHandoff, BootError>, BootDiagnostics) {
    let mut diag = Diagnostics::new(request);
    let result = run_inner(request, &mut diag);
    (result, diag.finish())
}

fn run_inner(
    request: &BootRequest,
    diag: &mut Diagnostics,
) -> Result<BootHandoff, BootError> {
    diag.record_phase(BootPhase::Configured, None);

    // Step 1: locate the provider.
    let provider = lookup_provider(&request.provider_id).inspect_err(|e| {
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

    // Step 5: handle the result.  v1 only Final; chaining is TODO.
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
        BootStageResult::Chain(_next) => {
            let err = BootError::Unsupported(
                "provider chaining is not implemented in v1 — \
                 no current provider returns BootStageResult::Chain"
                    .into(),
            );
            diag.record_error(&err);
            Err(err)
        }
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


/// Compile-time provider lookup.  Returns a boxed `BootProvider`
/// because the trait isn't object-safe-friendly to return as a
/// reference (no inherent state to borrow from), and because the
/// future runtime registry will return boxed providers.
fn lookup_provider(provider_id: &str) -> Result<Box<dyn BootProvider>, BootError> {
    match provider_id {
        LINUX_DIRECT_ID => Ok(Box::new(LinuxDirectProvider::new())),
        SEABIOS_ID => Ok(Box::new(SeabiosProvider::new())),
        TEST_PAYLOAD_ID => Ok(Box::new(TestPayloadProvider::new())),
        PCITEST_ID => Ok(Box::new(PciTestProvider::new())),
        other => Err(BootError::Unsupported(format!(
            "unknown boot provider {:?} (known: {}, {}, {}, {})",
            other, LINUX_DIRECT_ID, SEABIOS_ID, TEST_PAYLOAD_ID, PCITEST_ID,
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
    fn lookup_recognises_all_four_provider_ids() {
        for id in [LINUX_DIRECT_ID, SEABIOS_ID, TEST_PAYLOAD_ID, PCITEST_ID] {
            assert!(lookup_provider(id).is_ok(), "lookup failed for {}", id);
        }
    }

    #[test]
    fn lookup_rejects_unknown_provider_id() {
        match lookup_provider("not-a-real-provider") {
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
}
