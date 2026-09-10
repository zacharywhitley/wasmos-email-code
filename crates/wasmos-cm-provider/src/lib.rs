//! `wasmos-cm-provider` — Phase 8 of the wasmos-init bootstrap
//! (ADR-0006 §19-§20).
//!
//! `WasmCM` is not a hard-coded boot path in wasmos. Per §20, the whole
//! point of the phased design is that `WasmCM`'s `runtime-guest.wasm` is
//! *one* provider of the `component-model` capability, sitting in the
//! same [`ProviderRegistry`] as every other capability implementation
//! and picked by the Phase 5 resolver through the same
//! capability-selection machinery.
//!
//! This crate is nothing more than the two factory functions that
//! produce the [`Provider`] values so a builder / boot orchestrator can
//! hand them to the registry:
//!
//! * [`wasmcm_component_model_provider`] — the synthesized provider
//!   whose implementation is `wasmcm-runtime-guest.wasm` (design §20).
//! * [`native_cm_component_model_provider`] — the runtime-native
//!   pass-through described in wasm-cm ADR-011. For engines that
//!   already ship Component Model natively (wasmtime today, plausibly
//!   more later), the resolver prefers the pass-through so wasmos does
//!   not stack an interpreter (`WasmCM`) on top of a native CM.
//!
//! Both providers claim `capability = "component-model"` and appear as
//! separate rows in the registry; the resolver's rank/policy pass
//! decides between them.
//!
//! # Non-goals
//!
//! * **No boot-path wiring.** This crate does not register anything
//!   into a registry itself; it just constructs values. Boot
//!   orchestration lives in wasmos-init (Phase 1) plus the resolver
//!   (Phase 5).
//! * **No runtime work.** Neither factory instantiates a runtime,
//!   loads the guest wasm, or talks to an engine. Those are the
//!   concerns of `adapter-wasm-cm` (portable path) and the
//!   pass-through embedders in wasm-cm's `hosts/rust-cm` (native path).
//!
//! [`ProviderRegistry`]: wasmos_capability::ProviderRegistry

#![no_std]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::format;
use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Constants — capability / provider identity
// ---------------------------------------------------------------------

/// The [`CapabilityId`] both providers claim: `component-model`.
///
/// Kept as a `pub const &str` (not a lazy [`CapabilityId`]) so callers
/// can reference it in match arms and log lines without pulling in the
/// factory functions.
pub const COMPONENT_MODEL: &str = "component-model";

/// Stable provider id for the `WasmCM` synthesized provider.
///
/// Matches the string that already appears in `wasmos-capability`'s
/// own unit tests, so nothing has to change on the resolver side when
/// this crate starts wiring providers in.
pub const WASMCM_PROVIDER_ID: &str = "wasmcm-runtime-guest";

/// Version of the `WasmCM` runtime-guest crate this factory is intended
/// to describe.
///
/// Hard-coded here rather than read from wasm-cm's `Cargo.toml`
/// because wasmos-cm-provider is `no_std` and has no filesystem access
/// at build time in every consumer context. Kept in sync manually with
/// `~/git/wasm-cm/crates/wasmcm-runtime-guest/Cargo.toml`
/// (`version.workspace = true` → `~/git/wasm-cm/Cargo.toml`
/// `[workspace.package] version`). Bump this string when wasm-cm's
/// workspace version moves.
pub const WASMCM_RUNTIME_GUEST_VERSION: &str = "0.0.1";

// ---------------------------------------------------------------------
// Runtime-guest prerequisite capabilities
// ---------------------------------------------------------------------

