//! `wasmos-girder-provider` — ADR-0006 §"Missing services" addendum:
//! wire `~/git/girder/` in as an [`execution.actors`][cap] provider
//! plus its documented sub-capabilities.
//!
//! ## What this crate is
//!
//! A **provider catalogue**, not an actor runtime. Same shape as
//! `wasmos-cm-provider` / `wasmos-security` / `wasmos-tvm-provider`:
//! pure factory functions that build [`Provider`] values. No actors
//! spawn here, no Wasmtime engine is constructed, no Tokio runtime is
//! started. The resolver's rank pass picks an `execution.actors`
//! implementation out of the registry using the same rules it applies
//! to any other capability.
//!
//! ## Why factory-only
//!
//! `girder` pins Wasmtime 45.x and depends on Tokio (`README.md`
//! §"Targets"). Pulling either into `no_std` bootstrap would be a
//! layering violation of the same kind `wasmos-security` avoids for
//! citadel / fortunecookie. Provider rows here describe girder from
//! the outside; a per-embedder shim is what actually instantiates the
//! runtime once the resolver has picked this row.
//!
//! ## Capability shape (ADR-0006 §"Missing services")
//!
//! > **`execution.actors`** — actor-structured multicore Wasm
//! > runtime from `~/git/girder/`. BEAM-influenced supervisor tree
//! > over Wasmtime + Tokio. Provides parallelism as many isolated
//! > single-threaded instances rather than shared-memory threads.
//! > Integrates as a `ProviderProvenance::WasmosService` provider
//! > satisfying `execution.actors` capability with sub-capabilities
//! > `execution.supervision-tree`, `execution.mailbox`,
//! > `execution.epoch-preemption`. Trust properties: `Ephemeral`
//! > (per-instance isolation).
//!
//! ## Non-goals
//!
//! * **No boot-path wiring.** Callers hand the returned providers to
//!   a [`ProviderRegistry`]; this crate never registers them itself.
//! * **No runtime work.** No engine, no scheduler, no mailbox.
//!
//! [cap]: `EXECUTION_ACTORS`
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

/// The primary [`CapabilityId`] this crate provides: `execution.actors`.
///
/// Named verbatim from ADR-0006's "Missing services" addendum.
pub const EXECUTION_ACTORS: &str = "execution.actors";

/// Sub-capability: the supervisor tree. Named in ADR-0006 as
/// `execution.supervision-tree` (with the hyphen). Sourced from
/// girder's `README.md` §"Architecture in one breath" ("supervisor")
/// and `DESIGN.md` M2 milestone: *"one-for-one, restart-from-spec"*.
pub const EXECUTION_SUPERVISION_TREE: &str = "execution.supervision-tree";

/// Sub-capability: the two-lane mailbox primitive. Sourced from
/// `~/git/girder/DESIGN.md` §"Mailbox System" — *"two-lane bounded;
/// reserved reply lane"* — and the flavor list ("turn / loop / SIR /
/// tvm / raw-tvm / imported-tvm / turn-wasi").
pub const EXECUTION_MAILBOX: &str = "execution.mailbox";

/// Sub-capability: epoch-based preemption. Sourced from
/// `~/git/girder/DESIGN.md` §7.4 (referenced as "*epoch preemption as
/// the reduction equivalent (§7.4)*") and the M2 milestone
/// ("Epoch preemption (§7.4) + supervisor").
pub const EXECUTION_EPOCH_PREEMPTION: &str = "execution.epoch-preemption";

/// Stable provider id for the girder-family of `execution.actors`
/// providers. All four rows share this id — they distinguish
/// themselves by capability, not by name, because operator tooling
/// groups them under "girder".
pub const GIRDER_PROVIDER_ID: &str = "girder";

/// Version tag stamped onto every row.
///
/// Girder's `README.md` §"Status" describes the current shape as
/// "past MVP, hardened", and `DESIGN.md` is at version 0.10 (see the
/// README pointer to `DESIGN.md (v0.10)`). We tag by the design-doc
/// version because that is the contract-of-record; girder does not
/// carry a public numeric release.
///
/// Bump this string when girder's `DESIGN.md` version moves.
pub const GIRDER_VERSION: &str = "design-v0.10";

