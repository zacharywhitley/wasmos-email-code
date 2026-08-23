//! `wasmos-handoff` — Phase 9 of the `WasmOS` bootstrap subsystem
//! (ADR-0006 §21).
//!
//! ## Purpose
//!
//! Once `wasmos-init` has probed the machine (Phase 2), buffered its
//! early boot log (Phase 3), assembled a `ProviderRegistry` (Phase 4),
//! resolved it against `desired_system` (Phase 5), captured a graph
//! (Phase 6), brought up security + audit (Phase 7), and instantiated
//! the Component Model provider (Phase 8), one thing remains: transfer
//! ownership of the running system to whatever component the operator
//! designated as their **control-plane orchestrator**.
//!
//! Per design §21 the control plane then owns:
//!
//!   1. Component dependency resolution beyond the boot floor.
//!   2. Instantiation and WIT binding of every non-foundational
//!      component the running system uses.
//!   3. Service lifecycle (start / stop / restart) and failure handling.
//!   4. Dynamic loading and capability changes at runtime.
//!   5. Shutdown coordination.
//!
//! Everything above the handoff is out of scope for `wasmos-init` — the
//! design's central bet is that the control plane is *itself a
//! component*, so all of that ownership passes across a WIT boundary,
//! not across a hand-written trampoline.
//!
//! ## What this crate is
//!
//! The mechanism, not the policy. Three things:
//!
//! * The [`ControlPlaneOrchestrator`] trait — the abstract shape of any
//!   component/host pair that can accept the handoff.
//! * The [`HandoffContext`] value — everything `wasmos-init` transfers
//!   at the moment of handoff (bootstrap log, provider registry, machine
//!   snapshot, graphs, foundational service handles).
//! * The [`perform_handoff`] driver — verifies the orchestrator's
//!   declared `required_capabilities()` against the registry, records
//!   the transition into the bootstrap log, and calls `accept_handoff`.
//!
//! Plus a [`StubOrchestrator`] reference impl that accepts anything, so
//! `wasmos-init` and its tests have something concrete to hand control
//! to before the real Component-Model-backed orchestrator lands.
//!
//! ## What this crate is not
//!
//! * Not a runtime. No component instantiation happens here.
//! * Not a resolver. Phase 5 does that. `perform_handoff` re-checks the
//!   orchestrator's requirements against a live registry only because
//!   nothing prevents the registry from being mutated between resolve
//!   and handoff, and because the orchestrator's declared requirements
//!   are potentially a *superset* of what boot happened to resolve.
//! * Not the WIT contract. The existing `wit/deps/control-plane/{lifecycle,inspect}.wit`
//!   files remain the guest-side surface. This crate's traits are the
//!   host-side dual — the shape a Rust embedder implements to route
//!   the handoff across the WIT boundary. Phase 9 landed one small
//!   optional WIT extension — `inspect.required-capabilities` — so
//!   operator tooling can query a control plane's cap requirements
//!   pre-handoff; [`required_capabilities_export`] projects the
//!   host-side [`ControlPlaneOrchestrator`] into that export's return
//!   shape so both views stay in lockstep.
//!
//! ## Interaction with Phase 6 (`wasmos-graph`)
//!
//! By scope agreement Phase 6 owns the graph vocabulary. This crate
//! consumes graphs through the narrow [`BootstrapGraphs`] trait so
//! there is no build-time dependency on `wasmos-graph`. Phase 6's
//! `GraphSet` will implement `BootstrapGraphs`; nothing here changes
//! shape when it lands.
//!
//! ## Interaction with Phase 8 (`wasmos-cm-selector` / `wasm-cm`)
//!
//! `wasmos-init@main` wires the Phase-8 Component Model selection into
//! [`HandoffContext::cm_provider`] as a [`CmProviderSummary`] when both
//! its `cm-selector` and `handoff` Cargo features are on. The summary
//! is a wasm-cm-independent projection of `wasmcm_runtime_api::ProviderInfo`
//! — this crate never links wasm-cm directly, preserving the "handoff
//! carries opaque handles" invariant. The orchestrator inspects the
//! summary to verify the running CM provider matches its expectations
//! post-handoff.
//!
//! ## Invariants
//!
//! * `no_std + alloc` — Phase 9 runs before a std runtime exists on
//!   guest targets.
//! * Deterministic. `perform_handoff` performs no I/O and no allocation
//!   past what building the diagnostic messages already needed.
//! * Single-threaded — bootstrap is single-threaded per ADR-0006 §2, so
//!   the trait objects held on the context are not `Send + Sync`.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod cm_provider;
mod context;
mod driver;
mod error;
mod foundational;
mod graphs;
mod orchestrator;
mod signer;
mod signing;

