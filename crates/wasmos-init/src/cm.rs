// ---------------------------------------------------------------------
// ADR-014 §10 Phase-8 selection bridge (feature-gated, host-only)
// ---------------------------------------------------------------------

use alloc::string::String;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_graph::ResolvedGraph;
use wasmos_machine::MachineGraph;

use crate::{
    CmProviderInfo, InitError, InitErrorCause, InitState, SelectionConfig, SelectionError,
    SelectionMode, SelectionResult,
};

/// Invoke [`wasmcm_selector::select`] when the resolver bound a
/// `component-model` capability. Returns `(None, None)` for the
/// no-CM-in-desired-system path (a clean no-op — the selector never
/// runs, so a build with no providers compiled in still boots
/// happily).
///
/// The mode override lets the deprecated
/// `wasmos_cm_selector::run_bootstrap_with_cm` compatibility shim keep
/// its explicit-mode semantics without a second selector round-trip;
/// `run_bootstrap` itself always passes `None` (default machine-derived
/// mode).
///
/// # Errors
///
/// Selector failures are mapped onto [`InitError`] at
/// `InitState::Instantiating` /
/// `InitErrorCause::ProviderInstantiationFailure` with
/// `subsystem = "component-model"`.
#[doc(hidden)]
pub fn maybe_select_cm(
    resolved: &ResolvedGraph,
    machine: &MachineGraph,
    mode_override: Option<SelectionMode>,
    log: &mut BootstrapLog,
) -> Result<(Option<SelectionResult>, Option<CmProviderInfo>), InitError> {
    let needs_cm = resolved
        .nodes
        .iter()
        .any(|n| n.capability.as_str() == "component-model");

    if !needs_cm {
        log.info(
            "component-model",
            "no component-model capability resolved; skipping selector",
        );
        return Ok((None, None));
    }

    let config = if let Some(explicit) = mode_override {
        SelectionConfig::new(explicit)
    } else {
        default_selection_config(machine)
    };

    match wasmcm_selector::select(config) {
        Ok(sel) => {
            let info = describe_selection(&sel);
            log.info(
                "component-model",
                render_selection_log_line(&info).as_str(),
            );
            Ok((Some(sel), Some(info)))
        }
        Err(err) => {
            log.error(
                "component-model",
                alloc::format!("selector failed: {err}").as_str(),
            );
            Err(map_selection_error(err))
        }
    }
}

/// Machine-derived default [`SelectionConfig`] — [`SelectionMode::Auto`]
/// when the machine advertises native Component-Model support,
/// [`SelectionMode::Portable`] otherwise. Mirrors
/// `wasmos_cm_selector::select_from_machine_default`.
fn default_selection_config(machine: &MachineGraph) -> SelectionConfig {
    if machine.component_model_native {
        SelectionConfig::new(SelectionMode::Auto)
    } else {
        SelectionConfig::new(SelectionMode::Portable)
    }
}

// `SelectionResult::describe` only exists when a provider Cargo
// feature is enabled (the enum has no variants otherwise, and inherent
// impls on an uninhabited enum are elided by wasmcm-selector to keep
// default-features builds warning-free). This shim mirrors that gating
// so the Phase-8 driver above type-checks in every combination.
#[cfg(any(feature = "wasmtime-core", feature = "wasmtime-native"))]
fn describe_selection(sel: &SelectionResult) -> CmProviderInfo {
    sel.describe()
}

#[cfg(not(any(feature = "wasmtime-core", feature = "wasmtime-native")))]
fn describe_selection(_sel: &SelectionResult) -> CmProviderInfo {
    // `SelectionResult` has no variants in this configuration, so a
    // valid `&SelectionResult` cannot exist at runtime; the `Ok(sel)`
    // arm above is statically dead (the selector short-circuits with
    // `NoProviderRegistered`). Emit a placeholder so the type check
    // succeeds without pulling `unreachable!` into a `no_std` build.
    CmProviderInfo {
        name: "<no-providers-compiled-in>",
        kind: wasmcm_runtime_api::ProviderKind::Portable,
        core_runtime: None,
        wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
    }
}

/// One-line rendering of the selected provider — matches the format
/// `wasmos-cm-selector` used to emit, so the operator sees the same
/// log line whether they call [`crate::run_bootstrap`] directly or through
/// the deprecated wrapper.
fn render_selection_log_line(info: &CmProviderInfo) -> String {
    let mut out = alloc::format!("selected provider = {}", info.name);
    if let Some(core) = info.core_runtime {
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!(" (core-runtime = {core})"));
    }
    out
}

/// Map [`SelectionError`] → [`InitError`] with the fixed Phase-8
/// state-machine slot filled in.
fn map_selection_error(err: SelectionError) -> InitError {
    InitError::new(
        InitState::Instantiating,
        InitErrorCause::ProviderInstantiationFailure,
        alloc::format!("component-model selection failed: {err}"),
    )
    .with_subsystem("component-model")
}