// ---------------------------------------------------------------------
// Prerequisite capabilities
// ---------------------------------------------------------------------

/// Requirements every girder row carries.
///
/// Sources:
/// * `core-wasm` — table-stakes for any Wasm runtime.
/// * `component-model` — `~/git/girder/DESIGN.md` §10.1: *"wasmtime =
///   "~44.0.1" # features: component-model, async, pooling
///   allocator"*, and `README.md` §"Targets": *"Wasmtime 45.x ·
///   Component Model / WIT · Tokio"*. Component-Model is a hard
///   dependency of the actor world (`girder:actor/host`).
/// * `bulk-memory` — component-model boundary marshalling generates
///   `memory.copy` for structured message payloads; §6.4 makes the
///   boundary copy explicit ("*Girder's honest boundary copy*").
/// * `runtime.async` — `~/git/girder/DESIGN.md` §"Runtime": *"MVP
///   uses **host-side async**: Tokio futures behind custom
///   `component::Linker` host fns"*. Tokio is a hard dep of every
///   girder deployment; naming it as `runtime.async` in the
///   capability graph makes it visible to the resolver rather than
///   implicit.
///
/// Order is stable; the resolver may hash the list for its rank pass.
pub const GIRDER_BASE_REQUIRES: &[&str] = &[
    "core-wasm",
    "component-model",
    "bulk-memory",
    "runtime.async",
];

// ---------------------------------------------------------------------
// Compile-time floor on the requires list — a shrinking list would
// silently loosen the resolver's rejection criteria and probably
// mask a regression on the girder side.
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        GIRDER_BASE_REQUIRES.len() >= 4,
        "GIRDER_BASE_REQUIRES lost an entry; \
         confirm girder really no longer needs it before shrinking"
    );
};

// ---------------------------------------------------------------------
// Factories
// ---------------------------------------------------------------------

/// Construct the primary `execution.actors` row for girder.
///
/// Shape (per ADR-0006 addendum):
///
/// | Field         | Value |
/// |---------------|-------|
/// | `id`          | [`GIRDER_PROVIDER_ID`] |
/// | `capability`  | [`EXECUTION_ACTORS`] |
/// | `provenance`  | [`ProviderProvenance::WasmosService`] |
/// | `trust`       | [`TrustProperty::Ephemeral`] + [`TrustProperty::SoftwareBacked`] |
/// | `requires`    | [`GIRDER_BASE_REQUIRES`] |
/// | `provides`    | primary + all three sub-caps |
/// | `version`     | [`GIRDER_VERSION`] |
///
/// The primary row cross-lists all three sub-capabilities so the
/// resolver can satisfy a workload that requires
/// `execution.supervision-tree` alone against a boot where only the
/// primary row survived rank filtering.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation; all id / capability
/// strings are compile-time constants that satisfy
/// [`CapabilityId::new`] / [`ProviderId::new`].
#[must_use]
pub fn girder_execution_provider() -> Provider {
    let mut p = build_girder_provider(EXECUTION_ACTORS);
    // Cross-list every sub-capability on the primary.
    for extra in [
        EXECUTION_SUPERVISION_TREE,
        EXECUTION_MAILBOX,
        EXECUTION_EPOCH_PREEMPTION,
    ] {
        p = p.with_provides(CapabilityId::new(extra).expect("static cap id"));
    }
    p
}

/// Construct the `execution.supervision-tree` sub-capability row.
///
/// Sourced from `DESIGN.md` M2 (*"one-for-one, restart-from-spec"*)
/// and §"Supervisors" — girder implements a BEAM-style supervision
/// tree with one-for-one restart from a persisted `SpawnSpec`.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation.
#[must_use]
pub fn girder_supervision_tree_provider() -> Provider {
    build_sub_provider(EXECUTION_SUPERVISION_TREE)
}

/// Construct the `execution.mailbox` sub-capability row.
///
/// Sourced from `DESIGN.md` §"Mailbox System" — girder implements a
/// two-lane bounded mailbox (request lane + reserved reply lane).
///
/// # Panics
///
/// Only on static-vocabulary invariant violation.
#[must_use]
pub fn girder_mailbox_provider() -> Provider {
    build_sub_provider(EXECUTION_MAILBOX)
}

