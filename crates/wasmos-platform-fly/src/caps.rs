//! Capability id vocabulary this crate contributes.
//!
//! Same dotted-string shape [`wasmos_security::caps`] uses
//! (`crypto.random`, `crypto.sign`, …) and the same "one string per
//! capability, defined once, referenced everywhere" discipline.
//!
//! Design choice — namespace prefixes:
//!
//! * `storage.*` for facilities that persist bytes on the platform's
//!   storage plane. The sibling `wasmos-platform-cloudflare` crate
//!   uses `storage.object-store` and `storage.kv`; Fly volumes are
//!   neither — they are attached filesystems, so the facet is
//!   `local-volume`.
//! * `runtime.*` for facilities that host executing state on the
//!   platform's compute plane. The Machines API exposes peer-machine
//!   lifecycle (create / stop / destroy), which fits `runtime.*`
//!   naturally — the same slot the sibling crate uses for
//!   `runtime.stateful-actor` (Durable Objects). The facet here is
//!   `peer-machine` because a Fly Machine is a full Firecracker
//!   microVM, not a stateful actor addressable by id.
//!
//! No `platform.*` / `fly.*` prefix is introduced — the ADR-0006 §17
//! discipline is that vocabulary reflects WHAT the capability is
//! (`storage.local-volume`), not WHO provides it (`fly.volume`). The
//! Provider ids carry the "who" (`platform-fly-volume`); capability
//! ids carry the "what".

/// Local persistent volume — an operator-declared mount point that
/// survives machine restarts. Metadata-only surface: the platform crate
/// carries volume identity (name, mount point, region) but does NOT
/// wrap filesystem I/O — that stays with `wasi:filesystem`, which
/// already gives the guest byte-level access to the mount point.
///
/// A single deployment may have multiple volumes; the resolver picks
/// between rows on the same capability by matching the volume name in
/// the row's configuration bag.
pub const LOCAL_VOLUME: &str = "storage.local-volume";

/// Peer-machine lifecycle — spawn, list, stop, and destroy Fly Machines
/// in the same app. Reachable via the Fly Machines API at
/// `http://_api.internal:4280` from any running machine (auth via a
/// machine-scoped `FLY_API_TOKEN`).
///
/// The capability contract is deliberately narrow (list / start / stop
/// / destroy) — full-fidelity Machines API access (leases, metadata
/// filters, config updates) is a future subcapability the resolver can
/// express separately once we know which wire shapes actually get used.
pub const PEER_MACHINE: &str = "runtime.peer-machine";

/// Every capability id this crate contributes. Kept as a constant
/// slice so downstream test suites can walk the vocabulary without
/// hardcoding the count.
pub const ALL: &[&str] = &[LOCAL_VOLUME, PEER_MACHINE];

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::CapabilityId;

    #[test]
    fn every_capability_id_is_grammar_valid() {
        // The wasmos_capability::CapabilityId::new grammar rejects
        // empty ids + whitespace. Every constant here MUST survive the
        // check so `discover_providers` never panics at runtime.
        for id in ALL {
            CapabilityId::new(*id)
                .unwrap_or_else(|e| panic!("capability id {id:?} failed grammar check: {e:?}"));
        }
    }

    #[test]
    fn all_slice_stays_in_sync_with_the_named_constants() {
        // Guard against silent divergence — if a new constant lands
        // without being appended to ALL, downstream registry walkers
        // silently miss it.
        assert!(ALL.contains(&LOCAL_VOLUME));
        assert!(ALL.contains(&PEER_MACHINE));
        assert_eq!(ALL.len(), 2);
    }

    #[test]
    fn capability_ids_use_namespaced_dotted_form() {
        // The ADR-0006 §17 discipline: capability ids reflect WHAT the
        // capability is, not WHO provides it. No `fly.*` / `platform.*`
        // prefix should leak into the vocabulary.
        for id in ALL {
            assert!(
                id.contains('.'),
                "capability id {id:?} must be dotted (namespace.facet)",
            );
            assert!(
                !id.starts_with("fly.") && !id.starts_with("platform."),
                "capability id {id:?} must not encode the provider (platform/fly)",
            );
        }
    }
}