/// The core-Wasm feature capabilities that `wasmcm-runtime-guest.wasm`
/// needs from whatever engine is loading it.
///
/// Sourced from wasm-cm's own onboarding + build tooling — no
/// target-feature attributes are declared on the crate itself, so the
/// list is documented rather than derived:
///
/// * `core-wasm` — the runtime-guest is a `cdylib` compiled for
///   `wasm32-unknown-unknown`; a core-Wasm loader is table-stakes
///   (`~/git/wasm-cm/crates/wasmcm-runtime-guest/README.md`,
///   §"Building").
/// * `reference-types` —
///   `~/git/wasm-cm/docs/engine-onboarding.md:22` states: "The engine
///   can load a core-Wasm module (MVP + reference-types is enough for
///   M11)." Non-negotiable.
/// * `bulk-memory` — the canonical `wasm-opt` invocation in
///   `crates/wasmcm-runtime-guest/tests/componentize.rs` runs with
///   `--enable-bulk-memory`; the guest emits `memory.copy` /
///   `memory.fill` for the LIFO dispatch scratch allocator.
/// * `multi-value` — the M11 driver surface returns 64-bit handles
///   packed as `(generation << 32) | slot` (README §"Wire encoding"),
///   which `rustc`'s wasm backend legalizes with multi-value returns
///   on non-abi-legalized targets. Modern Rust ≥ 1.80 turns this on
///   by default, but the resolver still needs to know so it can
///   refuse engines with the feature disabled.
///
/// Order is stable; the resolver may hash the list for its rank pass.
pub const WASMCM_RUNTIME_GUEST_REQUIRES: &[&str] =
    &["core-wasm", "reference-types", "bulk-memory", "multi-value"];

// ---------------------------------------------------------------------
// Factory: WasmCM synthesized provider
// ---------------------------------------------------------------------

/// Construct the [`Provider`] describing `wasmcm-runtime-guest.wasm`
/// as a synthesized `component-model` provider.
///
/// Shape (per ADR-0006 §20 + Phase 8):
///
/// | Field         | Value |
/// |---------------|-------|
/// | `id`          | [`WASMCM_PROVIDER_ID`] |
/// | `capability`  | `component-model` |
/// | `provenance`  | [`ProviderProvenance::Synthesized`] |
/// | `trust`       | [`TrustProperty::SoftwareBacked`] |
/// | `requires`    | [`WASMCM_RUNTIME_GUEST_REQUIRES`] |
/// | `provides`    | `[component-model]` |
/// | `version`     | [`WASMCM_RUNTIME_GUEST_VERSION`] |
///
/// # Panics
///
/// Never — the id / capability / requirement strings are compile-time
/// constants that satisfy [`CapabilityId::new`] / [`ProviderId::new`]
/// (non-empty, no whitespace). The panic path exists only to bubble a
/// bug in a future edit that changed one of the constants to be
/// invalid.
#[must_use]
pub fn wasmcm_component_model_provider() -> Provider {
    build_component_model_provider(
        WASMCM_PROVIDER_ID,
        ProviderProvenance::Synthesized,
        ProviderTrust::only(TrustProperty::SoftwareBacked),
        WASMCM_RUNTIME_GUEST_REQUIRES,
        Some(WASMCM_RUNTIME_GUEST_VERSION),
    )
}

// ---------------------------------------------------------------------
// Factory: runtime-native pass-through
// ---------------------------------------------------------------------

/// Construct the [`Provider`] describing an engine's own native
/// Component Model implementation as a `component-model` provider —
/// the ADR-011 pass-through pattern.
///
/// Ships in the same registry as [`wasmcm_component_model_provider`];
/// the resolver's rank pass picks the pass-through when native CM is
/// available and falls back to `WasmCM` when it is not.
///
/// The `engine_name` (`"wasmtime"`, plausibly `"wamr-cm"` in future)
/// is used both as a suffix on the [`ProviderId`]
/// (`native-cm-<engine>`) and as the sole entry in the `requires` list
/// (`engine.<name>`), so the resolver will only pick this provider
/// when the machine graph actually reports the named engine as
/// present.
///
/// Provenance is [`ProviderProvenance::RuntimeNative`]; trust is
/// [`TrustProperty::SoftwareBacked`] because the engine is software
/// unless the caller adds `HardwareBacked` on top for an attested
/// runtime.
///
/// # Panics
///
/// Panics if `engine_name` is empty or contains whitespace — the
/// [`ProviderId`] and required-capability strings both flow through
/// `wasmos-capability`'s id validators, which reject those inputs.
/// Callers pass literals (`"wasmtime"`) so this is a
/// programmer-error-only panic path.
#[must_use]
pub fn native_cm_component_model_provider(engine_name: &str) -> Provider {
    assert!(
        !engine_name.is_empty(),
        "engine_name must not be empty when building a native-CM provider",
    );
    assert!(
        !engine_name.chars().any(char::is_whitespace),
        "engine_name must not contain whitespace when building a native-CM provider",
    );

    let provider_id = format!("native-cm-{engine_name}");
    let engine_cap = format!("engine.{engine_name}");
    let requires: [&str; 1] = [engine_cap.as_str()];

    build_component_model_provider(
        provider_id.as_str(),
        ProviderProvenance::RuntimeNative,
        ProviderTrust::only(TrustProperty::SoftwareBacked),
        &requires,
        None,
    )
}

