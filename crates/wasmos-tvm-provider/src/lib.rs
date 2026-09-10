//! `wasmos-tvm-provider` — ADR-0006 §"Missing services" addendum:
//! wire `~/git/tvm-wasm/` in as a [`memory.tiered`][cap] provider.
//!
//! ## What this crate is
//!
//! A **provider catalogue**, not a memory manager. Mirror of
//! `wasmos-cm-provider` / `wasmos-security`: pure factory functions
//! that build [`Provider`] values. No memory is allocated here, no
//! `tvm-core` types are instantiated, no wasmtime engine is touched.
//! The resolver's rank pass picks a `memory.tiered` implementation
//! from the registry using the same rules it applies to any other
//! capability.
//!
//! ## Why factory-only
//!
//! `tvm-wasm` pins its own wasmtime line and ships several deployment
//! flavours (host-side `tvm-wasmtime`, guest-side `tvm-guest-mm`,
//! browser `tvm-web`). Pulling any of them into `no_std` bootstrap
//! would over-constrain the workspace exactly as fortunecookie /
//! citadel would (see `wasmos-security` module docs). The Provider
//! rows here describe tvm-wasm from the outside; a per-embedder shim
//! is what actually instantiates the matching backend once the
//! resolver has picked this row.
//!
//! ## Capability shape (ADR-0006 §"Missing services")
//!
//! > **`memory.tiered`** — tiered virtual memory substrate provider
//! > from `~/git/tvm-wasm/`. Replaces a single monolithic linear
//! > memory with a directory of typed regions (heap / arena / blob /
//! > page-store), policy-driven (pinnable, spillable, initial tier),
//! > handle-accessed (never raw cross-region pointer). Integrates as
//! > a `ProviderProvenance::WasmosService` provider satisfying
//! > `memory.tiered` capability … Trust properties: `Persistent` for
//! > spilled regions, `Ephemeral` for in-core-only.
//!
//! Since a single provider carries a single [`ProviderTrust`] set,
//! this crate emits **two** rows for the primary capability — one
//! `Persistent` (spill-capable, matches `tvm-wasmtime` on a host with
//! disk backing) and one `Ephemeral` (in-core-only, matches
//! `tvm-guest-mm` and `tvm-web` before OPFS spill is wired). The
//! resolver picks between them by policy, not by silent default.
//! Sub-capabilities (`memory.tiered.pin`, `memory.tiered.spill`) land
//! as separate rows so a workload can express "I need spill" as a
//! capability requirement rather than as opaque configuration.
//!
//! [cap]: `MEMORY_TIERED`
//!
//! ## Non-goals
//!
//! * **No boot-path wiring.** Callers hand the returned providers to
//!   a [`ProviderRegistry`]; this crate never registers them itself.
//! * **No runtime work.** No region directory is created, no
//!   `PlacementPolicy` is stamped, no spill store is opened.
//!
//! [`ProviderRegistry`]: wasmos_capability::ProviderRegistry

#![no_std]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::vec;
use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Constants — capability / provider identity
// ---------------------------------------------------------------------

/// The primary [`CapabilityId`] this crate provides: `memory.tiered`.
///
/// Named verbatim from ADR-0006's "Missing services" addendum. Kept
/// as `pub const &str` so match arms and log formatters can reference
/// it without pulling the factory functions.
pub const MEMORY_TIERED: &str = "memory.tiered";

/// Sub-capability: pinning support. Sourced from
/// `~/git/tvm-wasm/docs/architecture.md` §"Region" — a `PlacementPolicy`
/// may or may not permit `pin()`. Workloads that require pin
/// (real-time / DMA / device-state regions) list this as a
/// requirement, not a hope.
pub const MEMORY_TIERED_PIN: &str = "memory.tiered.pin";

/// Sub-capability: spill-to-external-storage support. Sourced from
/// `~/git/tvm-wasm/docs/architecture.md` §"Residency tiers" — Cold /
/// External tiers are conditional on the embedder wiring a
/// `BackingStore` (host-side) or `FileSystemSyncAccessHandle` bank
/// (browser OPFS). Not every tvm-wasm deployment ships them; the
/// pure-guest `tvm-guest-mm` deployment explicitly does not.
pub const MEMORY_TIERED_SPILL: &str = "memory.tiered.spill";

