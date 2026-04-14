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
    BootStageResult, CapabilitySet, DeterminismMode, FallbackPolicy, NextStageRequest,
    ProviderMetadata, ResolvedArtifactRecord, TimedCheckpoint, TrustState,
};
use crate::profile::{
    types::{ProfileValidationRequest, ProfileValidationResult},
    validator::validate as validate_machine_profile,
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
///
/// If the primary provider fails at any phase BEFORE the handoff is
/// produced and `request.fallback_policy` is `TrySecondary`, the
/// pipeline retries once with the fallback provider id.  The retry
/// always uses `FallbackPolicy::Strict` so a failing fallback can't
/// trigger another fallback — no infinite loops.
pub fn run_with_lookup(
    request: &BootRequest,
    lookup: ProviderLookup,
) -> (Result<BootHandoff, BootError>, BootDiagnostics) {
    let mut diag = Diagnostics::new(request);
    let result = run_stage(request, &mut diag, lookup, 0);

    // Top-level fallback.  Only the initial dispatch is eligible;
    // chained stages inherit `Strict` via build_chained_request.
    let result = match (result, &request.fallback_policy) {
        (Err(primary_err), FallbackPolicy::TrySecondary { provider_id }) => {
            diag.inner.notes.push(format!(
                "primary provider {:?} failed ({}) — falling back to {:?}",
                request.provider_id, primary_err, provider_id,
            ));
            let mut fallback_request = request.clone();
            fallback_request.provider_id = provider_id.clone();
            fallback_request.fallback_policy = FallbackPolicy::Strict;
            run_stage(&fallback_request, &mut diag, lookup, 0)
        }
        (r, _) => r,
    };

    (result, diag.finish())
}

/// Reject artifacts that violate the request's trust + determinism
/// contract.  Runs once per stage before provider.validate() so
/// providers never see a `Rejected` or unhashed input they'd have
/// to re-check themselves.
fn check_trust_and_determinism(request: &BootRequest) -> Result<(), BootError> {
    let strict = matches!(request.determinism, DeterminismMode::Strict);
    let pinned = matches!(
        request.determinism,
        DeterminismMode::Pinned | DeterminismMode::Strict,
    );

    for a in &request.artifacts {
        if a.trust_state == TrustState::Rejected {
            return Err(BootError::ArtifactTrustFailure {
                artifact_id: a.artifact_id.clone(),
            });
        }
        if strict && a.trust_state != TrustState::Verified {
            return Err(BootError::ArtifactTrustFailure {
                artifact_id: a.artifact_id.clone(),
            });
        }
        if pinned && a.content_hash.is_none() {
            return Err(BootError::ConfigurationError(format!(
                "DeterminismMode::{:?} requires content_hash on every artifact, \
                 but '{}' has none",
                request.determinism, a.artifact_id,
            )));
        }
    }
    Ok(())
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
                hop, request.provider_id, request.profile_id,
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
    check_trust_and_determinism(request).inspect_err(|e| diag.record_error(e))?;
    // Step 2b: Machine Profile Component validation.  Runs the
    // new profile layer (`crate::profile`) against the caller's
    // `request.devices` list and surfaces the structured result
    // into diagnostics.  Fatal validation errors become
    // `BootError::ProfileIncompatibility` so the manager's
    // existing error path handles them uniformly; non-fatal
    // warnings flow into `diag.notes` so operators see
    // degraded-mode notices at run time.
    check_machine_profile_component(request, diag).inspect_err(|e| diag.record_error(e))?;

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
            // §19.3 measured boot hook.  Collect whatever the
            // provider wants to record — v1 default is empty so
            // most providers contribute nothing.
            diag.inner
                .measured_events
                .extend(provider.measured_boot_events(request));
            Ok(handoff)
        }
        BootStageResult::Chain(next) => {
            // Drain the current provider's report before we drop it
            // — chained stages are still part of the same boot and
            // their warnings belong in the top-level diagnostics.
            let report = provider.report();
            diag.inner.warnings.extend(report.warnings);
            diag.inner.notes.extend(report.notes);
            diag.inner
                .measured_events
                .extend(provider.measured_boot_events(request));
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
        profile_id: next.profile_id,
        profile_version: next.profile_version,
        guest_memory_bytes: next.guest_memory_bytes,
        provider_id: next.provider_id,
        artifacts: next.artifacts,
        config: BootConfig { cmdline: next.config.cmdline },
        capabilities: parent.capabilities,
        fallback_policy: parent.fallback_policy.clone(),
        determinism: parent.determinism,
        // Inherit the parent's device declarations — a chained
        // stage runs on the same assembled machine as its
        // parent (profile-intersection semantics from §18.4 of
        // the design doc).
        devices: parent.devices.clone(),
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
        .any(|p| *p == request.profile_id)
    {
        Ok(())
    } else {
        Err(BootError::ProfileIncompatibility(format!(
            "provider {:?} does not support machine profile {:?} \
             (supported: {:?})",
            metadata.provider_id, request.profile_id, metadata.supported_profiles,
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

/// Run the [`crate::profile`] Machine Profile Component validator
/// against the boot request.  This supplements the provider-side
/// [`check_profile_supported`] check: it validates that the
/// machine the request targets satisfies the declared profile's
/// required/optional device classes, firmware placement intent,
/// and minimum RAM.
///
/// The control plane populates [`BootRequest::devices`] directly
/// (e.g. `main.rs::devices_for_mode`) so the validator reads the
/// caller's assembly verbatim.
///
/// Non-fatal diagnostics (degraded-mode notices,
/// optional-class-absent, chain-transition) are appended to
/// `diag.notes` so the boot manager log reflects them alongside
/// the existing phase records.
fn check_machine_profile_component(
    request: &BootRequest,
    diag: &mut Diagnostics,
) -> Result<(), BootError> {
    // The boot provider id is a runtime `String` (it might come
    // from an iPXE script) so it's passed by clone.  Profile ids
    // are `&'static str` on the request and can flow through.
    let val_req = ProfileValidationRequest {
        profile_id: request.profile_id,
        profile_version: Some(request.profile_version),
        devices: request.devices.clone(),
        boot_provider: request.provider_id.clone(),
        declared_ram_bytes: request.guest_memory_bytes,
        chain_parent_profile: None,
    };
    let result: ProfileValidationResult = validate_machine_profile(&val_req);

    // Walk the result messages once, splitting them into:
    //   1. Non-fatal warnings — unconditionally surfaced as diag
    //      notes (degraded-allowed, optional-class-absent,
    //      chain-transition).
    //   2. `unsupported-provider` fatals — demoted to warnings
    //      because the legacy `check_profile_supported` already
    //      enforced provider-profile matching from the provider
    //      side (via `ProviderMetadata::supported_profiles`).
    //      The new validator's `supported_boot_providers` list is
    //      advisory in v1 while both checks coexist; promoting it
    //      to a hard gate would require the test-harness
    //      providers used in `boot::manager::tests` to be listed
    //      in every descriptor they exercise.  When Phase 5
    //      deletes the legacy check, this demotion comes out.
    //   3. Other fatals — collected into the BootError payload.
    let mut fatal_summary: Vec<String> = Vec::new();
    for msg in &result.messages {
        if !msg.fatal {
            diag.inner
                .notes
                .push(format!("profile[{}]: {}", msg.code, msg.message));
            continue;
        }
        if msg.code == "unsupported-provider" {
            diag.inner.notes.push(format!(
                "profile[unsupported-provider-demoted]: {} \
                 (enforced by legacy check_profile_supported instead)",
                msg.message,
            ));
            continue;
        }
        fatal_summary.push(format!("[{}] {}", msg.code, msg.message));
    }

    if !fatal_summary.is_empty() {
        return Err(BootError::ProfileIncompatibility(format!(
            "machine profile component rejected request for profile {}: {}",
            request.profile_id,
            fatal_summary.join("; "),
        )));
    }

    Ok(())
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
    for n in &diag.notes {
        eprintln!("v86 boot:   note: {}", n);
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
        inner.machine_profile_id = request.profile_id.to_string();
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
        FallbackPolicy, TrustState,
    };
    use crate::profile::DeviceClass;
    use crate::profile::DeviceDecl;

    /// Core device declarations: CPU + RAM + interrupt
    /// controller + timer.  Every v86 profile's required class
    /// list is a subset of this plus a few per-profile extras.
    fn core_devices() -> Vec<DeviceDecl> {
        vec![
            DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
            DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
            DeviceDecl::new(
                "pic",
                "i8259-pair",
                vec![DeviceClass::InterruptController],
            ),
            DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
            DeviceDecl::new("rtc", "mc146818", vec![DeviceClass::Rtc]),
        ]
    }

    fn pcitest_devices() -> Vec<DeviceDecl> {
        let mut v = core_devices();
        v.push(DeviceDecl::new(
            "pci-root",
            "pci-host",
            vec![DeviceClass::PciRoot],
        ));
        v
    }

    fn linux_direct_devices() -> Vec<DeviceDecl> {
        let mut v = core_devices();
        v.push(DeviceDecl::new(
            "uart-com1",
            "uart-16550",
            vec![DeviceClass::Console],
        ));
        v
    }

    fn test_payload_devices() -> Vec<DeviceDecl> {
        core_devices()
    }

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
            profile_id: "pcitest-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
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
            determinism: DeterminismMode::BestEffort,
            devices: pcitest_devices(),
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
    fn run_collects_measured_events_from_linux_direct() {
        use super::super::linux_direct::PROVIDER_ID as LINUX_DIRECT;
        use super::super::types::MeasuredEventKind;
        // Synthesize a tiny "valid-enough" bzImage header so the
        // provider's prepare path happily constructs a handoff.
        let mut kernel = vec![0u8; 8192];
        // Legacy PC boot flag at 0x1fe — 0xAA55.
        kernel[0x1fe] = 0x55;
        kernel[0x1ff] = 0xAA;
        // Linux boot protocol header signature at 0x202: "HdrS".
        kernel[0x202..0x206].copy_from_slice(b"HdrS");
        // setup_sects at 0x1f1 — one sector (512 bytes) minimum.
        kernel[0x1f1] = 1;
        // version at 0x206 = 0x020f (boot protocol 2.15), the newest
        // the provider still accepts.
        kernel[0x206] = 0x0f;
        kernel[0x207] = 0x02;
        // loadflags at 0x211 — LOADED_HIGH bit set, marks this as
        // a bzImage instead of a zImage.
        kernel[0x211] = 0x01;
        // cmdline_size at 0x238 — max length of the command line.
        kernel[0x238..0x23c].copy_from_slice(&0x800u32.to_le_bytes());
        // code32_start at 0x214 — canonical for bzImage.
        kernel[0x214..0x218].copy_from_slice(&0x00100000u32.to_le_bytes());
        // init_size (0x260) — large enough to reserve a sensible block.
        kernel[0x260..0x264].copy_from_slice(&0x00400000u32.to_le_bytes());
        // payload_length (0x248) — something non-zero.
        kernel[0x248..0x24c].copy_from_slice(&0x1000u32.to_le_bytes());
        // kernel_alignment (0x230) — 2 MiB.
        kernel[0x230..0x234].copy_from_slice(&(2 * 1024 * 1024u32).to_le_bytes());

        let req = BootRequest {
            profile_id: "linux-direct-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: LINUX_DIRECT.into(),
            artifacts: vec![BootArtifact {
                artifact_id: "kernel".into(),
                artifact_type: ArtifactType::LinuxKernel,
                source: ArtifactSource::Bytes(kernel),
                content_hash: Some("sha256:deadbeef".into()),
                format_hint: Some("bzImage".into()),
                trust_state: TrustState::Verified,
            }],
            config: BootConfig { cmdline: "console=ttyS0".into() },
            capabilities: CapabilitySet {
                artifact_read: true,
                ..Default::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
            devices: linux_direct_devices(),
        };
        let (result, diag) = run(&req);
        assert!(
            result.is_ok(),
            "linux-direct run failed: {:?}",
            result.err()
        );
        // Exactly the two events linux_direct emits: one Artifact
        // (the kernel) + one CpuInit marker.
        assert_eq!(
            diag.measured_events.len(),
            2,
            "expected 2 measured events, got {:?}",
            diag.measured_events,
        );
        let kinds: Vec<_> = diag.measured_events.iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&MeasuredEventKind::Artifact));
        assert!(kinds.contains(&MeasuredEventKind::CpuInit));
        // And the content hash we set on the request should flow
        // through into the measured event unmodified.
        let artifact_event = diag
            .measured_events
            .iter()
            .find(|e| e.kind == MeasuredEventKind::Artifact)
            .unwrap();
        assert_eq!(artifact_event.digest.as_deref(), Some("sha256:deadbeef"));
    }

    #[test]
    fn run_rejects_unsupported_profile_via_metadata_check() {
        let mut req = build_pcitest_request();
        // Swap in a profile whose id pcitest-v1 doesn't advertise support for.
        req.profile_id = "linux-direct-v1";
        req.devices = linux_direct_devices();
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

    // ---- trust + determinism enforcement tests -----------------------------

    #[test]
    fn trust_rejected_artifact_fails_boot() {
        let mut req = build_pcitest_request();
        req.artifacts[0].trust_state = TrustState::Rejected;
        let (result, diag) = run(&req);
        match result {
            Err(BootError::ArtifactTrustFailure { artifact_id }) => {
                assert_eq!(artifact_id, "payload");
            }
            other => panic!("expected ArtifactTrustFailure, got {:?}", other),
        }
        assert!(diag
            .errors
            .iter()
            .any(|e| matches!(e, BootError::ArtifactTrustFailure { .. })));
    }

    #[test]
    fn strict_determinism_requires_verified_trust() {
        let mut req = build_pcitest_request();
        req.determinism = DeterminismMode::Strict;
        // Set hashes so the determinism check gets to the trust check.
        for a in req.artifacts.iter_mut() {
            a.content_hash = Some("deadbeef".into());
        }
        // Demote one artifact from Verified → Unverified.
        req.artifacts[0].trust_state = TrustState::Unverified;
        let (result, _diag) = run(&req);
        assert!(matches!(result, Err(BootError::ArtifactTrustFailure { .. })));
    }

    #[test]
    fn pinned_determinism_requires_content_hash() {
        let mut req = build_pcitest_request();
        req.determinism = DeterminismMode::Pinned;
        // No content_hash — should fail.
        let (result, _diag) = run(&req);
        match result {
            Err(BootError::ConfigurationError(msg)) => {
                assert!(msg.contains("content_hash"));
                assert!(msg.contains("Pinned"));
            }
            other => panic!("expected ConfigurationError, got {:?}", other),
        }
    }

    #[test]
    fn pinned_determinism_passes_with_content_hash() {
        let mut req = build_pcitest_request();
        req.determinism = DeterminismMode::Pinned;
        for a in req.artifacts.iter_mut() {
            a.content_hash = Some("deadbeef".into());
        }
        let (result, _diag) = run(&req);
        assert!(result.is_ok(), "pinned with hashes should boot: {:?}", result.err());
    }

    #[test]
    fn best_effort_determinism_is_permissive() {
        let mut req = build_pcitest_request();
        req.determinism = DeterminismMode::BestEffort;
        // Unknown trust + no hash — still allowed under BestEffort.
        req.artifacts[0].trust_state = TrustState::Unknown;
        req.artifacts[0].content_hash = None;
        let (result, _diag) = run(&req);
        assert!(result.is_ok());
    }

    // ---- fallback policy tests ---------------------------------------------

    #[test]
    fn fallback_try_secondary_recovers_from_failed_primary() {
        let mut req = build_pcitest_request();
        // Point the primary at a non-existent provider so it fails at
        // lookup.  Fall back to the real pcitest provider.
        req.provider_id = "definitely-not-a-provider".into();
        req.fallback_policy = FallbackPolicy::TrySecondary {
            provider_id: PCITEST_ID.into(),
        };
        let (result, diag) = run(&req);
        assert!(result.is_ok(), "fallback should recover: {:?}", result.err());
        assert!(diag
            .notes
            .iter()
            .any(|n| n.contains("falling back")));
    }

    #[test]
    fn fallback_try_secondary_still_fails_if_both_fail() {
        let mut req = build_pcitest_request();
        req.provider_id = "primary-bad".into();
        req.fallback_policy = FallbackPolicy::TrySecondary {
            provider_id: "secondary-also-bad".into(),
        };
        let (result, _diag) = run(&req);
        assert!(matches!(result, Err(BootError::Unsupported(_))));
    }

    #[test]
    fn fallback_does_not_recurse_on_secondary_failure() {
        // Secondary's fallback_policy is forced to Strict, so if the
        // fallback fails we don't fall back AGAIN to a tertiary.
        // This test verifies that by making secondary fail AND setting
        // a third provider that we'd expect to never be tried.
        let mut req = build_pcitest_request();
        req.provider_id = "primary-bad".into();
        req.fallback_policy = FallbackPolicy::TrySecondary {
            provider_id: "secondary-bad".into(),
        };
        let (result, diag) = run(&req);
        assert!(matches!(result, Err(BootError::Unsupported(_))));
        // Should see exactly ONE "falling back" note — the retry
        // uses Strict and doesn't produce a second fallback note.
        let fallback_notes = diag
            .notes
            .iter()
            .filter(|n| n.contains("falling back"))
            .count();
        assert_eq!(fallback_notes, 1);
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
                profile_id: "test-payload-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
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
                    machine_profile_id: req.profile_id.into(),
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
                profile_id: "test-payload-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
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
            profile_id: "test-payload-v1",
            profile_version: 1,
            guest_memory_bytes: 64 * 1024 * 1024,
            provider_id: provider_id.into(),
            artifacts: vec![],
            config: BootConfig::default(),
            capabilities: CapabilitySet {
                artifact_read: true,
                ..CapabilitySet::default()
            },
            fallback_policy: FallbackPolicy::Strict,
            determinism: DeterminismMode::BestEffort,
            devices: test_payload_devices(),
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
