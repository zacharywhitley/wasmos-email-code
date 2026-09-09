//! `wasmcm-selector` — ADR-014 Phase 5 provider-selection layer.
//!
//! Per [ADR-014 §9 Runtime Selection] and §16 Design Principles
//! ("Provider choice remains observable"), consumers can pin one of
//! three selection modes:
//!
//! - [`SelectionMode::Native`] — pick a Native provider (delegates to
//!   an underlying runtime's own CM impl, e.g. `wasmtime::component::*`).
//! - [`SelectionMode::Portable`] — pick a Portable provider (WasmCM's
//!   own CM impl over a Core Wasm HAL).
//! - [`SelectionMode::Auto`] — try Native first, fall back to Portable.
//!
//! The set of *available* providers is determined at compile time by
//! Cargo features:
//!
//! | Feature           | Provider variant                     | ADR-014 phase |
//! | ----------------- | ------------------------------------ | ------------- |
//! | `wasmtime-core`   | `SelectionResult::WasmtimeCore`      | Phase 3       |
//! | `wasmtime-native` | `SelectionResult::WasmtimeNative`    | Phase 4       |
//!
//! # Why an enum, not `Box<dyn ComponentRuntime<...>>`
//!
//! [`wasmcm_runtime_api::ComponentRuntime`] has four associated types
//! (`ComponentHandle`, `InstanceHandle`, `FuncHandle`, `Error`) that
//! defeat `Box<dyn ComponentRuntime>` without an intermediate
//! type-erased wrapper trait (`AnyComponentRuntime`) whose handles are
//! `Any + TypeId` opaque values. That wrapper is future work — the
//! finite provider set ADR-014 §Two Wasmtime providers enumerates
//! makes a Rust `enum` a strictly simpler match. Every consumer that
//! needs a specific provider's concrete handle types can pattern-match
//! on [`SelectionResult`]; consumers that only need `describe()`
//! introspection use `SelectionResult::describe` directly (the method
//! is only present when a provider feature is enabled).
//!
//! If a downstream ever needs full trait-object dispatch across
//! providers, introduce `AnyComponentRuntime` then; the selector's
//! public API can grow a second entry point (`select_boxed()`)
//! without breaking the enum-based path.
//!
//! [ADR-014 §9 Runtime Selection]: ../../../docs/decisions/ADR-014-provider-architecture.md

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

// `ComponentRuntime` is only referenced from provider-gated code
// (each provider variant delegates `describe()` to its underlying
// impl). Import it conditionally to keep the default-features build
// free of unused-import warnings.
#[cfg(any(
    feature = "wasmtime-core",
    feature = "wasmtime-native",
    feature = "wamr-portable"
))]
use wasmcm_runtime_api::ComponentRuntime;
use wasmcm_runtime_api::{ProviderInfo, ProviderKind};

/// Which provider class to pick, per ADR-014 §9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// Only accept a Native provider. Fail if none is registered.
    Native,
    /// Only accept a Portable provider. Fail if none is registered.
    Portable,
    /// Prefer Native; fall back to Portable if no Native provider is
    /// registered. Fail only if neither is registered.
    Auto,
}

impl fmt::Display for SelectionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SelectionMode::Native => "native",
            SelectionMode::Portable => "portable",
            SelectionMode::Auto => "auto",
        })
    }
}

/// A resolved provider request, ready to hand to [`select`].
#[derive(Debug, Clone, Copy)]
pub struct SelectionConfig {
    /// The class-of-provider request.
    pub mode: SelectionMode,

    /// Optional pin to a specific provider by its
    /// [`ProviderInfo::name`]. When set, the selector requires an
    /// exact match against that name from the compile-time-enabled
    /// provider set and ignores `mode` (a request for a specific
    /// provider is stricter than a class-of-provider request). Errors
    /// with [`SelectionError::PreferredProviderMissing`] if no
    /// registered provider matches.
    pub prefer: Option<&'static str>,
}

impl SelectionConfig {
    /// Construct a selection request in the given mode with no
    /// name-pin.
    #[must_use]
    pub const fn new(mode: SelectionMode) -> Self {
        Self { mode, prefer: None }
    }

