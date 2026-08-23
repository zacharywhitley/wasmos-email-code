//! Phase-9-independent projection of the Phase-8 Component Model
//! selector output — [`CmProviderSummary`] and [`CmProviderKind`].
//!
//! Kept locally so `wasmos-handoff` stays wasm-cm-independent by
//! contract (design §21). The `wasmos-init` side owns the conversion
//! from `wasmcm_runtime_api::ProviderInfo` into this summary at the
//! moment both `cm-selector` and `handoff` features are on.

use alloc::string::String;
use core::fmt;

/// Opaque summary of the Component Model provider the boot floor picked
/// (Phase-8 `wasmcm-selector` output), carried on [`HandoffContext`] so
/// the orchestrator can verify the running CM provider matches its
/// expectations without reaching across the workspace boundary for the
/// wasm-cm types.
///
/// The Phase-9 crate deliberately owns its own shape rather than
/// re-exporting `wasmcm_runtime_api::ProviderInfo`: `wasmos-handoff` is
/// wasm-cm-independent by contract (design §21), so any wasm-cm-specific
/// type would violate the "handoff carries opaque handles" invariant.
/// The `wasmos-init` side owns the conversion from
/// `CmProviderInfo` (its own re-export of `wasmcm_runtime_api::ProviderInfo`)
/// into this summary at the moment both `cm-selector` and `handoff`
/// features are on.
///
/// Fields mirror `wasmcm_runtime_api::ProviderInfo` verbatim; kept as
/// owned `String` (not `&'static str`) because the summary crosses the
/// handoff boundary and lives inside a `HandoffContext` value that the
/// orchestrator owns.
///
/// [`HandoffContext`]: crate::HandoffContext
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmProviderSummary {
    /// Stable identifier the selector picked (`"wasmtime-native"`,
    /// `"wasmcm-portable"`, …). Match on this string; never parse for
    /// structure.
    pub name: String,
    /// Provider class per ADR-014 §9. `"native"` or `"portable"`.
    pub kind: CmProviderKind,
    /// For portable providers, the Core Wasm engine underneath
    /// (`"wasmtime"`, `"wamr"`, `"chicory"`, `"browser"`). Always `None`
    /// for native providers.
    pub core_runtime: Option<String>,
    /// The `wit/core-engine.wit` semver the provider was built against
    /// (see `wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION`).
    pub wit_version: (u16, u16, u16),
}

/// The two provider classes defined by ADR-014, mirrored locally so
/// `wasmos-handoff` stays wasm-cm-independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmProviderKind {
    /// Delegates to a runtime's native Component Model implementation.
    Native,
    /// `WasmCM`'s own portable CM implementation, over a Core Wasm HAL.
    Portable,
}

impl fmt::Display for CmProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Native => "native",
            Self::Portable => "portable",
        })
    }
}