/// Construct the `execution.epoch-preemption` sub-capability row.
///
/// Sourced from `DESIGN.md` §7.4 (*"epoch preemption as the reduction
/// equivalent"*) and the M2 milestone (*"Epoch preemption (§7.4) +
/// supervisor"*). Girder always enables Wasmtime's
/// `Config::epoch_interruption(true)` — this is not an optional
/// component of a girder boot, so the resolver treats it as a
/// first-class sub-capability rather than an implementation detail.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation.
#[must_use]
pub fn girder_epoch_preemption_provider() -> Provider {
    build_sub_provider(EXECUTION_EPOCH_PREEMPTION)
}

/// All four girder rows in canonical order:
///
/// 1. `execution.actors` — primary.
/// 2. `execution.supervision-tree` — sub-capability.
/// 3. `execution.mailbox` — sub-capability.
/// 4. `execution.epoch-preemption` — sub-capability.
///
/// The primary comes first because a workload that only says "I need
/// `execution.actors`" wants the umbrella capability; the sub-cap
/// rows follow so a workload naming a sub-cap picks up the specific
/// row directly.
#[must_use]
pub fn girder_execution_providers() -> Vec<Provider> {
    vec![
        girder_execution_provider(),
        girder_supervision_tree_provider(),
        girder_mailbox_provider(),
        girder_epoch_preemption_provider(),
    ]
}

// ---------------------------------------------------------------------
// Internal builders
// ---------------------------------------------------------------------

fn build_girder_provider(capability: &str) -> Provider {
    let id = ProviderId::new(GIRDER_PROVIDER_ID).expect("static provider id");
    let cap = CapabilityId::new(capability).expect("static cap id");

    let mut p = Provider::new(id, cap, ProviderProvenance::WasmosService)
        .with_trust(
            ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Ephemeral),
        )
        .with_version(GIRDER_VERSION);

    for req in GIRDER_BASE_REQUIRES {
        p = p.with_requires(CapabilityId::new(*req).expect("static cap id"));
    }
    p
}

