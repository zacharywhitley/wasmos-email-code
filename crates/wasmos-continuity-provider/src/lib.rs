//! `wasmos-continuity-provider` — factory for the `continuity` capability.
//!
//! Registers the `WasmOS` state-continuity substrate as a first-class row in
//! the [`ProviderRegistry`], analogous to how [`wasmos-cm-provider`] wires
//! up the `component-model` capability. Concretely, this crate is a small
//! bundle of factory functions that construct a [`Provider`] value whose
//! `provides` list advertises every WIT interface the continuity substrate
//! ships:
//!
//! * `wasmos:continuity/safe-point@0.1.0` — guest-exported safe-point cooperation.
//! * `wasmos:continuity/freeze@0.1.0`     — guest-exported freeze entry point.
//! * `wasmos:continuity/thaw@0.1.0`       — guest-exported checkpoint-in-place hook.
//! * `wasmos:continuity/restore@0.1.0`    — guest-exported restore entry point.
//! * `wasmos:continuity/substrate@0.1.0`  — host-imported audit / fence surface.
//! * `wasmos:continuity/kv@0.1.0`         — continuity-KV Layer-2 profile.
//! * `wasmos:host/kv@0.1.0`               — uniform host-KV Layer-1 primitive.
//!
//! # What "registration" means
//!
//! Constructing the [`Provider`] and handing it to a
//! [`ProviderRegistry::register`] call is enough for the Phase-5 resolver
//! to see the continuity capability alongside every other capability. No
//! runtime bindings are wired here — the concrete `Wasmtime` / `WAMR` / JS
//! host implementations of the WIT above live in `wasmos-runtime` and
//! each adapter crate. This crate is deliberately runtime-agnostic so it
//! can be linked into every backend that eventually implements the
//! interfaces.
//!
//! # Provenance and trust
//!
//! * [`ProviderProvenance::WasmosService`] — the continuity substrate is
//!   a WasmOS-authored service, not a runtime-native or synthesized
//!   provider.
//! * [`TrustProperty::SoftwareBacked`] — pure software; hardware attestation
//!   sits on top later, per design §18.
//!
//! # Not `no_std`
//!
//! Unlike [`wasmos-cm-provider`], this crate is not `#![no_std]`. The
//! re-exported substrate types
//! ([`FenceGuard`], [`KvResourceProfile`], and the [`Substrate`] driver)
//! live in crates that themselves use `std::sync::{Mutex, RwLock}` and
//! `std::collections::HashMap`, so re-exporting them forces `std` into
//! this crate's transitive graph.
//!
//! [`ProviderRegistry`]: wasmos_capability::ProviderRegistry
//! [`ProviderRegistry::register`]: wasmos_capability::ProviderRegistry::register
//! [`wasmos-cm-provider`]: https://docs.rs/wasmos-cm-provider

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Re-exports — single import path for consumers of the substrate.
// ---------------------------------------------------------------------

pub use wasm_continuity::ContinuityEnvelope;
pub use wasm_continuity_driver::Substrate;
pub use wasm_continuity_fencing::FenceGuard;
pub use wasm_continuity_kv::KvResourceProfile;

// ---------------------------------------------------------------------
// Constants — capability / provider identity + advertised interfaces.
// ---------------------------------------------------------------------

/// The [`CapabilityId`] this provider claims.
///
/// Held as a `pub const &str` so callers can reference it in match arms
/// and log lines without pulling in the factory function.
pub const CONTINUITY: &str = "continuity";

/// Stable provider id for the WasmOS-authored continuity substrate.
pub const CONTINUITY_PROVIDER_ID: &str = "wasmos-continuity";

/// Version tag advertised by the provider. Tracks the WIT
/// `package wasmos:continuity@<version>` on disk under
/// `wit/deps/wasmos-continuity/`.
pub const CONTINUITY_VERSION: &str = "0.1.0";

/// Every WIT interface the substrate advertises, in the order the
/// resolver should observe them.
///
/// Each entry is a fully-qualified `package:namespace/interface@version`
/// string. The list appears verbatim in the returned [`Provider`]'s
/// `provides` field (plus the primary `continuity` capability that
/// [`Provider::new`] adds automatically), so downstream code can iterate
/// the entire capability set with a single field access.
pub const CONTINUITY_INTERFACES: &[&str] = &[
    "wasmos:continuity/safe-point@0.1.0",
    "wasmos:continuity/freeze@0.1.0",
    "wasmos:continuity/thaw@0.1.0",
    "wasmos:continuity/restore@0.1.0",
    "wasmos:continuity/substrate@0.1.0",
    "wasmos:continuity/kv@0.1.0",
    "wasmos:host/kv@0.1.0",
];