    /// Builder-style helper: pin to a specific provider name (see
    /// [`SelectionConfig::prefer`]).
    #[must_use]
    pub const fn with_preference(mut self, name: &'static str) -> Self {
        self.prefer = Some(name);
        self
    }
}

/// The resolved provider handed back by [`select`].
///
/// Each variant owns a *constructed* provider — [`select`] is the
/// entry point that decides which variant to build and does the build,
/// so callers never see uninitialised providers. Match on the variant
/// to reach for concrete-typed operations, or call `describe()` on
/// this type for uniform introspection.
///
/// Variants are `cfg`-gated on the matching feature. A build with no
/// provider features enabled compiles [`SelectionResult`] as an
/// uninhabited-looking (but not `!`) enum; [`select`] on such a build
/// always returns [`SelectionError::NoProviderRegistered`] or
/// [`SelectionError::NoProviderForMode`].
#[non_exhaustive]
pub enum SelectionResult {
    /// The ADR-014 Phase-3 Portable Wasmtime provider — WasmCM CM
    /// semantics over `wasmtime::Module` / `Linker` / `Instance`.
    #[cfg(feature = "wasmtime-core")]
    WasmtimeCore(wasmcm_host_wasmtime_core::WasmtimeCoreRuntime),

    /// The ADR-014 Phase-4 Native Wasmtime provider — thin adapter
    /// over `wasmtime::component::*`.
    #[cfg(feature = "wasmtime-native")]
    WasmtimeNative(wasmcm_host_wasmtime_native::WasmtimeNativeComponentRuntime),

    /// The ADR-014 Portable WAMR provider — WasmCM CM semantics
    /// composed over WAMR treated as a Core Wasm engine.  The wrapper
    /// compiles even with default WAMR features (no C sources); every
    /// HostEngine method returns `UnsupportedFeature` in that case, so
    /// `describe()` still works but `compile()` / `call()` surface a
    /// clean diagnostic. See `hosts/wamr-cm/README.md` for the
    /// `wamr` feature that flips on the real C-source path.
    #[cfg(feature = "wamr-portable")]
    WamrPortable(wasmcm_cm_host_wamr::WamrPortableRuntime),
}

// The `SelectionResult` impls below are gated on at least one
// provider feature being enabled. On a default-features build the
// enum has zero variants and cannot be constructed — `select()`
// short-circuits with [`SelectionError::NoProviderRegistered`] before
// any `SelectionResult` value comes into being. Removing the impls in
// that configuration keeps the `match self { … }` bodies from
// tripping E0004 ("non-exhaustive patterns" on the reference form of
// an uninhabited-by-value enum).
#[cfg(any(
    feature = "wasmtime-core",
    feature = "wasmtime-native",
    feature = "wamr-portable"
))]
impl SelectionResult {
    /// Uniform [`ProviderInfo`] view of the resolved provider.
    ///
    /// Delegates to the underlying provider's `ComponentRuntime::describe`
    /// where a real provider is wired, or to the placeholder's static
    /// descriptor where a variant is still stubbed.
    #[must_use]
    pub fn describe(&self) -> ProviderInfo {
        match self {
            #[cfg(feature = "wasmtime-core")]
            SelectionResult::WasmtimeCore(r) => r.describe(),
            #[cfg(feature = "wasmtime-native")]
            SelectionResult::WasmtimeNative(r) => r.describe(),
            #[cfg(feature = "wamr-portable")]
            SelectionResult::WamrPortable(r) => r.describe(),
        }
    }

    /// The provider class of the resolved provider.
    #[must_use]
    pub fn kind(&self) -> ProviderKind {
        self.describe().kind
    }

    /// The stable name of the resolved provider (from
    /// [`ProviderInfo::name`]).
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.describe().name
    }
}

#[cfg(any(
    feature = "wasmtime-core",
    feature = "wasmtime-native",
    feature = "wamr-portable"
))]
impl fmt::Debug for SelectionResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SelectionResult")
            .field("name", &self.name())
            .field("kind", &self.kind())
            .finish()
    }
}