// ---------------------------------------------------------------------
// Internal builder
// ---------------------------------------------------------------------

/// Shared spine for both factory functions — same shape, different
/// provenance / id / requires.
fn build_component_model_provider(
    provider_id: &str,
    provenance: ProviderProvenance,
    trust: ProviderTrust,
    requires: &[&str],
    version: Option<&str>,
) -> Provider {
    let id = ProviderId::new(provider_id).expect(
        "wasmos-cm-provider: provider id must be non-empty and whitespace-free \
         (bug — callers pass compile-time-validated constants)",
    );
    let capability = CapabilityId::new(COMPONENT_MODEL).expect(
        "wasmos-cm-provider: COMPONENT_MODEL constant must be a valid CapabilityId \
         (bug — do not change without updating this factory)",
    );

    let mut provider = Provider::new(id, capability, provenance).with_trust(trust);

    // Provider::new already sets provides = [component-model]; the
    // resolver cross-checks this against the registry insertion, so we
    // do not append it a second time.

    for req in requires {
        let req_cap = CapabilityId::new(*req).expect(
            "wasmos-cm-provider: required capability id must be non-empty \
             and whitespace-free (bug — check WASMCM_RUNTIME_GUEST_REQUIRES / \
             engine_name)",
        );
        provider = provider.with_requires(req_cap);
    }

    if let Some(v) = version {
        provider = provider.with_version(v);
    }

    provider
}

// ---------------------------------------------------------------------
// Convenience: both providers together
// ---------------------------------------------------------------------

/// Convenience wrapper returning both providers in the order the
/// resolver should see them: `WasmCM` first (Phase 8 baseline), the
/// pass-through second (installed when a native-CM engine is present).
///
/// This ordering is intentional — the registry preserves insertion
/// order, and Phase 5's resolver treats insertion order as one of the
/// deterministic tie-break axes. Callers that want the pass-through
/// preferred rely on the resolver's rank pass, not on insertion order.
///
/// # Panics
///
/// Same conditions as [`native_cm_component_model_provider`] — empty
/// or whitespace-containing `native_engine`.
#[must_use]
pub fn component_model_providers(native_engine: Option<&str>) -> Vec<Provider> {
    let mut out = Vec::new();
    out.push(wasmcm_component_model_provider());
    if let Some(engine) = native_engine {
        out.push(native_cm_component_model_provider(engine));
    }
    out
}

// ---------------------------------------------------------------------
// Compile-time floor on the requires list — a shrinking list would
// silently loosen the resolver's rejection criteria and probably mask
// a regression on the wasm-cm side.
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        WASMCM_RUNTIME_GUEST_REQUIRES.len() >= 4,
        "WASMCM_RUNTIME_GUEST_REQUIRES lost an entry; \
         confirm the runtime-guest really no longer needs it before shrinking",
    );
};