// ---------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------

/// Construct the [`Provider`] describing the `WasmOS` state-continuity
/// substrate as a `continuity` capability provider.
///
/// Shape:
///
/// | Field         | Value |
/// |---------------|-------|
/// | `id`          | [`CONTINUITY_PROVIDER_ID`] |
/// | `capability`  | `continuity` |
/// | `provenance`  | [`ProviderProvenance::WasmosService`] |
/// | `trust`       | [`TrustProperty::SoftwareBacked`] |
/// | `provides`    | `[continuity, ..CONTINUITY_INTERFACES]` |
/// | `version`     | [`CONTINUITY_VERSION`] |
///
/// # Panics
///
/// Never — the id, capability, and interface strings are compile-time
/// constants that satisfy [`CapabilityId::new`] / [`ProviderId::new`]
/// (non-empty, no whitespace). The panic path exists only to bubble a
/// bug in a future edit that changed one of the constants to be invalid.
#[must_use]
pub fn wasmos_continuity_provider() -> Provider {
    let id = ProviderId::new(CONTINUITY_PROVIDER_ID).expect(
        "wasmos-continuity-provider: CONTINUITY_PROVIDER_ID must be a valid ProviderId \
         (bug — do not change without updating this factory)",
    );
    let capability = CapabilityId::new(CONTINUITY).expect(
        "wasmos-continuity-provider: CONTINUITY constant must be a valid CapabilityId \
         (bug — do not change without updating this factory)",
    );

    let mut provider = Provider::new(id, capability, ProviderProvenance::WasmosService)
        .with_trust(ProviderTrust::only(TrustProperty::SoftwareBacked))
        .with_version(CONTINUITY_VERSION);

    for iface in CONTINUITY_INTERFACES {
        let iface_cap = CapabilityId::new(*iface).expect(
            "wasmos-continuity-provider: every entry in CONTINUITY_INTERFACES must be a \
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
        CONTINUITY_INTERFACES.len() >= 7,
        "CONTINUITY_INTERFACES lost an entry; confirm the WIT tree under \
         wit/deps/wasmos-continuity/ actually dropped an interface before \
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

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    #[test]
    fn provider_registers_the_continuity_capability() {
        let p = wasmos_continuity_provider();

        assert_eq!(p.id.as_str(), CONTINUITY_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), CONTINUITY);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert_eq!(p.version.as_deref(), Some(CONTINUITY_VERSION));

        // Round-trip through a registry to prove the row is addressable
        // by the primary capability id.
        let mut reg = ProviderRegistry::new();
        reg.register(p);
        let rows = reg.providers_for(&cap(CONTINUITY));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), CONTINUITY_PROVIDER_ID);
        assert!(reg.has_provider_for(&cap(CONTINUITY)));
    }

    #[test]
    fn provider_advertises_thaw_interface() {
        // Regression pin: the `thaw` verb was added late (task #72), so
        // this test guards against a future edit that silently drops it
        // from the advertised set. Named separately from the
        // `advertises_all_wit_interfaces` test so a failure names the
        // specific interface that regressed.
        let p = wasmos_continuity_provider();
        let provided: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();
        assert!(
            provided.contains(&"wasmos:continuity/thaw@0.1.0"),
            "provider must advertise wasmos:continuity/thaw — got: {provided:?}",
        );
    }

    #[test]
    fn provider_advertises_all_wit_interfaces() {
        let p = wasmos_continuity_provider();

        // Provider::new seeds `provides` with the primary capability,
        // and the factory appends one entry per WIT interface — so the
        // final list is the primary plus every advertised interface.
        let provided: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();

        assert_eq!(
            provided.len(),
            CONTINUITY_INTERFACES.len() + 1,
            "expected primary capability + all WIT interfaces in provides"
        );
        assert_eq!(provided[0], CONTINUITY);

        for iface in CONTINUITY_INTERFACES {
            assert!(
                provided.iter().any(|p| p == iface),
                "provider must advertise interface {iface}",
            );
        }
    }
}
