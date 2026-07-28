//! `wasmos-cm-selector` — the ADR-014 §10 Phase-8 bridge from
//! wasmos-machine's [`FeatureCreature`]-produced capability snapshot
//! to `wasmcm-selector`'s provider-selection layer.
//!
//! # Position in the wasmos bootstrap
//!
//! ```text
//!   Phase 2  FeatureCreature -> BootstrapCapabilities -> MachineGraph
//!   Phase 5  SystemResolver  -> ResolvedGraph
//!   ...
//!   Phase 8  THIS CRATE:      MachineGraph + operator mode ->
//!                             SelectionConfig -> wasmcm_selector::select
//!                             -> (SelectionResult, ProviderInfo)
//!   Phase 10 wasmos-inspect   -> WitComponentModelSelection (operator UX)
//! ```
//!
//! The [`wasmos_init::run_bootstrap`] state machine does not itself
//! call the selector — `wasmos-init` is intentionally
//! CM-implementation-agnostic and does not depend on `wasm-cm`. This
//! crate is the thin composition layer that stitches the two
//! together at the point where a CM implementation actually needs to
//! be chosen ([ADR-0006](../../../docs/adr/0006-wasmos-init-bootstrap.md)
//! §19–§20 "Phase 8").
//!
//! # What FeatureCreature contributes
//!
//! [`BootstrapCapabilities::has_native_component_model`] is the
//! single bit that biases the default [`SelectionMode`]:
//!
//! * `true` — the surrounding runtime advertises native CM support.
//!   `select_from_capabilities` picks [`SelectionMode::Auto`] so the
//!   selector prefers a Native provider (e.g. `wasmtime-native`)
//!   and falls back to Portable only if that provider is not
//!   compiled in.
//! * `false` — the runtime does not advertise native CM. Native
//!   Wasmtime is still constructible if the Cargo feature is on
//!   (the crate links `wasmtime` regardless of what the *adopted*
//!   runtime supports), but the honest mapping of FeatureCreature's
//!   output is `SelectionMode::Portable`.
//!
//! Operators can override the default at any time by passing a
//! [`SelectionMode`] explicitly to [`select_from_machine`] or by
//! constructing a [`SelectionConfig`] with
//! [`SelectionConfig::with_preference`] to pin a specific
//! provider by name.
//!
//! # What Cargo features contribute
//!
//! The compile-time provider set is controlled by
//! `wasmcm-selector`'s features, forwarded here as this crate's
//! `wasmtime-core` and `wasmtime-native` features. FeatureCreature's
//! runtime probes never widen this set — a build with only
//! `wasmtime-core` enabled will refuse an operator's `Native` request
//! with [`SelectionError::NoProviderForMode`], even if the runtime
//! *would* have supported native CM.
//!
//! ADR-014 §16 "Provider choice remains observable" applies at both
//! ends of this pipeline: [`ProviderInfo`] on the successful path,
//! and a [`SelectionError`] variant naming every registered provider
//! on the failure path.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
// Doc-comment prose deliberately uses brand nouns (WasmOS, WasmCM,
// FeatureCreature) without backticks — same pattern as sibling
// wasmos crates.
#![allow(clippy::doc_markdown)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::format;
use alloc::string::String;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::ProviderRegistry;
use wasmos_init::{run_bootstrap, BootResult, InitConfig, InitError};
use wasmos_machine::{BootstrapCapabilities, MachineGraph, ProbeSource};

// Re-exports so downstream consumers pick everything up from one
// crate. `wasmos-inspect` and operator UX code never has to know
// which repo the provider descriptor type lives in.
pub use wasmcm_runtime_api::{ProviderInfo, ProviderKind, COMPONENT_RUNTIME_WIT_VERSION};
pub use wasmcm_selector::{
    registered_providers, select, SelectionConfig, SelectionError, SelectionMode, SelectionResult,
};

// ---------------------------------------------------------------------
// FeatureCreature -> SelectionConfig adapter
// ---------------------------------------------------------------------

/// Map a [`BootstrapCapabilities`] snapshot to a
/// [`SelectionConfig`].
///
/// The mapping is the ADR-014 §10 default policy:
///
/// * `has_native_component_model() == true`  →
///   [`SelectionMode::Auto`] (prefer Native, fall back to Portable).
/// * `has_native_component_model() == false` →
///   [`SelectionMode::Portable`] (WasmCM's own CM implementation
///   over the Core Wasm the runtime does support).
///
/// The returned config has no [`SelectionConfig::prefer`] pin.
/// Callers that want to force a specific provider name use
/// [`SelectionConfig::with_preference`] on the returned value.
#[must_use]
pub fn select_from_capabilities(caps: &BootstrapCapabilities) -> SelectionConfig {
    if caps.has_native_component_model() {
        SelectionConfig::new(SelectionMode::Auto)
    } else {
        SelectionConfig::new(SelectionMode::Portable)
    }
}