/// Stable provider id for the tvm-wasm-family of `memory.tiered`
/// providers. Both the persistent (spill-capable) and ephemeral
/// (in-core-only) rows share this id — they distinguish themselves by
/// [`ProviderTrust`] and by their `variant` configuration key, not by
/// name, because operators think of them as "tvm-wasm, configured
/// this way" not as two products.
pub const TVM_PROVIDER_ID: &str = "tvm-wasm";

/// Version tag stamped onto every row. `tvm-wasm` is pre-1.0 (README
/// §"Status"); the workspace does not carry a numeric release
/// version, so we tag by *contract stability*: the WIT package and
/// host trait surface are stable per the README, which is the
/// integration surface Phase 8-alike wiring relies on.
///
/// Bump this string when tvm-wasm cuts its first tagged release.
pub const TVM_VERSION: &str = "pre-1.0";

// ---------------------------------------------------------------------
// Configuration keys documented for downstream tooling
// ---------------------------------------------------------------------

/// Configuration key: default residency tier for freshly-created
/// regions. Values match `~/git/tvm-wasm/docs/architecture.md`
/// §"Residency tiers": `hot`, `warm`. `cold` is not a valid default
/// (regions start resident, then demote).
pub const CONFIG_DEFAULT_TIER: &str = "default-tier";

/// Configuration key: spill threshold as a bytes count. Consumed by
/// embedder policy on top of tvm-wasm; the substrate itself does not
/// spill automatically (`~/git/tvm-wasm/docs/architecture.md`
/// §"Residency tiers": "The embedder's pressure-handling policy lives
/// above TVM, not inside it").
pub const CONFIG_SPILL_THRESHOLD: &str = "spill-threshold";

/// Configuration key: pin policy — `permit`, `deny`, or
/// `per-region`. Reflects the `pinnable` axis of `PlacementPolicy`
/// (`~/git/tvm-wasm/docs/architecture.md` §"Region").
pub const CONFIG_PIN_POLICY: &str = "pin-policy";

/// Configuration key: which tvm-wasm deployment variant a row
/// describes. Values: `wasmtime-host` (spill available),
/// `guest-mm` (self-contained, no host imports, no spill),
/// `web-opfs` (browser plane with OPFS-backed Cold tier).
pub const CONFIG_VARIANT: &str = "variant";

// ---------------------------------------------------------------------
// Prerequisite capabilities
// ---------------------------------------------------------------------

/// Core-Wasm feature capabilities every tvm-wasm variant needs from
/// the loading engine.
///
/// Sources:
/// * `core-wasm` — tvm-wasm's guest crates compile for
///   `wasm32-unknown-unknown` (`~/git/tvm-wasm/README.md`,
///   §"Quick start" — `rustup target add wasm32-unknown-unknown`);
///   a core-Wasm loader is table-stakes.
/// * `bulk-memory` — spill / compact paths move bytes across
///   regions and generate `memory.copy` / `memory.fill`
///   (`~/git/tvm-wasm/docs/architecture.md` §"WIT (component model)"
///   and §"Handle" / packing helpers).
/// * `multi-memory` — the `tvm-guest-mm` deployment exposes N
///   internal memory pools (`~/git/tvm-wasm/README.md` §"Crates":
///   *"self-contained wasm modules with N internal memory pools"*).
///   The `TVM-MM` benchmark row in the README explicitly names
///   "multi-memory imports — each region exposed as a native imported
///   wasm memory".
///
/// Order is stable; the resolver may hash the list for its rank pass.
pub const TVM_BASE_REQUIRES: &[&str] = &["core-wasm", "bulk-memory", "multi-memory"];