// ---------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;
    use wasmos_capability::ProviderRegistry;

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    #[test]
    fn wasmcm_provider_shape_matches_adr_0006_phase_8() {
        let p = wasmcm_component_model_provider();

        assert_eq!(p.id.as_str(), WASMCM_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), COMPONENT_MODEL);
        assert_eq!(p.provenance, ProviderProvenance::Synthesized);
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert_eq!(p.version.as_deref(), Some(WASMCM_RUNTIME_GUEST_VERSION));

        // provides = [component-model] — populated by Provider::new.
        assert_eq!(p.provides.len(), 1);
        assert_eq!(p.provides[0].as_str(), COMPONENT_MODEL);
    }

    #[test]
    fn wasmcm_provider_requires_matches_runtime_guest_prerequisites() {
        let p = wasmcm_component_model_provider();

        let actual: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        assert_eq!(actual, WASMCM_RUNTIME_GUEST_REQUIRES);
    }

    #[test]
    fn native_provider_shape_uses_engine_name() {
        let p = native_cm_component_model_provider("wasmtime");

        assert_eq!(p.id.as_str(), "native-cm-wasmtime");
        assert_eq!(p.capability.as_str(), COMPONENT_MODEL);
        assert_eq!(p.provenance, ProviderProvenance::RuntimeNative);
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert_eq!(p.version, None);

        // Native CM's only prerequisite is the named engine.
        assert_eq!(p.requires.len(), 1);
        assert_eq!(p.requires[0].as_str(), "engine.wasmtime");
    }

    #[test]
    #[should_panic(expected = "engine_name must not be empty")]
    fn native_provider_rejects_empty_engine() {
        let _ = native_cm_component_model_provider("");
    }

    #[test]
    #[should_panic(expected = "engine_name must not contain whitespace")]
    fn native_provider_rejects_whitespace_engine() {
        let _ = native_cm_component_model_provider("wasm time");
    }

    #[test]
    fn both_providers_round_trip_through_registry() {
        let mut reg = ProviderRegistry::new();
        reg.register(wasmcm_component_model_provider());
        reg.register(native_cm_component_model_provider("wasmtime"));

        let cm = reg.providers_for(&cap(COMPONENT_MODEL));
        assert_eq!(
            cm.len(),
            2,
            "both providers registered under component-model"
        );

        // Insertion order preserved — WasmCM first, native second.
        assert_eq!(cm[0].id.as_str(), WASMCM_PROVIDER_ID);
        assert_eq!(cm[1].id.as_str(), "native-cm-wasmtime");

        // Provenance preserved end-to-end.
        assert_eq!(cm[0].provenance, ProviderProvenance::Synthesized);
        assert_eq!(cm[1].provenance, ProviderProvenance::RuntimeNative);

        // The registry's own cross-check: the capability shows up in
        // its capability listing.
        assert!(reg.has_provider_for(&cap(COMPONENT_MODEL)));
        assert!(reg.capabilities().contains(&cap(COMPONENT_MODEL)));
        assert_eq!(reg.len(), 2);
    }

    #[test]
    fn component_model_providers_helper_composes_both() {
        let both = component_model_providers(Some("wasmtime"));
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].id.as_str(), WASMCM_PROVIDER_ID);
        assert_eq!(both[1].id.as_str(), "native-cm-wasmtime");

        let synth_only = component_model_providers(None);
        assert_eq!(synth_only.len(), 1);
        assert_eq!(synth_only[0].provenance, ProviderProvenance::Synthesized);
    }

    #[test]
    fn providers_are_stable_across_calls() {
        // Deterministic — same inputs, same output, every time.
        let a = wasmcm_component_model_provider();
        let b = wasmcm_component_model_provider();
        assert_eq!(a, b);

        let c = native_cm_component_model_provider("wasmtime");
        let d = native_cm_component_model_provider("wasmtime");
        assert_eq!(c, d);
    }

    #[test]
    fn runtime_guest_requires_covers_documented_floor() {
        // engine-onboarding.md:22 requires "MVP + reference-types" at
        // minimum. `core-wasm` is our MVP name. Both must be present.
        let requires: Vec<String> = WASMCM_RUNTIME_GUEST_REQUIRES
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(requires.iter().any(|s| s == "core-wasm"));
        assert!(requires.iter().any(|s| s == "reference-types"));
    }
}
