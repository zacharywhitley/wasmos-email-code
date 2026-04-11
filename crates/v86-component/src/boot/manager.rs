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
    BootStageResult, ResolvedArtifactRecord, TimedCheckpoint,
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

    // Step 2: validate the request.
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
        inner.machine_profile_id = request.machine_profile_id.clone();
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