/// Additional requirements the spill-capable (host-side) variant
/// carries on top of [`TVM_BASE_REQUIRES`].
///
/// Sources:
/// * `component-model` — the WIT path (`tvm-wasmtime` host impl,
///   `~/git/tvm-wasm/README.md` §"Crates") lands as component-model
///   host functions. Guests that use the WIT `manager` / `bytes`
///   interfaces need a CM-capable engine.
/// * `wasi-filesystem` — spill-to-disk requires *some* filesystem
///   capability (`~/git/tvm-wasm/docs/architecture.md` §"Residency
///   tiers": `FileBackingStore` writes `region-{id}-gen-{gen}.bin`
///   files). We name the wasi shape rather than a proprietary one
///   because the browser plane substitutes OPFS through a parallel
///   file-shaped interface.
pub const TVM_SPILL_EXTRA_REQUIRES: &[&str] = &["component-model", "wasi-filesystem"];

// ---------------------------------------------------------------------
// Compile-time floors on the requires lists — a shrinking list would
// silently loosen the resolver's rejection criteria and mask a
// regression on the tvm-wasm side.
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        TVM_BASE_REQUIRES.len() >= 3,
        "TVM_BASE_REQUIRES lost an entry; \
         confirm tvm-wasm really no longer needs it before shrinking"
    );
    assert!(
        TVM_SPILL_EXTRA_REQUIRES.len() >= 2,
        "TVM_SPILL_EXTRA_REQUIRES lost an entry; \
         confirm the host-side variant really no longer needs it before shrinking"
    );
};

// ---------------------------------------------------------------------
// Factories
// ---------------------------------------------------------------------

/// Construct the ephemeral (in-core-only) `memory.tiered` row.
///
/// Matches the `tvm-guest-mm` / pre-OPFS `tvm-web` deployment: full
/// region/handle abstraction, no `Cold` tier, no spill. Trust set:
/// [`TrustProperty::Ephemeral`] plus [`TrustProperty::SoftwareBacked`]
/// (the substrate is pure software). Provenance is
/// [`ProviderProvenance::WasmosService`] — tvm-wasm is a tegmentum
/// service crate.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation; all id / capability
/// strings are compile-time constants that satisfy
/// [`CapabilityId::new`] / [`ProviderId::new`].
#[must_use]
pub fn tvm_memory_provider_ephemeral() -> Provider {
    build_primary_provider(
        ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Ephemeral),
        "guest-mm",
        TVM_BASE_REQUIRES,
    )
}

/// Construct the persistent (spill-capable) `memory.tiered` row.
///
/// Matches the `tvm-wasmtime` host-side deployment: regions can
/// demote to `Cold` / `External` via an embedder-supplied
/// `BackingStore`, spilled bytes survive across resident-set churn.
/// Trust set: [`TrustProperty::Persistent`] plus
/// [`TrustProperty::SoftwareBacked`]. Provenance is
/// [`ProviderProvenance::WasmosService`].
///
/// The persistent variant adds [`TVM_SPILL_EXTRA_REQUIRES`] on top of
/// [`TVM_BASE_REQUIRES`] because spill needs a CM-capable engine and
/// a filesystem-shaped capability.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation; see
/// [`tvm_memory_provider_ephemeral`].
#[must_use]
pub fn tvm_memory_provider_persistent() -> Provider {
    // Merge base + spill extras into one contiguous slice for the
    // builder. Kept as a Vec so the builder's ownership shape stays
    // trivial; the merge is O(base + extra) at construction and does
    // not recur on the hot path.
    let mut all_requires: Vec<&str> =
        Vec::with_capacity(TVM_BASE_REQUIRES.len() + TVM_SPILL_EXTRA_REQUIRES.len());
    all_requires.extend_from_slice(TVM_BASE_REQUIRES);
    all_requires.extend_from_slice(TVM_SPILL_EXTRA_REQUIRES);

    build_primary_provider(
        ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Persistent),
        "wasmtime-host",
        &all_requires,
    )
}

/// Default primary provider — the persistent (spill-capable) variant.
///
/// The name matches the pattern established by
/// `wasmos-cm-provider::wasmcm_component_model_provider`: one obvious
/// factory that gets you the row a boot orchestrator would pick if it
/// weren't scripting the variant matrix itself.
#[must_use]
pub fn tvm_memory_provider() -> Provider {
    tvm_memory_provider_persistent()
}