/// Read the [`MachineGraph`]'s pre-computed
/// [`MachineGraph::component_model_native`] flag and return the
/// same mapping as [`select_from_capabilities`].
///
/// Prefer this on the post-probe path — `MachineGraph` is the
/// bootstrap-durable record of what FeatureCreature reported and
/// what the resolver rank pass consumed, so keying the selector off
/// the same struct guarantees the two views agree.
#[must_use]
pub fn select_from_machine_default(machine: &MachineGraph) -> SelectionConfig {
    if machine.component_model_native {
        SelectionConfig::new(SelectionMode::Auto)
    } else {
        SelectionConfig::new(SelectionMode::Portable)
    }
}

// ---------------------------------------------------------------------
// One-shot: MachineGraph -> SelectionResult
// ---------------------------------------------------------------------

/// One-shot: derive a [`SelectionConfig`] from `machine` (via
/// [`select_from_machine_default`]) unless `mode` is `Some(_)`, then
/// call [`wasmcm_selector::select`].
///
/// # Errors
///
/// Propagates every [`SelectionError`] variant unchanged. Callers
/// that want the selector's diagnostic message rendered into the
/// bootstrap log use [`run_bootstrap_with_cm`] instead.
pub fn select_from_machine(
    machine: &MachineGraph,
    mode: Option<SelectionMode>,
) -> Result<SelectionResult, SelectionError> {
    let mut config = select_from_machine_default(machine);
    if let Some(explicit) = mode {
        config = SelectionConfig::new(explicit);
    }
    select(config)
}

// ---------------------------------------------------------------------
// BootstrapWithCm — enriched BootResult
// ---------------------------------------------------------------------

/// The [`BootResult`] wrapper produced by [`run_bootstrap_with_cm`].
///
/// Holds the underlying `wasmos-init` boot output plus the resolved
/// Component-Model provider. `selection` is the concrete provider
/// object that carries a running `wasmtime::Engine` (or equivalent);
/// `info` is the [`ProviderInfo`] descriptor that operator UX
/// consumes.
///
/// `selection` and `info` are both `Option` because a bootstrap can
/// resolve without a `component-model` requirement — in that case
/// the Phase-8 hook records nothing and downstream introspection
/// renders `component-model: (unbound)`.
#[derive(Debug)]
pub struct BootstrapWithCm {
    /// The base `wasmos-init` boot output.
    pub boot: BootResult,
    /// The constructed provider, `None` if no `component-model`
    /// capability was resolved.
    pub selection: Option<SelectionResult>,
    /// [`ProviderInfo`] descriptor mirroring `selection`. Duplicated
    /// out for cheap read access — operator introspection uses only
    /// this field and never has to unwrap the trait-carrying enum.
    pub info: Option<ProviderInfo>,
}

// ---------------------------------------------------------------------
// run_bootstrap_with_cm — the Phase-8 entry point
// ---------------------------------------------------------------------

/// Drive [`run_bootstrap`] and then — if the resolver bound a
/// `component-model` capability — resolve a
/// `ComponentRuntime` provider via [`wasmcm_selector::select`],
/// biased by the machine graph FeatureCreature produced.
///
/// * `mode` — `None` uses the [`select_from_machine_default`]
///   mapping; `Some(m)` forces a specific mode.
/// * A CM selection failure lands as a
///   [`InitError`] with `phase = InitState::Instantiating` and
///   `cause = InitErrorCause::ProviderInstantiationFailure`, so the
///   bootstrap state machine's failure taxonomy stays uniform.
///
/// The bootstrap log gains one info event per successful selection
/// and one error event per failure, both tagged `subsystem =
/// "component-model"`.
///
/// # Errors
///
/// Propagates [`InitError`] from the underlying bootstrap or from
/// the CM selection step. See [`InitErrorCause`] for the discriminant.
///
/// [`InitErrorCause`]: wasmos_init::InitErrorCause
pub fn run_bootstrap_with_cm<S: ProbeSource>(
    config: InitConfig,
    probe: &S,
    runtime_label: &str,
    providers: ProviderRegistry,
    mode: Option<SelectionMode>,
) -> Result<BootstrapWithCm, InitError> {
    let mut boot = run_bootstrap(config, probe, runtime_label, providers)?;

    // Was `component-model` resolved? If the resolver did not bind
    // it (Optional / not requested), the Phase-8 hook is a no-op.
    let needs_cm = boot
        .resolved
        .nodes
        .iter()
        .any(|n| n.capability.as_str() == "component-model");

    if !needs_cm {
        boot.log.info(
            "component-model",
            "no component-model capability resolved; skipping selector",
        );
        return Ok(BootstrapWithCm {
            boot,
            selection: None,
            info: None,
        });
    }

    // Selection. Any error is remapped onto the Phase-8 slot of the
    // bootstrap state machine so downstream Phase-9 handoff sees the
    // same InitError shape regardless of whether the underlying cause
    // was resolver-side or selector-side.
    match select_from_machine(&boot.machine, mode) {
        Ok(sel) => {
            let info = describe_selection(&sel);
            boot.log.info(
                "component-model",
                render_selection_log_line(&info).as_str(),
            );
            Ok(BootstrapWithCm {
                boot,
                selection: Some(sel),
                info: Some(info),
            })
        }
        Err(err) => {
            boot.log
                .error("component-model", format!("selector failed: {err}").as_str());
            Err(map_selection_error(err))
        }
    }
}

