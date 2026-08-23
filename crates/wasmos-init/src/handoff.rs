// ---------------------------------------------------------------------
// Phase-9 handoff slot (feature-gated)
// ---------------------------------------------------------------------

use alloc::string::String;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::ProviderRegistry;
use wasmos_graph::ResolvedGraph;
use wasmos_machine::MachineGraph;

use crate::{CmProviderSummary, InitError, InitErrorCause, InitState};
#[cfg(feature = "cm-selector")]
use crate::CmProviderInfo;

/// Phase-9 handoff outcome, published on
/// [`crate::BootResult::handoff_report`] when the `handoff` feature is
/// enabled. Compact by design — the bootstrap log carries the full
/// trail; this struct is the "one thing operator UX prints on the
/// RUNNING line" shape.
///
/// A failing handoff never lands here — the driver returns
/// `Err(InitError { phase = Handoff, cause = HandoffFailure, .. })`
/// which aborts `run_bootstrap` and surfaces to the caller. Successful
/// handoffs populate this struct with the orchestrator name and (when
/// both `cm-selector` and `handoff` are on and the Phase-8 selection
/// succeeded) the CM provider summary the orchestrator saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReport {
    /// The orchestrator's declared name (mirrors
    /// [`wasmos_handoff::ControlPlaneOrchestrator::name`] at handoff time).
    pub orchestrator_name: String,
    /// The Component Model provider summary attached to
    /// [`wasmos_handoff::HandoffContext::cm_provider`]. `None` when the
    /// bootstrap ran without `cm-selector` OR the resolver did not bind
    /// `component-model`.
    pub cm_provider: Option<CmProviderSummary>,
}

/// Drive the Phase-9 handoff slot: build a [`wasmos_handoff::HandoffContext`]
/// from the live boot state, invoke [`wasmos_handoff::perform_handoff`],
/// and map success onto [`HandoffReport`] / failure onto [`InitError`].
///
/// Error semantics: any [`wasmos_handoff::HandoffError`] aborts the
/// state machine with `phase = InitState::Handoff` /
/// `cause = InitErrorCause::HandoffFailure`. The `subsystem` field
/// carries the specific `HandoffError::subsystem_hint` (e.g.
/// `control-plane.requirements`) so operator dashboards can distinguish
/// declined delegations from missing capabilities. This choice aligns
/// with the ADR-0006 §26 "structured record stays in the bootstrap
/// log" contract — the log still carries the paired `handoff` start /
/// failure events emitted by `perform_handoff` itself.
pub(crate) fn run_handoff_slot<O>(
    orchestrator: &mut O,
    machine: &MachineGraph,
    providers: &ProviderRegistry,
    resolved: &ResolvedGraph,
    #[cfg(feature = "cm-selector")] cm_info: Option<&CmProviderInfo>,
    log: &mut BootstrapLog,
) -> Result<HandoffReport, InitError>
where
    O: wasmos_handoff::ControlPlaneOrchestrator,
{
    let orchestrator_name: String = orchestrator.name().into();

    // `HandoffContext` consumes its inputs. We can't move the caller's
    // `providers` / `log` (the caller still needs them for `BootResult`),
    // so hand the context clones — this matches Phase 9's design: the
    // orchestrator gets an owned snapshot of the boot floor's state,
    // and the caller retains authoritative copies to publish back on
    // `BootResult`. The clone is O(providers.len() + log.len()) and
    // runs once per boot.
    let ctx_machine = machine_to_bootstrap_capabilities(machine);
    let ctx_providers = providers.clone();
    let ctx_graphs = stub_graphs_from_resolved(resolved);
    let ctx_log = log.clone();

    let base_context = wasmos_handoff::HandoffContext::new(
        ctx_machine,
        ctx_providers,
        ctx_graphs,
        ctx_log,
    );

    #[cfg(feature = "cm-selector")]
    let cm_summary_for_report: Option<CmProviderSummary> =
        cm_info.map(cm_provider_summary_from_info);
    #[cfg(not(feature = "cm-selector"))]
    let cm_summary_for_report: Option<CmProviderSummary> = None;

    let context = match cm_summary_for_report.clone() {
        Some(summary) => base_context.with_cm_provider(summary),
        None => base_context,
    };

    // Emit our own "handoff → <name>" event into the *outer* log
    // before delegating. `perform_handoff` also emits a transition
    // event, but that one lands on the log clone that moves into the
    // orchestrator, so it is invisible to callers who read
    // `BootResult.log`. Mirroring the event here keeps the outer log
    // authoritative on "did we cross the HANDOFF slot" without needing
    // to reason about which log ended up where.
    log.emit(
        wasmos_bootstrap_log::EventBuilder::new(
            "handoff",
            alloc::format!("handoff → {orchestrator_name}"),
        )
        .with_subsystem("control-plane")
        .with_data("orchestrator", orchestrator_name.as_str())
        .build(),
    );

    match wasmos_handoff::perform_handoff(orchestrator, context) {
        Ok(()) => {
            log.info(
                "handoff",
                alloc::format!("handoff complete → {orchestrator_name}").as_str(),
            );
            Ok(HandoffReport {
                orchestrator_name,
                cm_provider: cm_summary_for_report,
            })
        }
        Err(err) => {
            log.error(
                "handoff",
                alloc::format!("handoff failed: {err}").as_str(),
            );
            Err(map_handoff_error(err))
        }
    }
}

