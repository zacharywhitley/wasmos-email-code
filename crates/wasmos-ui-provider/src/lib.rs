//! `wasmos-ui-provider` — factory for the `ui` capability.
//!
//! Registers the wasmos:ui reactive view surface as a first-class row in
//! the [`ProviderRegistry`], analogous to how [`wasmos-continuity-provider`]
//! wires up the `continuity` capability. Concretely, this crate is a small
//! bundle of factory functions that construct a [`Provider`] value whose
//! `provides` list advertises every WIT interface the reactive view
//! subsystem ships:
//!
//! * `wasmos:ui/reactive-view-provider@0.1.0` — guest-exported mount +
//!   view-session resource surface.
//! * `wasmos:ui/types@0.1.0`                  — shared type universe used
//!   by the view provider interface.
//!
//! # What "registration" means
//!
//! Constructing the [`Provider`] and handing it to a
//! [`ProviderRegistry::register`] call is enough for the Phase-5 resolver
//! to see the `ui` capability alongside every other capability. No
//! runtime bindings are wired here — the concrete `Wasmtime` host
//! implementation of the WIT above lives in
//! [`wasmos-ui-runtime`](https://docs.rs/wasmos-ui-runtime). This crate is
//! deliberately runtime-agnostic so it can be linked into every backend
//! that eventually implements the interfaces.
//!
//! # Provenance and trust
//!
//! * [`ProviderProvenance::WasmosService`] — the reactive view runtime is
//!   a WasmOS-authored service, not a runtime-native or synthesized
//!   provider.
//! * [`TrustProperty::SoftwareBacked`] — pure software; hardware
//!   attestation sits on top later, per design §18.
//!
//! [`ProviderRegistry`]: wasmos_capability::ProviderRegistry
//! [`ProviderRegistry::register`]: wasmos_capability::ProviderRegistry::register
//! [`wasmos-continuity-provider`]: https://docs.rs/wasmos-continuity-provider

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Constants — capability / provider identity + advertised interfaces.
// ---------------------------------------------------------------------

/// The [`CapabilityId`] this provider claims.
///
/// Held as a `pub const &str` so callers can reference it in match arms
/// and log lines without pulling in the factory function.
pub const UI: &str = "ui";

/// Stable provider id for the WasmOS-authored reactive view runtime.
///
/// The `-elena` suffix disambiguates this Elena-facing runtime from any
/// future alternative implementation registered under the same primary
/// capability (e.g. a native-shell backend).
pub const UI_PROVIDER_ID: &str = "wasmos-ui-elena";

/// Version tag advertised by the provider. Tracks the WIT
/// `package wasmos:ui@<version>` on disk under `wit/deps/wasmos-ui/`.
pub const UI_VERSION: &str = "0.1.0";

/// Every WIT interface the reactive view subsystem advertises, in the
/// order the resolver should observe them.
///
/// Each entry is a fully-qualified `package:namespace/interface@version`
/// string. The list appears verbatim in the returned [`Provider`]'s
/// `provides` field (plus the primary `ui` capability that
/// [`Provider::new`] adds automatically), so downstream code can iterate
/// the entire capability set with a single field access.
pub const UI_INTERFACES: &[&str] = &[
    "wasmos:ui/reactive-view-provider@0.1.0",
    "wasmos:ui/types@0.1.0",
];

// ---------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------

/// Construct the [`Provider`] describing the WasmOS reactive view
/// runtime as a `ui` capability provider.
///
/// Shape:
///
/// | Field         | Value |
/// |---------------|-------|
/// | `id`          | [`UI_PROVIDER_ID`] |
/// | `capability`  | `ui` |
/// | `provenance`  | [`ProviderProvenance::WasmosService`] |
/// | `trust`       | [`TrustProperty::SoftwareBacked`] |
/// | `provides`    | `[ui, ..UI_INTERFACES]` |
/// | `version`     | [`UI_VERSION`] |
///
/// # Panics
///
/// Never — the id, capability, and interface strings are compile-time
/// constants that satisfy [`CapabilityId::new`] / [`ProviderId::new`]
/// (non-empty, no whitespace). The panic path exists only to bubble a
/// bug in a future edit that changed one of the constants to be invalid.
#[must_use]
pub fn wasmos_ui_provider() -> Provider {
    let id = ProviderId::new(UI_PROVIDER_ID).expect(
        "wasmos-ui-provider: UI_PROVIDER_ID must be a valid ProviderId \
         (bug — do not change without updating this factory)",
    );
    let capability = CapabilityId::new(UI).expect(
        "wasmos-ui-provider: UI constant must be a valid CapabilityId \
         (bug — do not change without updating this factory)",
    );

    let mut provider = Provider::new(id, capability, ProviderProvenance::WasmosService)
        .with_trust(ProviderTrust::only(TrustProperty::SoftwareBacked))
        .with_version(UI_VERSION);

    for iface in UI_INTERFACES {
        let iface_cap = CapabilityId::new(*iface).expect(
            "wasmos-ui-provider: every entry in UI_INTERFACES must be a \
             valid CapabilityId (bug — check for whitespace or an empty string)",
        );
        provider = provider.with_provides(iface_cap);
    }

    provider
}

// ---------------------------------------------------------------------
// Compile-time floor on the interface list — a shrinking list would
// silently drop an advertised WIT contract without a corresponding
// change to the WIT tree, which is almost always a regression.
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        UI_INTERFACES.len() >= 2,
        "UI_INTERFACES lost an entry; confirm the WIT tree under \
         wit/deps/wasmos-ui/ actually dropped an interface before \
         shrinking this list",
    );
};

// ---------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::ProviderRegistry;

    #[test]
    fn factory_populates_expected_fields() {
        let p = wasmos_ui_provider();
        assert_eq!(p.id.as_str(), UI_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), UI);
        assert_eq!(p.version.as_deref(), Some(UI_VERSION));
        for iface in UI_INTERFACES {
            let iface_cap = CapabilityId::new(*iface).unwrap();
            assert!(
                p.provides.iter().any(|c| c == &iface_cap),
                "provides list missing {iface}"
            );
        }
    }

    #[test]
    fn registers_into_registry() {
        let mut reg = ProviderRegistry::default();
        reg.register(wasmos_ui_provider());
        let cap = CapabilityId::new(UI).unwrap();
        let providers = reg.providers_for(&cap);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id.as_str(), UI_PROVIDER_ID);
    }
}