fn build_sub_provider(capability: &str) -> Provider {
    // Sub-cap rows share the base requirement set (they can't work
    // without the primary substrate) and additionally require the
    // primary capability itself so the resolver rejects a workload
    // that asks for the sub-cap without a primary.
    let mut p = build_girder_provider(capability);
    p = p.with_requires(CapabilityId::new(EXECUTION_ACTORS).expect("static cap id"));
    p
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::ProviderRegistry;

    fn cid(s: &str) -> CapabilityId {
        CapabilityId::new(s).unwrap()
    }

    #[test]
    fn capability_vocabulary_is_grammar_valid() {
        for c in [
            EXECUTION_ACTORS,
            EXECUTION_SUPERVISION_TREE,
            EXECUTION_MAILBOX,
            EXECUTION_EPOCH_PREEMPTION,
        ] {
            assert!(CapabilityId::new(c).is_ok(), "{c} rejected by CapabilityId");
        }
    }

    #[test]
    fn primary_row_matches_addendum() {
        let p = girder_execution_provider();

        assert_eq!(p.id.as_str(), GIRDER_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), EXECUTION_ACTORS);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert_eq!(p.version.as_deref(), Some(GIRDER_VERSION));

        // Primary cross-lists all three sub-caps.
        let provides: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();
        assert!(provides.contains(&EXECUTION_ACTORS));
        assert!(provides.contains(&EXECUTION_SUPERVISION_TREE));
        assert!(provides.contains(&EXECUTION_MAILBOX));
        assert!(provides.contains(&EXECUTION_EPOCH_PREEMPTION));
    }

    #[test]
    fn primary_requires_match_documented_floor() {
        let p = girder_execution_provider();
        let requires: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        for req in GIRDER_BASE_REQUIRES {
            assert!(requires.contains(req), "missing requirement {req}");
        }
        // Primary must NOT depend on itself; only sub-caps do.
        assert!(
            !requires.contains(&EXECUTION_ACTORS),
            "primary row must not require the primary capability"
        );
    }

    #[test]
    fn sub_caps_depend_on_primary() {
        for (factory_name, p) in [
            ("supervision-tree", girder_supervision_tree_provider()),
            ("mailbox", girder_mailbox_provider()),
            ("epoch-preemption", girder_epoch_preemption_provider()),
        ] {
            assert!(
                p.requires.iter().any(|c| c.as_str() == EXECUTION_ACTORS),
                "{factory_name} sub-cap must require the primary"
            );
        }
    }

    #[test]
    fn sub_caps_carry_ephemeral_trust() {
        for p in [
            girder_supervision_tree_provider(),
            girder_mailbox_provider(),
            girder_epoch_preemption_provider(),
        ] {
            assert!(
                p.trust.contains(TrustProperty::Ephemeral),
                "sub-cap {} must be Ephemeral (per ADR-0006 addendum)",
                p.capability
            );
            assert!(
                p.trust.contains(TrustProperty::SoftwareBacked),
                "sub-cap {} must be SoftwareBacked",
                p.capability
            );
        }
    }

    #[test]
    fn provenance_and_trust_matrix() {
        // Every row: WasmosService + Ephemeral + SoftwareBacked.
        for p in girder_execution_providers() {
            assert_eq!(p.provenance, ProviderProvenance::WasmosService);
            assert!(p.trust.contains(TrustProperty::Ephemeral));
            assert!(p.trust.contains(TrustProperty::SoftwareBacked));
            // Girder actors have no persisted state across incarnations
            // (DESIGN.md §8.5 "restart-from-spec discards memory"), so
            // Persistent must NOT be set anywhere.
            assert!(
                !p.trust.contains(TrustProperty::Persistent),
                "provider {} must not claim Persistent (girder is per-instance)",
                p.id
            );
        }
    }

    #[test]
    fn round_trip_through_registry_preserves_order() {
        let mut reg = ProviderRegistry::new();
        for p in girder_execution_providers() {
            reg.register(p);
        }

        assert!(reg.has_provider_for(&cid(EXECUTION_ACTORS)));
        assert!(reg.has_provider_for(&cid(EXECUTION_SUPERVISION_TREE)));
        assert!(reg.has_provider_for(&cid(EXECUTION_MAILBOX)));
        assert!(reg.has_provider_for(&cid(EXECUTION_EPOCH_PREEMPTION)));
        assert_eq!(reg.len(), 4);

        // Primary registered first — insertion order preserved.
        let actors = reg.providers_for(&cid(EXECUTION_ACTORS));
        assert_eq!(actors.len(), 1);
        assert_eq!(actors[0].id.as_str(), GIRDER_PROVIDER_ID);
    }

    #[test]
    fn helper_returns_all_four_in_canonical_order() {
        let rows = girder_execution_providers();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].capability.as_str(), EXECUTION_ACTORS);
        assert_eq!(rows[1].capability.as_str(), EXECUTION_SUPERVISION_TREE);
        assert_eq!(rows[2].capability.as_str(), EXECUTION_MAILBOX);
        assert_eq!(rows[3].capability.as_str(), EXECUTION_EPOCH_PREEMPTION);
    }

    #[test]
    fn factories_are_deterministic() {
        assert_eq!(girder_execution_provider(), girder_execution_provider());
        assert_eq!(
            girder_supervision_tree_provider(),
            girder_supervision_tree_provider(),
        );
        assert_eq!(girder_mailbox_provider(), girder_mailbox_provider());
        assert_eq!(
            girder_epoch_preemption_provider(),
            girder_epoch_preemption_provider(),
        );
    }

    #[test]
    fn base_requires_covers_documented_floor() {
        // Every named dep in the addendum + README + DESIGN.md must
        // survive to the resolver.
        let requires: Vec<&str> = GIRDER_BASE_REQUIRES.to_vec();
        assert!(requires.contains(&"core-wasm"));
        assert!(requires.contains(&"component-model"));
        assert!(requires.contains(&"bulk-memory"));
        assert!(requires.contains(&"runtime.async"));
    }

    #[test]
    fn all_rows_share_provider_id() {
        // Operator UX groups by provider id — every girder row must
        // report the same one.
        for p in girder_execution_providers() {
            assert_eq!(p.id.as_str(), GIRDER_PROVIDER_ID);
        }
    }
}