/// Construct the `memory.tiered.pin` sub-capability row.
///
/// Landed as a separate `Provider` so a workload can declare "I need
/// pinnable regions" as a capability requirement rather than as
/// opaque configuration. The row carries the same provider id
/// ([`TVM_PROVIDER_ID`]) as the primary rows so operator tooling
/// groups them under "tvm-wasm".
///
/// Trust: [`TrustProperty::SoftwareBacked`] +
/// [`TrustProperty::Ephemeral`] — pin lifetime is bound to the
/// current process; a pinned region does not survive an embedder
/// restart.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation.
#[must_use]
pub fn tvm_pin_provider() -> Provider {
    build_sub_provider(
        MEMORY_TIERED_PIN,
        ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Ephemeral),
    )
}

/// Construct the `memory.tiered.spill` sub-capability row.
///
/// Only meaningful for the persistent variant (`tvm-guest-mm` has no
/// I/O — architecture.md §"Residency tiers" is explicit about this),
/// so the trust set carries [`TrustProperty::Persistent`] and the row
/// depends on both `component-model` (WIT spill trampoline) and
/// `wasi-filesystem` (backing store).
///
/// # Panics
///
/// Only on static-vocabulary invariant violation.
#[must_use]
pub fn tvm_spill_provider() -> Provider {
    let id = ProviderId::new(TVM_PROVIDER_ID).expect("static provider id");
    let cap = CapabilityId::new(MEMORY_TIERED_SPILL).expect("static cap id");

    let mut p = Provider::new(id, cap, ProviderProvenance::WasmosService)
        .with_trust(
            ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Persistent),
        )
        .with_version(TVM_VERSION)
        .with_configuration(CONFIG_VARIANT, "wasmtime-host");

    // Spill's own requirements: component-model + wasi-filesystem.
    // Sourced from architecture.md §"Residency tiers" as above.
    for req in TVM_SPILL_EXTRA_REQUIRES {
        p = p.with_requires(CapabilityId::new(*req).expect("static cap id"));
    }
    p
}

/// All tvm-wasm rows the resolver should see, in canonical order:
///
/// 1. `memory.tiered` — persistent (spill-capable) primary.
/// 2. `memory.tiered` — ephemeral (in-core-only) primary.
/// 3. `memory.tiered.pin` — sub-capability.
/// 4. `memory.tiered.spill` — sub-capability.
///
/// The primary rows come first because a workload that only says
/// "I need `memory.tiered`" wants the more capable variant by
/// default; the sub-capability rows follow so a workload that names
/// a sub-cap picks up the specific row.
#[must_use]
pub fn tvm_memory_providers() -> Vec<Provider> {
    vec![
        tvm_memory_provider_persistent(),
        tvm_memory_provider_ephemeral(),
        tvm_pin_provider(),
        tvm_spill_provider(),
    ]
}

// ---------------------------------------------------------------------
// Internal builders
// ---------------------------------------------------------------------

fn build_primary_provider(trust: ProviderTrust, variant: &str, requires: &[&str]) -> Provider {
    let id = ProviderId::new(TVM_PROVIDER_ID).expect("static provider id");
    let cap = CapabilityId::new(MEMORY_TIERED).expect("static cap id");

    let mut p = Provider::new(id, cap, ProviderProvenance::WasmosService)
        .with_trust(trust)
        .with_version(TVM_VERSION)
        .with_configuration(CONFIG_VARIANT, variant);

    for req in requires {
        p = p.with_requires(CapabilityId::new(*req).expect("static cap id"));
    }

    // Cross-list the sub-capabilities on the primary so the resolver
    // knows a `memory.tiered` row can satisfy `memory.tiered.pin` /
    // `memory.tiered.spill` demand if the sub-cap rows are absent.
    // Only the persistent variant claims spill.
    p = p.with_provides(CapabilityId::new(MEMORY_TIERED_PIN).expect("static cap id"));
    if trust.contains(TrustProperty::Persistent) {
        p = p.with_provides(CapabilityId::new(MEMORY_TIERED_SPILL).expect("static cap id"));
    }
    p
}