// On the default-features build the enum has no variants, so a
// `Debug` impl is unreachable in practice; provide a static one so
// downstream generic code (e.g. `Result<SelectionResult,
// SelectionError>: Debug`) still type-checks.
#[cfg(not(any(
    feature = "wasmtime-core",
    feature = "wasmtime-native",
    feature = "wamr-portable"
)))]
impl fmt::Debug for SelectionResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Match on the by-value form — legal for a truly uninhabited
        // enum because no arm is ever taken. `&self` is always
        // inhabited (references are), so we deref-and-move… except
        // we don't own `self`. Fall back to a formatter constant:
        // this arm can never actually execute (see above).
        let _ = self;
        f.write_str("SelectionResult(<no providers registered>)")
    }
}

// -----------------------------------------------------------------------------
// Registry helpers
// -----------------------------------------------------------------------------

/// One entry in the compile-time provider registry. Each Cargo
/// feature that enables a provider contributes exactly one entry.
#[derive(Debug, Clone, Copy)]
struct RegistryEntry {
    info: ProviderInfo,
}

/// The full compile-time set of providers that this build knows how
/// to construct.
///
/// Order is significant for [`SelectionMode::Auto`]: Native providers
/// are listed first so `Auto` picks them first.
///
/// Backed by a `static` so the returned slice is unambiguously
/// `'static`. Cargo `#[cfg]` gates inside the array literal drop
/// entries whose features are not enabled — with no features the
/// slice is empty (length-0 array).
static REGISTRY: &[RegistryEntry] = &[
    #[cfg(feature = "wasmtime-native")]
    RegistryEntry {
        info: ProviderInfo {
            name: "wasmtime-native",
            kind: ProviderKind::Native,
            core_runtime: None,
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        },
    },
    #[cfg(feature = "wasmtime-core")]
    RegistryEntry {
        info: ProviderInfo {
            name: "wasmtime-core",
            kind: ProviderKind::Portable,
            core_runtime: Some("wasmtime"),
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        },
    },
    #[cfg(feature = "wamr-portable")]
    RegistryEntry {
        info: ProviderInfo {
            name: "wamr-portable",
            kind: ProviderKind::Portable,
            core_runtime: Some("wamr"),
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        },
    },
];

fn registry() -> &'static [RegistryEntry] {
    REGISTRY
}

/// Snapshot of every provider this build was compiled with, for
/// diagnostic use. Callers that want to enumerate the registered
/// providers (e.g. to render a `--list-providers` CLI output) use
/// this instead of shelling out through repeated `select` calls.
#[must_use]
pub fn registered_providers() -> Vec<ProviderInfo> {
    registry().iter().map(|e| e.info).collect()
}

// -----------------------------------------------------------------------------
// select()
// -----------------------------------------------------------------------------

/// Resolve a [`SelectionConfig`] against the compile-time provider
/// registry and construct the chosen provider.
///
/// # Errors
///
/// See [`SelectionError`] for the diagnostic taxonomy — the error
/// message names every provider considered, so a misconfigured build
/// produces an actionable message.
pub fn select(config: SelectionConfig) -> Result<SelectionResult, SelectionError> {
    let reg = registry();

    // Preference pin is stricter than mode — evaluate first.
    if let Some(preferred) = config.prefer {
        let candidate = reg.iter().find(|e| e.info.name == preferred).copied();
        return match candidate {
            Some(entry) => build(entry.info.name).ok_or(SelectionError::PreferredProviderMissing {
                requested: preferred,
                available: registered_names(),
            }),
            None => Err(SelectionError::PreferredProviderMissing {
                requested: preferred,
                available: registered_names(),
            }),
        };
    }

    // Mode-driven selection. Auto tries Native then Portable.
    let mut order: [Option<ProviderKind>; 2] = match config.mode {
        SelectionMode::Native => [Some(ProviderKind::Native), None],
        SelectionMode::Portable => [Some(ProviderKind::Portable), None],
        SelectionMode::Auto => [Some(ProviderKind::Native), Some(ProviderKind::Portable)],
    };

    // If no providers at all were compiled in, short-circuit with a
    // dedicated error — the misconfiguration is qualitatively
    // different from "you asked for Native but only Portable is
    // registered".
    if reg.is_empty() {
        return Err(SelectionError::NoProviderRegistered);
    }

    for kind in order.iter_mut().flatten() {
        // Find the first entry of the requested kind and build it.
        if let Some(entry) = reg.iter().find(|e| e.info.kind == *kind) {
            if let Some(result) = build(entry.info.name) {
                return Ok(result);
            }
        }
    }

    Err(SelectionError::NoProviderForMode {
        mode: config.mode,
        available: registered_names(),
    })
}