// `SelectionResult::describe` is only defined when at least one
// provider Cargo feature is enabled (the enum has no variants
// otherwise, and inherent impls on an uninhabited enum are elided
// by wasmcm-selector to keep default-features builds warning-free).
// This shim mirrors that gating so the Phase-8 driver above type-
// checks in every combination.
#[cfg(any(feature = "wasmtime-core", feature = "wasmtime-native"))]
fn describe_selection(sel: &SelectionResult) -> ProviderInfo {
    sel.describe()
}

#[cfg(not(any(feature = "wasmtime-core", feature = "wasmtime-native")))]
fn describe_selection(_sel: &SelectionResult) -> ProviderInfo {
    // `SelectionResult` has no variants in this configuration, so a
    // valid `&SelectionResult` cannot exist at runtime; the arm
    // above that would call this shim (`Ok(sel)` after
    // `select_from_machine`) is statically dead because the selector
    // returns `Err(NoProviderRegistered)` on every call. Emit a
    // placeholder descriptor so the type check succeeds without
    // pulling `unreachable!` into a `no_std` build.
    ProviderInfo {
        name: "<no-providers-compiled-in>",
        kind: ProviderKind::Portable,
        core_runtime: None,
        wit_version: COMPONENT_RUNTIME_WIT_VERSION,
    }
}

/// Adapter that emits the design §24 shape into the bootstrap log
/// (see [`render_component_model_selection`]).
fn render_selection_log_line(info: &ProviderInfo) -> String {
    let mut out = format!("selected provider = {}", info.name);
    if let Some(core) = info.core_runtime {
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!(" (core-runtime = {core})"));
    }
    out
}

/// Map [`SelectionError`] → [`InitError`] with the fixed Phase-8
/// state-machine slot filled in.
fn map_selection_error(err: SelectionError) -> InitError {
    use wasmos_init::{InitError as IE, InitErrorCause, InitState};
    IE::new(
        InitState::Instantiating,
        InitErrorCause::ProviderInstantiationFailure,
        format!("component-model selection failed: {err}"),
    )
    .with_subsystem("component-model")
}

// ---------------------------------------------------------------------
// Operator-UX render helper
// ---------------------------------------------------------------------

/// Render the resolved [`ProviderInfo`] as the ADR-014 §10 text form:
///
/// ```text
/// component-model:
///     provider: wasmtime-native
/// ```
///
/// or (Portable providers):
///
/// ```text
/// component-model:
///     provider: wasmtime-core
///     core-runtime: wasmtime
/// ```
///
/// `None` (no selection made) renders as:
///
/// ```text
/// component-model:
///     provider: (unbound)
/// ```
///
/// Matches the two-space-plus-tab indentation the rest of
/// [`wasmos-inspect`](../wasmos_inspect/render/index.html)'s
/// renderers use — operator output stays consistent across boot
/// phases.
#[must_use]
pub fn render_component_model_selection(info: Option<&ProviderInfo>) -> String {
    let mut out = String::from("component-model:\n");
    match info {
        None => out.push_str("    provider: (unbound)\n"),
        Some(i) => {
            let _ =
                core::fmt::Write::write_fmt(&mut out, format_args!("    provider: {}\n", i.name));
            if let Some(core) = i.core_runtime {
                let _ = core::fmt::Write::write_fmt(
                    &mut out,
                    format_args!("    core-runtime: {core}\n"),
                );
            }
        }
    }
    out
}

/// Convenience — [`render_component_model_selection`] applied to the
/// [`BootstrapWithCm::info`] field.
#[must_use]
pub fn render_boot_with_cm(boot: &BootstrapWithCm) -> String {
    render_component_model_selection(boot.info.as_ref())
}

