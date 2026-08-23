// ---------------------------------------------------------------------
// Resolver bridge (host + wasm32)
// ---------------------------------------------------------------------

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::ProviderRegistry;
use wasmos_graph::ResolvedGraph;
use wasmos_machine::MachineGraph;

#[cfg(not(target_arch = "wasm32"))]
use wasmos_resolver::system::{ResolveInitError, ResolveInitErrorCause, SystemResolver};

use crate::{InitConfig, InitError, InitErrorCause, InitState};

/// Invoke [`SystemResolver::resolve`] on host targets, returning the
/// resulting [`ResolvedGraph`] and appending diagnostic entries to the
/// bootstrap log for every warning + skip the resolver recorded. The
/// resolver's `ResolveInitError` is faithfully mapped onto [`InitError`]
/// so the wasmos-init state-machine phase / cause invariants hold.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_desired_system(
    config: &InitConfig,
    machine: &MachineGraph,
    providers: &ProviderRegistry,
    log: &mut BootstrapLog,
) -> Result<ResolvedGraph, InitError> {
    let resolver = SystemResolver::new(machine, providers);
    let graph = resolver
        .resolve(&config.desired_system)
        .map_err(map_resolver_error)?;

    // Fold non-fatal resolver diagnostics into the bootstrap log so
    // operator UX sees them alongside phase transitions. The graph
    // itself still carries the structured records for tooling that
    // wants them typed.
    for w in &graph.warnings {
        log.warn(
            "plan",
            alloc::format!(
                "preferred `{}` unsatisfied: {}",
                w.capability, w.message
            ),
        );
    }
    for s in &graph.skipped {
        log.info(
            "plan",
            alloc::format!(
                "skipped `{}` ({:?}): {}",
                s.capability, s.class, s.reason
            ),
        );
    }
    for n in &graph.nodes {
        log.info(
            "plan",
            alloc::format!(
                "resolved `{}` → `{}` ({})",
                n.capability, n.provider.id, n.provenance
            ),
        );
    }
    Ok(graph)
}

/// On wasm32 the resolver crate is not linked (it pulls `std`). The
/// wasm32 `init` export runs with an empty [`ProviderRegistry`], so
/// there is nothing to resolve — an empty [`ResolvedGraph`] is returned
/// and any `Required` requirement is surfaced as a bootstrap-log
/// warning (matching the pre-Phase-5 behavior on this target).
#[cfg(target_arch = "wasm32")]
pub(crate) fn resolve_desired_system(
    config: &InitConfig,
    _machine: &MachineGraph,
    providers: &ProviderRegistry,
    log: &mut BootstrapLog,
) -> Result<ResolvedGraph, InitError> {
    // On wasm32 the bootstrap log is discarded at `init` return, so the
    // dynamic capability name is not observable to any caller — the size
    // win from dropping the format-write chain here is real, the fidelity
    // loss is not. See the `init_msg!` macro above for the same rationale
    // applied to `InitError::explanation`.
    for req in &config.desired_system {
        if req.class == wasmos_capability::RequirementClass::Required
            && !providers.has_provider_for(&req.capability)
        {
            log.warn(
                "plan",
                "required capability has no provider (resolver absent on wasm32)",
            );
        }
    }
    Ok(ResolvedGraph::new())
}

/// Map a resolver [`ResolveInitError`] onto the wasmos-init [`InitError`]
/// shape. The resolver's `ResolvePhase` / `ResolveInitErrorCause` are
/// promoted to the top-level `InitState` / `InitErrorCause` slots and
/// the `subsystem` / `requirement` / `provider` context is preserved.
#[cfg(not(target_arch = "wasm32"))]
fn map_resolver_error(err: ResolveInitError) -> InitError {
    let (phase, cause) = match err.cause {
        ResolveInitErrorCause::UnsatisfiedRequirement => {
            (InitState::Planning, InitErrorCause::UnsatisfiedRequirement)
        }
        ResolveInitErrorCause::PolicyForbidden => {
            (InitState::Validating, InitErrorCause::PolicyForbidden)
        }
    };
    let mut mapped = InitError::new(phase, cause, err.explanation);
    if let Some(s) = err.subsystem {
        mapped = mapped.with_subsystem(s);
    }
    if let Some(r) = err.requirement {
        mapped = mapped.with_requirement(r);
    }
    if let Some(p) = err.provider {
        mapped = mapped.with_provider(p);
    }
    mapped
}