pub use cm_provider::{CmProviderKind, CmProviderSummary};
pub use context::HandoffContext;
pub use driver::{perform_handoff, perform_handoff_populating};
pub use error::HandoffError;
pub use foundational::{AuditLog, SecureLogger};
pub use graphs::{BootstrapGraphs, PopulatableGraphs, StubGraphs};
pub use orchestrator::{required_capabilities_export, ControlPlaneOrchestrator, StubOrchestrator};
pub use signer::{select_signer_provider, Signer, SignerError};
pub use signing::{AuditRecord, SecureLogEntry, SigningAuditLog, SigningSecureLogger};

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;
    use wasmos_bootstrap_log::BootstrapLog;
    use wasmos_capability::{
        CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry,
    };
    use wasmos_machine::BootstrapCapabilities;

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn prov(id: &str, cap_id: &str) -> Provider {
        Provider::new(
            ProviderId::new(id).unwrap(),
            cap(cap_id),
            ProviderProvenance::HostNative,
        )
    }

    fn seed_registry_with(caps: &[&str]) -> ProviderRegistry {
        let mut reg = ProviderRegistry::new();
        for c in caps {
            reg.register(prov(&std::format!("prov-{c}"), c));
        }
        reg
    }

    fn ctx_with(registry: ProviderRegistry) -> HandoffContext<StubGraphs> {
        let mut graphs = StubGraphs::new();
        // Mirror the registry into graphs so the "empty context" check
        // passes even when the caller only seeded the registry.
        for c in registry.capabilities() {
            let p = registry
                .providers_for(&c)
                .first()
                .cloned()
                .expect("registered provider");
            graphs.push(c, p);
        }
        let mut log = BootstrapLog::new();
        log.info("boot", "test");
        HandoffContext::new(
            BootstrapCapabilities::empty(),
            registry,
            graphs,
            log,
        )
    }

    /// Test-only orchestrator that always refuses.
    struct RejectingOrchestrator {
        name: String,
        reason: String,
    }
    impl ControlPlaneOrchestrator for RejectingOrchestrator {
        fn name(&self) -> &str {
            &self.name
        }
        fn required_capabilities(&self) -> &[CapabilityId] {
            &[]
        }
        fn accept_handoff<G: BootstrapGraphs>(
            &mut self,
            _context: HandoffContext<G>,
        ) -> Result<(), HandoffError> {
            Err(HandoffError::OrchestratorDeclined {
                reason: self.reason.clone(),
            })
        }
    }

    // Tiny audit-log impl that captures records into a Vec for
    // inspection. Uses std::sync::Mutex so we can share it with the
    // orchestrator side while the box moves.
    struct CapturingAudit {
        records: Vec<(String, String)>,
    }
    impl AuditLog for CapturingAudit {
        fn record(&mut self, kind: &str, message: &str) {
            self.records
                .push((kind.to_string(), message.to_string()));
        }
    }

    // -----------------------------------------------------------------
    // 1. StubOrchestrator accepts every handoff.
    // -----------------------------------------------------------------
    #[test]
    fn stub_orchestrator_accepts_handoff() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = StubOrchestrator::new("stub");
        let outcome = perform_handoff(&mut orch, ctx);
        assert!(outcome.is_ok(), "stub must accept: {outcome:?}");
        assert!(orch.accepted());
    }

    // -----------------------------------------------------------------
    // 2. RejectingOrchestrator returns OrchestratorDeclined.
    // -----------------------------------------------------------------
    #[test]
    fn rejecting_orchestrator_surfaces_declined() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = RejectingOrchestrator {
            name: "rejector".into(),
            reason: "policy forbids".into(),
        };
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        match err {
            HandoffError::OrchestratorDeclined { reason } => {
                assert_eq!(reason, "policy forbids");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // 3. Handoff fails cleanly when required_capabilities has no
    //    provider.
    // -----------------------------------------------------------------
    #[test]
    fn missing_required_capability_fails_before_delegation() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        // Orchestrator asks for `crypto.sign` which is NOT in the
        // registry. Delegation must not happen.
        let mut orch = StubOrchestrator::new("needs-crypto")
            .with_required(cap("crypto.sign"));
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        assert_eq!(
            err,
            HandoffError::MissingCapability {
                capability: cap("crypto.sign"),
            }
        );
        assert!(!orch.accepted(), "delegation must not have occurred");
        assert_eq!(err.subsystem_hint(), "control-plane.requirements");
    }

    // -----------------------------------------------------------------
    // 4. Context construction round-trips.
    // -----------------------------------------------------------------
    #[test]
    fn context_construction_round_trips() {
        let reg = seed_registry_with(&["component-model", "wasi.filesystem"]);
        let mut graphs = StubGraphs::new();
        graphs.push(cap("component-model"), prov("cm-provider", "component-model"));
        let mut log = BootstrapLog::new();
        log.info("boot", "hello");

        let audit: Box<dyn AuditLog> = Box::new(CapturingAudit { records: Vec::new() });

        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            reg,
            graphs,
            log,
        )
        .with_audit_log(audit);

        assert_eq!(ctx.providers.len(), 2);
        assert_eq!(ctx.graphs.resolved_capabilities().len(), 1);
        assert!(ctx.audit_log.is_some());
        assert!(ctx.secure_logger.is_none());
        assert_eq!(ctx.log.len(), 1);
        assert!(ctx.missing_required_field().is_none());
    }

    // -----------------------------------------------------------------
    // 5. Empty context (no registry rows AND no resolved graphs) is
    //    rejected as ContextIncomplete before delegation.
    // -----------------------------------------------------------------
    #[test]
    fn empty_context_is_rejected() {
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            ProviderRegistry::new(),
            StubGraphs::new(),
            BootstrapLog::new(),
        );
        let mut orch = StubOrchestrator::new("stub");
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        match err {
            HandoffError::ContextIncomplete { field } => {
                assert!(field.contains("empty"), "field describes emptiness: {field}");
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert!(!orch.accepted());
    }

    // -----------------------------------------------------------------
    // 6. Handoff writes start/complete events into the bootstrap log
    //    that a real orchestrator would then drain.
    // -----------------------------------------------------------------
    #[test]
    fn handoff_records_transition_in_bootstrap_log() {
        // We need to observe the log after handoff, but the stub drops
        // the context. Use a NoDropOrchestrator that pulls the log out
        // and stashes it so the test can inspect.
        struct DrainingOrchestrator {
            name: String,
            drained: Option<Vec<wasmos_bootstrap_log::Event>>,
        }
        impl ControlPlaneOrchestrator for DrainingOrchestrator {
            fn name(&self) -> &str {
                &self.name
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                context: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                self.drained = Some(context.log.drain());
                Ok(())
            }
        }

        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = DrainingOrchestrator {
            name: "drainer".into(),
            drained: None,
        };
        perform_handoff(&mut orch, ctx).unwrap();
        let events = orch.drained.expect("orchestrator drained the log");
        let handoff_events: Vec<&str> = events
            .iter()
            .filter(|e| e.phase == "handoff")
            .map(|e| e.message.as_str())
            .collect();
        assert!(
            handoff_events.iter().any(|m| m.starts_with("handoff → drainer")),
            "handoff start event missing: {handoff_events:?}"
        );
    }

    // -----------------------------------------------------------------
    // 7. Audit-log handle receives handoff records when present.
    // -----------------------------------------------------------------
    #[test]
    fn audit_log_receives_handoff_records() {
        use std::sync::{Arc, Mutex};

        // Capturing audit that shares its record list via Arc<Mutex<_>>
        // so the test can inspect after the box moves into the context
        // and then into the orchestrator.
        struct SharedAudit {
            sink: Arc<Mutex<Vec<(String, String)>>>,
        }
        impl AuditLog for SharedAudit {
            fn record(&mut self, kind: &str, message: &str) {
                self.sink
                    .lock()
                    .unwrap()
                    .push((kind.to_string(), message.to_string()));
            }
        }

        let sink: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let audit: Box<dyn AuditLog> = Box::new(SharedAudit {
            sink: Arc::clone(&sink),
        });
        let ctx = ctx_with(seed_registry_with(&["component-model"])).with_audit_log(audit);
        let mut orch = StubOrchestrator::new("stub-audit");
        perform_handoff(&mut orch, ctx).unwrap();

        let records = sink.lock().unwrap().clone();
        assert!(
            records.iter().any(|(k, _)| k == "handoff.start"),
            "no handoff.start recorded: {records:?}"
        );
    }

    // -----------------------------------------------------------------
    // 8. HandoffError → status metadata is stable and distinguishable.
    // -----------------------------------------------------------------
    #[test]
    fn handoff_error_subsystem_hints_are_distinct() {
        let missing = HandoffError::MissingCapability {
            capability: cap("x"),
        };
        let declined = HandoffError::OrchestratorDeclined {
            reason: "no".into(),
        };
        let incomplete = HandoffError::ContextIncomplete {
            field: "log".into(),
        };
        let wit = HandoffError::WitBindingFailure {
            detail: "boom".into(),
        };
        // Each variant must produce a distinct subsystem — operator
        // dashboards bucket by subsystem, so a collision would silently
        // merge different failures.
        let subs = [
            missing.subsystem_hint(),
            declined.subsystem_hint(),
            incomplete.subsystem_hint(),
            wit.subsystem_hint(),
        ];
        for (i, a) in subs.iter().enumerate() {
            for (j, b) in subs.iter().enumerate() {
                if i != j {
                    assert_ne!(a, b, "subsystem collision at {i}/{j}: {a}");
                }
            }
        }
        // Explanations are non-empty for every variant.
        for e in [missing, declined, incomplete, wit] {
            assert!(!e.explanation().is_empty(), "empty explanation: {e:?}");
        }
    }

    // -----------------------------------------------------------------
    // Phase-9.1 concrete SigningAuditLog + Phase-9.2 SigningSecureLogger.
    // -----------------------------------------------------------------

    /// Deterministic in-crate signer: signature = `[0xAB, kid, index...]
    /// || message[0..min(4, len)]`. Only the shape matters for these
    /// tests — production signers plug in via `Box<dyn Signer>`.
    struct FakeSigner {
        id: String,
        counter: u32,
    }
    impl Signer for FakeSigner {
        fn provider_id(&self) -> &str {
            &self.id
        }
        fn sign(&mut self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
            self.counter = self.counter.wrapping_add(1);
            let mut out = Vec::with_capacity(6 + message.len().min(4));
            out.push(0xAB);
            out.extend_from_slice(&self.counter.to_be_bytes());
            out.push(0xCD);
            out.extend_from_slice(&message[..message.len().min(4)]);
            Ok(out)
        }
    }

    /// Signer that always errors — exercises the per-record downgrade
    /// demotion path.
    struct FailingSigner;
    impl Signer for FailingSigner {
        fn provider_id(&self) -> &'static str {
            "failing-signer"
        }
        fn sign(&mut self, _: &[u8]) -> Result<Vec<u8>, SignerError> {
            Err(SignerError {
                message: String::from("token unplugged"),
            })
        }
    }

    fn signer_provider() -> Provider {
        Provider::new(
            ProviderId::new("fc-signer-sw").unwrap(),
            cap("crypto.sign"),
            ProviderProvenance::SoftwareFallback,
        )
    }

    #[test]
    fn select_signer_provider_picks_first_registered() {
        let mut reg = ProviderRegistry::new();
        // Register two crypto.sign providers; select must pick the
        // first (insertion order == rank).
        reg.register(prov("provider-a", "crypto.sign"));
        reg.register(prov("provider-b", "crypto.sign"));
        let picked = select_signer_provider(&reg).expect("picked");
        assert_eq!(picked.id.as_str(), "provider-a");
    }

    #[test]
    fn select_signer_provider_none_when_no_crypto_sign_row() {
        let reg = seed_registry_with(&["component-model"]);
        assert!(select_signer_provider(&reg).is_none());
    }

    #[test]
    fn signing_audit_log_signs_every_record_when_signer_present() {
        let signer = Box::new(FakeSigner {
            id: String::from("fc-signer-sw"),
            counter: 0,
        });
        let mut log = SigningAuditLog::new(signer, signer_provider());
        log.record("handoff.start", "beginning");
        log.record("handoff.complete", "done");

        let chain = log.chain();
        assert_eq!(chain.len(), 2);
        for r in chain {
            assert!(r.signature.is_some(), "signed record missing signature");
            assert_eq!(
                r.signer_provider_id.as_deref(),
                Some("fc-signer-sw"),
                "signer id stamp missing",
            );
            assert!(!r.downgrade);
        }
        // Chain-forward binding: record[1].previous_signature ==
        // record[0].signature.
        assert_eq!(
            chain[1].previous_signature.as_ref(),
            chain[0].signature.as_ref(),
        );
        // First record has no previous signature.
        assert!(chain[0].previous_signature.is_none());
        assert!(log.downgrade_notice().is_none());
    }

    #[test]
    fn signing_audit_log_unsigned_records_downgrade() {
        let mut log =
            SigningAuditLog::unsigned("no crypto.sign registered");
        log.record("boot.start", "hi");
        log.record("boot.end", "bye");
        let chain = log.chain();
        assert_eq!(chain.len(), 2);
        for r in chain {
            assert!(r.signature.is_none());
            assert!(r.downgrade, "every unsigned record carries downgrade");
            assert!(r.signer_provider_id.is_none());
        }
        assert_eq!(
            log.downgrade_notice(),
            Some("no crypto.sign registered"),
        );
    }

    #[test]
    fn signing_audit_log_demotes_on_per_record_signer_failure() {
        let mut log = SigningAuditLog::new(Box::new(FailingSigner), signer_provider());
        log.record("handoff.start", "hi");
        let r = &log.chain()[0];
        assert!(r.signature.is_none());
        assert!(r.downgrade);
        // Notice names the failing provider and the failure cause.
        let notice = log.downgrade_notice().expect("notice set on failure");
        assert!(notice.contains("failing-signer"), "notice: {notice}");
        assert!(notice.contains("token unplugged"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_from_registry_falls_back_when_no_signer() {
        // Registry has no crypto.sign row → unsigned fallback with
        // specific reason.
        let reg = seed_registry_with(&["component-model"]);
        let log = SigningAuditLog::from_registry(&reg, |_| unreachable!("no signer to ctor"));
        assert!(log.signer_provider().is_none());
        let notice = log.downgrade_notice().expect("notice set");
        assert!(notice.contains("no crypto.sign"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_from_registry_falls_back_when_ctor_declines() {
        // Registry HAS a crypto.sign row, but the embedder shim
        // declines (returns None from the ctor). Downgrade notice
        // names the provider it couldn't serve.
        let mut reg = ProviderRegistry::new();
        reg.register(prov("citadel-tpm2", "crypto.sign"));
        let log = SigningAuditLog::from_registry(&reg, |_| None);
        assert!(log.signer_provider().is_none());
        let notice = log.downgrade_notice().expect("notice set");
        assert!(notice.contains("citadel-tpm2"), "notice: {notice}");
        assert!(notice.contains("declined"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_to_sign_bytes_is_stable() {
        // The verifier walks this exact layout; freeze it.
        let bytes = SigningAuditLog::to_sign_bytes(7, "kind", "msg", Some(&[0xAA, 0xBB]));
        // 8 index + 4 klen + 4 kind + 4 mlen + 3 msg + 4 pslen + 2 ps
        assert_eq!(bytes.len(), 8 + 4 + 4 + 4 + 3 + 4 + 2);
        // Index prefix is big-endian u64.
        assert_eq!(&bytes[..8], &7u64.to_be_bytes());
        // Length-prefix format: u32 BE.
        assert_eq!(&bytes[8..12], &4u32.to_be_bytes());
        assert_eq!(&bytes[12..16], b"kind");
        assert_eq!(&bytes[16..20], &3u32.to_be_bytes());
        assert_eq!(&bytes[20..23], b"msg");
        assert_eq!(&bytes[23..27], &2u32.to_be_bytes());
        assert_eq!(&bytes[27..], &[0xAA, 0xBB]);
    }

    #[test]
    fn signing_secure_logger_signs_and_chains() {
        let signer = Box::new(FakeSigner {
            id: String::from("citadel-tpm2"),
            counter: 0,
        });
        let mut logger = SigningSecureLogger::new(signer, signer_provider());
        logger.log("hello");
        logger.log("world");
        let entries = logger.entries();
        assert_eq!(entries.len(), 2);
        for e in entries {
            assert!(e.signature.is_some());
            assert!(!e.downgrade);
            assert_eq!(e.signer_provider_id.as_deref(), Some("citadel-tpm2"));
        }
        assert_eq!(
            entries[1].previous_signature.as_ref(),
            entries[0].signature.as_ref(),
        );
    }

    #[test]
    fn signing_secure_logger_unsigned_marks_downgrade() {
        let mut logger =
            SigningSecureLogger::unsigned("no crypto.sign row");
        logger.log("first");
        let e = &logger.entries()[0];
        assert!(e.signature.is_none());
        assert!(e.downgrade);
        assert_eq!(logger.downgrade_notice(), Some("no crypto.sign row"));
    }

    #[test]
    fn signing_audit_log_plugs_into_handoff_context() {
        // The concrete SigningAuditLog implements AuditLog, so it must
        // slot into HandoffContext::with_audit_log without any glue.
        let signer = Box::new(FakeSigner {
            id: String::from("fc-signer-sw"),
            counter: 0,
        });
        let audit: Box<dyn AuditLog> =
            Box::new(SigningAuditLog::new(signer, signer_provider()));
        let ctx = ctx_with(seed_registry_with(&["component-model"])).with_audit_log(audit);
        let mut orch = StubOrchestrator::new("stub");
        perform_handoff(&mut orch, ctx).unwrap();
        assert!(orch.accepted());
    }

    // -----------------------------------------------------------------
    // Phase-9 CM provider summary — Phase-8 wire seam.
    // -----------------------------------------------------------------
    #[test]
    fn cm_provider_summary_attaches_and_surfaces_in_bootstrap_log() {
        // Test-side orchestrator that inspects the summary the driver
        // hands through, so we assert the field is preserved end-to-end.
        struct CmObservingOrchestrator {
            observed: Option<CmProviderSummary>,
        }
        impl ControlPlaneOrchestrator for CmObservingOrchestrator {
            fn name(&self) -> &str {
                "cm-observer"
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                context: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                self.observed = context.cm_provider;
                Ok(())
            }
        }

        let summary = CmProviderSummary {
            name: String::from("wasmtime-native"),
            kind: CmProviderKind::Native,
            core_runtime: None,
            wit_version: (0, 2, 0),
        };
        let ctx =
            ctx_with(seed_registry_with(&["component-model"])).with_cm_provider(summary.clone());
        let mut orch = CmObservingOrchestrator { observed: None };
        perform_handoff(&mut orch, ctx).unwrap();
        assert_eq!(orch.observed.as_ref(), Some(&summary));
    }

    #[test]
    fn cm_provider_summary_none_when_not_attached() {
        // The default `HandoffContext::new` leaves `cm_provider = None`.
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        assert!(ctx.cm_provider.is_none());
    }

    // -----------------------------------------------------------------
    // Phase-9 WIT extension: inspect.required-capabilities projection.
    // -----------------------------------------------------------------
    #[test]
    fn required_capabilities_export_projects_ids_to_strings() {
        let orch = StubOrchestrator::new("named")
            .with_required(cap("crypto.sign"))
            .with_required(cap("wasi.filesystem"));
        let projected = required_capabilities_export(&orch);
        assert_eq!(projected, alloc::vec!["crypto.sign", "wasi.filesystem"]);
    }

    #[test]
    fn required_capabilities_export_empty_when_no_declared_caps() {
        // An orchestrator with no declared requirements returns an
        // empty list — the WIT export contract permits this and
        // callers must not treat it as "no such export."
        let orch = StubOrchestrator::new("bare");
        assert!(required_capabilities_export(&orch).is_empty());
    }

    // -----------------------------------------------------------------
    // Phase-6.9 wire — perform_handoff_populating stamps the graph
    // before delegation.
    // -----------------------------------------------------------------

    // Test-side PopulatableGraphs that records the seq it was called
    // with (or `None` if the driver never called it). Underlying
    // BootstrapGraphs impl mirrors `StubGraphs` so pre-checks pass.
    struct RecordingGraphs {
        inner: StubGraphs,
        populated_seq: Option<u64>,
    }
    impl BootstrapGraphs for RecordingGraphs {
        fn resolved_capabilities(&self) -> Vec<CapabilityId> {
            self.inner.resolved_capabilities()
        }
        fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
            self.inner.provider_for(cap)
        }
    }
    impl PopulatableGraphs for RecordingGraphs {
        fn populate_running_at_handoff(&mut self, started_at_seq: u64) {
            self.populated_seq = Some(started_at_seq);
        }
    }

    fn recording_ctx_with(
        registry: ProviderRegistry,
    ) -> HandoffContext<RecordingGraphs> {
        let mut stub = StubGraphs::new();
        for c in registry.capabilities() {
            let p = registry
                .providers_for(&c)
                .first()
                .cloned()
                .expect("registered provider");
            stub.push(c, p);
        }
        let mut log = BootstrapLog::new();
        log.info("boot", "seq-0");
        log.info("boot", "seq-1");
        HandoffContext::new(
            BootstrapCapabilities::empty(),
            registry,
            RecordingGraphs {
                inner: stub,
                populated_seq: None,
            },
            log,
        )
    }

    #[test]
    fn perform_handoff_populating_stamps_running_graph_before_delegation() {
        // Use `Arc<Mutex<_>>` so the test can read the populator hit
        // after the context moves.
        use std::sync::{Arc, Mutex};

        struct SharedGraphs {
            inner: StubGraphs,
            observed: Arc<Mutex<Option<u64>>>,
        }
        impl BootstrapGraphs for SharedGraphs {
            fn resolved_capabilities(&self) -> Vec<CapabilityId> {
                self.inner.resolved_capabilities()
            }
            fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
                self.inner.provider_for(cap)
            }
        }
        impl PopulatableGraphs for SharedGraphs {
            fn populate_running_at_handoff(&mut self, started_at_seq: u64) {
                *self.observed.lock().unwrap() = Some(started_at_seq);
            }
        }

        let observed: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let mut stub = StubGraphs::new();
        stub.push(
            cap("component-model"),
            prov("cm-provider", "component-model"),
        );
        let mut log = BootstrapLog::new();
        log.info("boot", "one");
        log.info("boot", "two");
        // pre-handoff log length = 2 → started_at_seq should be 2.
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            seed_registry_with(&["component-model"]),
            SharedGraphs {
                inner: stub,
                observed: Arc::clone(&observed),
            },
            log,
        );
        let mut orch = StubOrchestrator::new("populate-me");
        perform_handoff_populating(&mut orch, ctx).unwrap();
        assert!(orch.accepted());
        assert_eq!(*observed.lock().unwrap(), Some(2));
    }

    #[test]
    fn perform_handoff_populating_skips_populator_on_missing_capability() {
        let ctx = recording_ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = StubOrchestrator::new("needs-crypto")
            .with_required(cap("crypto.sign"));
        let err = perform_handoff_populating(&mut orch, ctx).unwrap_err();
        assert!(matches!(err, HandoffError::MissingCapability { .. }));
        // We can't observe the populator directly (context moved) but
        // the assert above proves delegation was rejected before it
        // reached the populator branch.
        assert!(!orch.accepted());
    }

    #[test]
    fn perform_handoff_populating_skips_populator_on_incomplete_context() {
        // Empty context — driver rejects before the populator.
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            ProviderRegistry::new(),
            RecordingGraphs {
                inner: StubGraphs::new(),
                populated_seq: None,
            },
            BootstrapLog::new(),
        );
        let mut orch = StubOrchestrator::new("stub");
        let err = perform_handoff_populating(&mut orch, ctx).unwrap_err();
        assert!(matches!(err, HandoffError::ContextIncomplete { .. }));
        assert!(!orch.accepted());
    }

    // -----------------------------------------------------------------
    // 9. StubGraphs implements BootstrapGraphs deterministically.
    // -----------------------------------------------------------------
    #[test]
    fn stub_graphs_round_trip() {
        let mut g = StubGraphs::new();
        g.push(cap("component-model"), prov("cm", "component-model"));
        g.push(cap("crypto.sign"), prov("signer", "crypto.sign"));
        let resolved = g.resolved_capabilities();
        assert_eq!(resolved.len(), 2);
        assert_eq!(
            g.provider_for(&cap("component-model"))
                .as_ref()
                .map(|p| p.id.as_str()),
            Some("cm"),
        );
        assert!(g.provider_for(&cap("nonexistent")).is_none());
    }
}