/// Dispatch to the concrete constructor for a named provider.
///
/// Returns `None` if the provider is not compiled in *or* is a
/// placeholder without a wired constructor. Callers already
/// distinguish the two error surfaces at the [`select`] level.
fn build(name: &'static str) -> Option<SelectionResult> {
    #[cfg(feature = "wasmtime-core")]
    {
        if name == "wasmtime-core" {
            // If construction fails, surface as `None` for now —
            // ADR-014 §9 does not spell out a fallback policy inside a
            // successful mode match. Later phases can widen
            // `SelectionError` with a `ConstructionFailed` arm.
            return wasmcm_host_wasmtime_core::WasmtimeCoreRuntime::new()
                .ok()
                .map(SelectionResult::WasmtimeCore);
        }
    }

    #[cfg(feature = "wasmtime-native")]
    {
        if name == "wasmtime-native" {
            return wasmcm_host_wasmtime_native::WasmtimeNativeComponentRuntime::new()
                .ok()
                .map(SelectionResult::WasmtimeNative);
        }
    }

    #[cfg(feature = "wamr-portable")]
    {
        if name == "wamr-portable" {
            return wasmcm_cm_host_wamr::WamrPortableRuntime::new()
                .ok()
                .map(SelectionResult::WamrPortable);
        }
    }

    // The `_ = name` line keeps `name` "used" on default-feature
    // builds where every `cfg` block above is stripped and the
    // parameter would otherwise trigger an `unused_variables` lint.
    let _ = name;
    None
}

fn registered_names() -> Vec<&'static str> {
    registry().iter().map(|e| e.info.name).collect()
}

// -----------------------------------------------------------------------------
// SelectionError
// -----------------------------------------------------------------------------

/// The failure taxonomy for [`select`].
///
/// Every variant renders a message that names the providers the
/// selector considered — the ADR-014 §16 principle "provider choice
/// remains observable" applies to failed selections too, not just
/// successful ones. A misconfigured build produces a message that
/// tells the operator which features to flip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionError {
    /// The build has no providers enabled at all — no
    /// `--features wasmtime-core` / `wasmtime-native` on the command
    /// line. Distinct from [`Self::NoProviderForMode`] because the
    /// remediation is different (add a feature vs. ask for a mode
    /// that matches what's already registered).
    NoProviderRegistered,

    /// The requested [`SelectionMode`] matches no registered
    /// provider. `available` lists the names that *are* registered
    /// so the diagnostic points the operator at what they have.
    NoProviderForMode {
        /// The mode that was requested.
        mode: SelectionMode,
        /// Every provider name the current build carries.
        available: Vec<&'static str>,
    },

    /// [`SelectionConfig::prefer`] pinned a name that no registered
    /// provider matches. `available` lists what *is* registered.
    PreferredProviderMissing {
        /// The name the caller asked for.
        requested: &'static str,
        /// Every provider name the current build carries.
        available: Vec<&'static str>,
    },
}

impl fmt::Display for SelectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SelectionError::NoProviderRegistered => f.write_str(
                "no ComponentRuntime providers were compiled into this build; \
                 enable one of the `wasmcm-selector` provider features \
                 (e.g. `--features wasmtime-core`) — see ADR-014 §9",
            ),
            SelectionError::NoProviderForMode { mode, available } => {
                write!(
                    f,
                    "no {mode} ComponentRuntime provider is registered in this build; \
                     available: {}",
                    fmt_names(available),
                )
            }
            SelectionError::PreferredProviderMissing {
                requested,
                available,
            } => write!(
                f,
                "requested provider `{requested}` is not registered in this build; \
                 available: {}",
                fmt_names(available),
            ),
        }
    }
}

fn fmt_names(names: &[&'static str]) -> String {
    use core::fmt::Write as _;
    let mut out = String::from("[");
    for (i, n) in names.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{n}");
    }
    out.push(']');
    out
}