/// Project the Phase-8 [`CmProviderInfo`] into the wasmos-handoff-owned
/// [`CmProviderSummary`] shape. Lives on wasmos-init because
/// wasmos-handoff stays wasm-cm-independent (design §21).
#[cfg(feature = "cm-selector")]
fn cm_provider_summary_from_info(info: &CmProviderInfo) -> CmProviderSummary {
    CmProviderSummary {
        name: String::from(info.name),
        kind: match info.kind {
            wasmcm_runtime_api::ProviderKind::Native => wasmos_handoff::CmProviderKind::Native,
            wasmcm_runtime_api::ProviderKind::Portable => wasmos_handoff::CmProviderKind::Portable,
        },
        core_runtime: info.core_runtime.map(String::from),
        wit_version: info.wit_version,
    }
}

/// Lossy projection [`MachineGraph`] → [`wasmos_machine::BootstrapCapabilities`].
/// The `runtime_features` axis is not carried on `MachineGraph`; every
/// other field round-trips. The handoff context does not consume
/// `runtime_features`, so the loss is benign for Phase 9's purpose.
fn machine_to_bootstrap_capabilities(m: &MachineGraph) -> wasmos_machine::BootstrapCapabilities {
    let mut caps = wasmos_machine::BootstrapCapabilities::empty();
    caps.core_wasm_features.clone_from(&m.features_present);
    caps.host_features.clone_from(&m.host_features);
    caps.native_interfaces.clone_from(&m.native_interfaces);
    caps.constraints.clone_from(&m.constraints);
    caps
}

/// Build a [`wasmos_handoff::StubGraphs`] from a [`ResolvedGraph`] — the
/// minimum a [`wasmos_handoff::BootstrapGraphs`] impl needs. Downstream
/// callers that maintain a full Phase-6 [`wasmos_graph::GraphSet`] pass
/// a `GraphSetBridge` directly (see `wasmos-control-plane-ref`); the
/// stub-graphs projection is the "no orchestrator-owned graph" default
/// for callers that only have `run_bootstrap`'s output.
fn stub_graphs_from_resolved(resolved: &ResolvedGraph) -> wasmos_handoff::StubGraphs {
    let mut g = wasmos_handoff::StubGraphs::new();
    for node in &resolved.nodes {
        g.push(node.capability.clone(), node.provider.clone());
    }
    g
}

/// Map [`wasmos_handoff::HandoffError`] → [`InitError`] preserving the
/// specific subsystem hint so operator dashboards distinguish variants.
fn map_handoff_error(err: wasmos_handoff::HandoffError) -> InitError {
    InitError::new(
        InitState::Handoff,
        InitErrorCause::HandoffFailure,
        err.explanation(),
    )
    .with_subsystem(err.subsystem_hint())
}

/// Default orchestrator name when the caller of [`crate::run_bootstrap`]
/// did not thread a specific one in. Uses the `InitConfig.control_plane`
/// hint when set (so `boot-log` shows the operator-configured name even
/// when the concrete orchestrator is a stub) and falls back to
/// `"wasmos-stub-orchestrator"` otherwise.
pub(crate) fn default_orchestrator_name(hint: Option<&str>) -> String {
    match hint {
        Some(name) if !name.is_empty() => String::from(name),
        _ => String::from("wasmos-stub-orchestrator"),
    }
}