fn build_sub_provider(capability: &str, trust: ProviderTrust) -> Provider {
    let id = ProviderId::new(TVM_PROVIDER_ID).expect("static provider id");
    let cap = CapabilityId::new(capability).expect("static cap id");

    let mut p = Provider::new(id, cap, ProviderProvenance::WasmosService)
        .with_trust(trust)
        .with_version(TVM_VERSION);

    // Sub-capability rows require the primary. Expressing this in
    // the requires-graph is what lets the resolver reject an
    // "I need pin" workload on a boot where no `memory.tiered` row
    // survived rank filtering.
    p = p.with_requires(CapabilityId::new(MEMORY_TIERED).expect("static cap id"));
    p
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use wasmos_capability::ProviderRegistry;

    fn cid(s: &str) -> CapabilityId {
        CapabilityId::new(s).unwrap()
    }

    #[test]
    fn capability_vocabulary_is_grammar_valid() {
        for c in [MEMORY_TIERED, MEMORY_TIERED_PIN, MEMORY_TIERED_SPILL] {
            assert!(CapabilityId::new(c).is_ok(), "{c} rejected by CapabilityId");
        }
    }

    #[test]
    fn persistent_primary_row_matches_addendum() {
        let p = tvm_memory_provider_persistent();

        assert_eq!(p.id.as_str(), TVM_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), MEMORY_TIERED);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert!(p.trust.contains(TrustProperty::Persistent));
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert!(!p.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(p.version.as_deref(), Some(TVM_VERSION));
        assert_eq!(
            p.configuration.get(CONFIG_VARIANT).map(String::as_str),
            Some("wasmtime-host"),
        );

        // Provides: primary + both sub-caps.
        let provides: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();
        assert!(provides.contains(&MEMORY_TIERED));
        assert!(provides.contains(&MEMORY_TIERED_PIN));
        assert!(provides.contains(&MEMORY_TIERED_SPILL));
    }

    #[test]
    fn ephemeral_primary_row_omits_spill_from_provides() {
        let p = tvm_memory_provider_ephemeral();

        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(!p.trust.contains(TrustProperty::Persistent));
        assert_eq!(
            p.configuration.get(CONFIG_VARIANT).map(String::as_str),
            Some("guest-mm"),
        );

        let provides: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();
        assert!(provides.contains(&MEMORY_TIERED));
        assert!(provides.contains(&MEMORY_TIERED_PIN));
        // Ephemeral variant deliberately does NOT claim spill — see
        // build_primary_provider().
        assert!(!provides.contains(&MEMORY_TIERED_SPILL));
    }

    #[test]
    fn persistent_requires_include_spill_extras() {
        let p = tvm_memory_provider_persistent();
        let requires: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        for base in TVM_BASE_REQUIRES {
            assert!(requires.contains(base), "missing base requirement {base}");
        }
        for extra in TVM_SPILL_EXTRA_REQUIRES {
            assert!(
                requires.contains(extra),
                "missing spill requirement {extra}"
            );
        }
    }

    #[test]
    fn ephemeral_requires_are_base_only() {
        let p = tvm_memory_provider_ephemeral();
        let requires: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        assert_eq!(requires.len(), TVM_BASE_REQUIRES.len());
        for base in TVM_BASE_REQUIRES {
            assert!(requires.contains(base), "missing base requirement {base}");
        }
    }

    #[test]
    fn pin_sub_provider_shape() {
        let p = tvm_pin_provider();

        assert_eq!(p.id.as_str(), TVM_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), MEMORY_TIERED_PIN);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));

        // Sub-cap depends on primary.
        assert!(p.requires.iter().any(|c| c.as_str() == MEMORY_TIERED));
    }

    #[test]
    fn spill_sub_provider_carries_persistent_trust_and_extras() {
        let p = tvm_spill_provider();

        assert_eq!(p.capability.as_str(), MEMORY_TIERED_SPILL);
        assert!(p.trust.contains(TrustProperty::Persistent));
        assert!(!p.trust.contains(TrustProperty::Ephemeral));

        let requires: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        // Spill depends on component-model + wasi-filesystem (per
        // architecture.md §"Residency tiers"). It intentionally does
        // NOT depend on the primary `memory.tiered` capability
        // directly — the spill trampoline is a distinct concern and
        // an embedder might swap the primary substrate while keeping
        // the same BackingStore.
        for extra in TVM_SPILL_EXTRA_REQUIRES {
            assert!(requires.contains(extra), "missing spill extra {extra}");
        }
    }

    #[test]
    fn provenance_and_trust_matrix() {
        // Every row this crate emits is provenance = WasmosService
        // (per ADR-0006 addendum verbatim), and every row is
        // SoftwareBacked (tvm-wasm has no hardware root).
        for p in tvm_memory_providers() {
            assert_eq!(p.provenance, ProviderProvenance::WasmosService);
            assert!(
                p.trust.contains(TrustProperty::SoftwareBacked),
                "provider {} lost SoftwareBacked",
                p.id
            );
            // Persistent xor Ephemeral — a substrate is one or the
            // other, never both, never neither.
            let pers = p.trust.contains(TrustProperty::Persistent);
            let eph = p.trust.contains(TrustProperty::Ephemeral);
            assert!(
                pers ^ eph,
                "provider {} trust must be Persistent XOR Ephemeral",
                p.id
            );
        }
    }

    #[test]
    fn round_trip_through_registry_preserves_order() {
        let mut reg = ProviderRegistry::new();
        for p in tvm_memory_providers() {
            reg.register(p);
        }

        // Persistent registered before ephemeral -> resolver's
        // insertion-order tie-break picks persistent first.
        let primaries = reg.providers_for(&cid(MEMORY_TIERED));
        assert_eq!(primaries.len(), 2);
        assert!(primaries[0].trust.contains(TrustProperty::Persistent));
        assert!(primaries[1].trust.contains(TrustProperty::Ephemeral));

        assert!(reg.has_provider_for(&cid(MEMORY_TIERED_PIN)));
        assert!(reg.has_provider_for(&cid(MEMORY_TIERED_SPILL)));
        assert_eq!(reg.len(), 4);
    }

    #[test]
    fn factories_are_deterministic() {
        assert_eq!(
            tvm_memory_provider_persistent(),
            tvm_memory_provider_persistent()
        );
        assert_eq!(
            tvm_memory_provider_ephemeral(),
            tvm_memory_provider_ephemeral()
        );
        assert_eq!(tvm_pin_provider(), tvm_pin_provider());
        assert_eq!(tvm_spill_provider(), tvm_spill_provider());
    }

    #[test]
    fn default_factory_returns_persistent_variant() {
        // Documented invariant: `tvm_memory_provider()` (no suffix)
        // returns the more capable variant so a boot orchestrator
        // that ignores the persistent/ephemeral split still gets a
        // spill-capable row.
        assert_eq!(tvm_memory_provider(), tvm_memory_provider_persistent());
    }

    #[test]
    fn base_requires_covers_documented_floor() {
        // README §"Quick start" implies core-wasm; §"Crates" implies
        // multi-memory (guest-mm's N pools); bulk-memory follows
        // from spill/compact codegen in architecture.md.
        let requires: Vec<&str> = TVM_BASE_REQUIRES.to_vec();
        assert!(requires.contains(&"core-wasm"));
        assert!(requires.contains(&"multi-memory"));
        assert!(requires.contains(&"bulk-memory"));
    }

    #[test]
    fn config_key_constants_are_valid_bmap_keys() {
        // Configuration keys are BTreeMap<String,String> keys —
        // any non-empty utf-8 works, but we still catch a fat-finger
        // that shipped an empty constant.
        for k in [
            CONFIG_DEFAULT_TIER,
            CONFIG_SPILL_THRESHOLD,
            CONFIG_PIN_POLICY,
            CONFIG_VARIANT,
        ] {
            assert!(!k.is_empty(), "empty config key");
        }
    }
}