// -----------------------------------------------------------------------------
// tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // 1. Default-feature build: no providers registered.
    #[cfg(not(any(
        feature = "wasmtime-core",
        feature = "wasmtime-native",
        feature = "wamr-portable"
    )))]
    #[test]
    fn select_native_with_no_native_provider_errors_clearly() {
        let err = select(SelectionConfig::new(SelectionMode::Native))
            .expect_err("no providers registered — Native selection must fail");
        // The specific arm on an empty build is
        // NoProviderRegistered — the mode-specific error only fires
        // when *some* providers are registered but none match.
        assert!(matches!(err, SelectionError::NoProviderRegistered));
        let msg = alloc::format!("{err}");
        assert!(msg.contains("no ComponentRuntime providers"), "msg = {msg}");
        assert!(msg.contains("ADR-014"), "msg = {msg}");
    }

    // Fallback for the same shape when *some* feature is enabled but
    // Native is not — the mode-specific error must name the missing
    // class and list what IS available.
    #[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
    #[test]
    fn select_native_with_no_native_provider_errors_clearly() {
        let err = select(SelectionConfig::new(SelectionMode::Native))
            .expect_err("no Native provider registered — Native selection must fail");
        match err {
            SelectionError::NoProviderForMode { mode, available } => {
                assert_eq!(mode, SelectionMode::Native);
                assert!(
                    available.contains(&"wasmtime-core"),
                    "available should list wasmtime-core, got {available:?}"
                );
            }
            other => panic!("expected NoProviderForMode, got {other:?}"),
        }
    }

    // 2. Portable selection under `wasmtime-core`.
    #[cfg(feature = "wasmtime-core")]
    #[test]
    fn select_portable_returns_wasmtime_core_when_available() {
        let result = select(SelectionConfig::new(SelectionMode::Portable))
            .expect("Portable selection with wasmtime-core available must succeed");
        assert_eq!(result.name(), "wasmtime-core");
        assert_eq!(result.kind(), ProviderKind::Portable);
        assert!(matches!(result, SelectionResult::WasmtimeCore(_)));
    }

    // 3. Auto with both providers — Native wins.
    #[cfg(all(feature = "wasmtime-core", feature = "wasmtime-native"))]
    #[test]
    fn select_auto_prefers_native_when_available() {
        let result = select(SelectionConfig::new(SelectionMode::Auto))
            .expect("Auto selection with both providers must succeed");
        assert_eq!(result.kind(), ProviderKind::Native);
        assert_eq!(result.name(), "wasmtime-native");
        assert!(matches!(result, SelectionResult::WasmtimeNative(_)));
    }

    // 3b. Explicit Portable mode still picks Portable even with
    // Native available — Auto's preference does not leak into
    // explicit mode requests.
    #[cfg(all(feature = "wasmtime-core", feature = "wasmtime-native"))]
    #[test]
    fn select_portable_ignores_native_when_both_available() {
        let result = select(SelectionConfig::new(SelectionMode::Portable))
            .expect("Portable selection with both providers must succeed");
        assert_eq!(result.kind(), ProviderKind::Portable);
        assert_eq!(result.name(), "wasmtime-core");
    }

    // 3c. Explicit Native mode with only Native available.
    #[cfg(all(feature = "wasmtime-native", not(feature = "wasmtime-core")))]
    #[test]
    fn select_native_returns_wasmtime_native_when_available() {
        let result = select(SelectionConfig::new(SelectionMode::Native))
            .expect("Native selection with wasmtime-native available must succeed");
        assert_eq!(result.kind(), ProviderKind::Native);
        assert_eq!(result.name(), "wasmtime-native");
    }

    // 4. Auto with only Portable — falls back cleanly.
    #[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
    #[test]
    fn select_auto_falls_back_to_portable() {
        let result = select(SelectionConfig::new(SelectionMode::Auto))
            .expect("Auto fallback to Portable must succeed when only wasmtime-core is enabled");
        assert_eq!(result.kind(), ProviderKind::Portable);
        assert_eq!(result.name(), "wasmtime-core");
    }

    // 5. Preference pin selects a specific provider.
    #[cfg(feature = "wasmtime-core")]
    #[test]
    fn select_prefer_by_name_selects_specific_provider() {
        let config = SelectionConfig::new(SelectionMode::Auto).with_preference("wasmtime-core");
        let result = select(config).expect("preference for a registered provider must succeed");
        assert_eq!(result.name(), "wasmtime-core");
    }

    // 5b. Preference pin for an unknown provider gives the
    // diagnostic error, listing what IS available.
    #[cfg(feature = "wasmtime-core")]
    #[test]
    fn select_prefer_by_name_missing_provider_errors_clearly() {
        let config = SelectionConfig::new(SelectionMode::Auto).with_preference("does-not-exist");
        let err = select(config).expect_err("unknown provider name must fail");
        match err {
            SelectionError::PreferredProviderMissing {
                requested,
                available,
            } => {
                assert_eq!(requested, "does-not-exist");
                assert!(
                    available.contains(&"wasmtime-core"),
                    "available should list wasmtime-core, got {available:?}"
                );
            }
            other => panic!("expected PreferredProviderMissing, got {other:?}"),
        }
    }

    // 6. describe() delegates to the underlying provider.
    #[cfg(feature = "wasmtime-core")]
    #[test]
    fn selection_result_describe_reports_underlying_provider_info() {
        let result = select(SelectionConfig::new(SelectionMode::Portable))
            .expect("Portable selection must succeed");
        let info = result.describe();
        assert_eq!(info.name, "wasmtime-core");
        assert_eq!(info.kind, ProviderKind::Portable);
        assert_eq!(info.core_runtime, Some("wasmtime"));
        assert_eq!(
            info.wit_version,
            wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION
        );
    }

    // 7. registered_providers() lists everything the build carries.
    #[cfg(feature = "wasmtime-core")]
    #[test]
    fn registered_providers_lists_compiled_in_set() {
        let providers = registered_providers();
        assert!(
            providers.iter().any(|p| p.name == "wasmtime-core"),
            "wasmtime-core must appear in the registry, got {providers:?}"
        );
    }

    // ---- ADR-014 wamr-portable provider (this crate's feature) ----

    // 8. Portable selection under `wamr-portable` (and only wamr-portable).
    //    Gated `not(feature = "wasmtime-core")` so it doesn't collide
    //    with test #2 which claims Portable → wasmtime-core; registry
    //    order (wasmtime-core listed first for Portable) means the
    //    wasmtime-core arm wins when both are enabled.
    #[cfg(all(feature = "wamr-portable", not(feature = "wasmtime-core")))]
    #[test]
    fn select_portable_returns_wamr_portable_when_only_wamr_available() {
        let result = select(SelectionConfig::new(SelectionMode::Portable))
            .expect("Portable selection with wamr-portable available must succeed");
        assert_eq!(result.name(), "wamr-portable");
        assert_eq!(result.kind(), ProviderKind::Portable);
        assert!(matches!(result, SelectionResult::WamrPortable(_)));
    }

    // 8b. Preference pin selects wamr-portable specifically.
    #[cfg(feature = "wamr-portable")]
    #[test]
    fn select_prefer_wamr_portable_by_name_selects_wamr_variant() {
        let config = SelectionConfig::new(SelectionMode::Auto).with_preference("wamr-portable");
        let result = select(config)
            .expect("preference for wamr-portable must succeed when the feature is on");
        assert_eq!(result.name(), "wamr-portable");
        assert_eq!(result.kind(), ProviderKind::Portable);
        assert!(matches!(result, SelectionResult::WamrPortable(_)));
    }

    // 8c. describe() for wamr-portable reports the WAMR core runtime.
    #[cfg(feature = "wamr-portable")]
    #[test]
    fn wamr_portable_describe_reports_wamr_core_runtime() {
        let config = SelectionConfig::new(SelectionMode::Auto).with_preference("wamr-portable");
        let result = select(config).expect("wamr-portable selection must succeed");
        let info = result.describe();
        assert_eq!(info.name, "wamr-portable");
        assert_eq!(info.kind, ProviderKind::Portable);
        assert_eq!(info.core_runtime, Some("wamr"));
    }

    // 8d. wamr-portable appears in the registry when compiled in.
    #[cfg(feature = "wamr-portable")]
    #[test]
    fn registered_providers_lists_wamr_portable_when_enabled() {
        let providers = registered_providers();
        assert!(
            providers.iter().any(|p| p.name == "wamr-portable"),
            "wamr-portable must appear in the registry, got {providers:?}"
        );
    }
}