// A `BootstrapLog` reference is passed through selection for its
// side-effects on the log. Silences the "unused import" lint on
// default-features builds where the selector always yields
// `NoProviderRegistered` and only the log-side matters.
#[doc(hidden)]
pub fn _drop_log(_log: &BootstrapLog) {}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_machine::WasmFeature;

    fn caps_with(features: &[WasmFeature]) -> BootstrapCapabilities {
        let mut c = BootstrapCapabilities::empty();
        c.core_wasm_features.extend(features.iter().cloned());
        c
    }

    // ----- select_from_capabilities -----

    #[test]
    fn select_from_capabilities_returns_auto_when_native_cm_advertised() {
        let caps = caps_with(&[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel]);
        let cfg = select_from_capabilities(&caps);
        assert_eq!(cfg.mode, SelectionMode::Auto);
        assert!(cfg.prefer.is_none());
    }

    #[test]
    fn select_from_capabilities_returns_portable_when_native_cm_absent() {
        let caps = caps_with(&[WasmFeature::CoreWasm]);
        let cfg = select_from_capabilities(&caps);
        assert_eq!(cfg.mode, SelectionMode::Portable);
        assert!(cfg.prefer.is_none());
    }

    #[test]
    fn select_from_machine_default_agrees_with_capabilities() {
        // The two entry points MUST agree — MachineGraph precomputes
        // `component_model_native` from the same
        // `has_native_component_model()` check.
        let caps = caps_with(&[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel]);
        let graph = MachineGraph::from_capabilities("wasmtime", None, &caps);
        let via_caps = select_from_capabilities(&caps);
        let via_graph = select_from_machine_default(&graph);
        assert_eq!(via_caps.mode, via_graph.mode);
    }

    // ----- render_component_model_selection -----

    #[test]
    fn render_unbound_when_no_selection() {
        let out = render_component_model_selection(None);
        assert!(out.contains("component-model:"));
        assert!(out.contains("provider: (unbound)"));
    }

    #[test]
    fn render_native_omits_core_runtime_line() {
        let info = ProviderInfo {
            name: "wasmtime-native",
            kind: ProviderKind::Native,
            core_runtime: None,
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        };
        let out = render_component_model_selection(Some(&info));
        assert!(out.contains("component-model:"));
        assert!(out.contains("provider: wasmtime-native"));
        assert!(
            !out.contains("core-runtime"),
            "Native providers must not render a core-runtime line, got:\n{out}"
        );
    }

    #[test]
    fn render_portable_includes_core_runtime_line() {
        let info = ProviderInfo {
            name: "wasmtime-core",
            kind: ProviderKind::Portable,
            core_runtime: Some("wasmtime"),
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        };
        let out = render_component_model_selection(Some(&info));
        assert!(out.contains("component-model:"));
        assert!(out.contains("provider: wasmtime-core"));
        assert!(out.contains("core-runtime: wasmtime"));
    }

    // ----- select_from_machine (feature-gated) -----

    #[cfg(feature = "wasmtime-native")]
    #[test]
    fn select_from_machine_native_when_wasmtime_native_feature_on() {
        let caps = caps_with(&[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel]);
        let graph = MachineGraph::from_capabilities("wasmtime", None, &caps);
        let sel = select_from_machine(&graph, None).expect("wasmtime-native must select");
        let info = sel.describe();
        // Auto with Native available → wasmtime-native.
        assert_eq!(info.name, "wasmtime-native");
        assert_eq!(info.kind, ProviderKind::Native);
    }

    #[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
    #[test]
    fn select_from_machine_falls_back_to_portable_when_only_core_feature_on() {
        // Even when the machine advertises native CM, a build without
        // the `wasmtime-native` feature has no Native provider to
        // select — Auto falls back to Portable.
        let caps = caps_with(&[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel]);
        let graph = MachineGraph::from_capabilities("wasmtime", None, &caps);
        let sel = select_from_machine(&graph, None).expect("wasmtime-core must select");
        assert_eq!(sel.describe().name, "wasmtime-core");
        assert_eq!(sel.describe().kind, ProviderKind::Portable);
        assert_eq!(sel.describe().core_runtime, Some("wasmtime"));
    }

    #[cfg(not(any(feature = "wasmtime-core", feature = "wasmtime-native")))]
    #[test]
    fn select_from_machine_errors_cleanly_when_no_features_enabled() {
        let caps = caps_with(&[WasmFeature::CoreWasm]);
        let graph = MachineGraph::from_capabilities("wasmtime", None, &caps);
        let err = select_from_machine(&graph, None)
            .expect_err("no providers registered — selection must fail");
        // Portable with no providers is `NoProviderRegistered`.
        match err {
            SelectionError::NoProviderRegistered
            | SelectionError::NoProviderForMode { .. } => {}
            other => panic!("unexpected error variant: {other:?}"),
        }
    }
}
