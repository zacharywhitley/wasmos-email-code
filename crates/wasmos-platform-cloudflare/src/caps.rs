//! Capability id vocabulary this crate contributes.
//!
//! Same dotted-string shape [`wasmos_security::caps`] uses
//! (`crypto.random`, `crypto.sign`, …) and the same "one string per
//! capability, defined once, referenced everywhere" discipline. Keeps
//! rename churn to a single diff.
//!
//! Design choice — namespace prefixes:
//!
//! * `storage.*` for facilities that persist bytes on the platform's
//!   storage plane (R2 = object storage, KV = key-value store). Matches
//!   the ADR-0006 §17 "Missing services" naming that
//!   `wasmos-http-provider` uses (`http-server`, dotted-lowercase, one
//!   segment past the namespace).
//! * `runtime.*` for facilities that host executing state on the
//!   platform's compute plane (Durable Objects fit here — a DO is a
//!   stateful actor addressable by id, not a piece of persistent
//!   storage in isolation). Same prefix `wasmos-http-provider` uses
//!   for `runtime.workerd` requirements — kept singular here because
//!   the platform IS the runtime, not merely a requirement it needs.
//!
//! No `platform.*` or `cf.*` prefix is introduced — the ADR-0006
//! discipline is that vocabulary reflects WHAT the capability is
//! (`storage.object-store`), not WHO provides it (`cf.r2`). Provider ids
//! carry the "who" (`platform-cloudflare-r2`); capability ids carry the
//! "what".

/// R2 (object storage) — `put(key, bytes)` / `get(key)` / `delete(key)`
/// / `list(prefix?)`. Value size limits are Cloudflare's; the
/// capability contract stays platform-agnostic.
///
/// Callers that need a specific bucket bind one [`crate::CloudflareR2`]
/// per binding — the binding name lives on the client (not the
/// capability), because a single capability may be backed by multiple
/// buckets on the same platform (each with its own resolver row).
pub const OBJECT_STORE: &str = "storage.object-store";

/// Workers KV (key-value store) — `put(key, value, ttl?)` /
/// `get(key)` / `delete(key)` / `list(prefix?, limit?)`. Value size
/// limits + eventual-consistency semantics are Cloudflare's; the
/// capability contract stays platform-agnostic.
pub const KV: &str = "storage.kv";

/// Durable Objects (stateful actors) — the DO's `fetch(request)`
/// handler is HTTP-shaped natively, so the capability exposes exactly
/// that: `fetch(id, request) -> response`. Storage lives inside the DO
/// (SQLite or the legacy KV shim); this row does not surface a
/// separate storage subcapability, because a DO's storage is only
/// meaningful inside a DO's fetch handler.
pub const STATEFUL_ACTOR: &str = "runtime.stateful-actor";

/// Every capability id this crate contributes. Kept as a constant slice
/// so downstream test suites can walk the vocabulary without hardcoding
/// the count.
pub const ALL: &[&str] = &[OBJECT_STORE, KV, STATEFUL_ACTOR];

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
        assert!(ALL.contains(&OBJECT_STORE));
        assert!(ALL.contains(&KV));
        assert!(ALL.contains(&STATEFUL_ACTOR));
        assert_eq!(ALL.len(), 3);
    }

    #[test]
    fn capability_ids_use_namespaced_dotted_form() {
        // The ADR-0006 §17 discipline: capability ids reflect WHAT the
        // capability is, not WHO provides it. No `cf.*` / `platform.*`
        // prefix should leak into the vocabulary.
        for id in ALL {
            assert!(
                id.contains('.'),
                "capability id {id:?} must be dotted (namespace.facet)",
            );
            assert!(
                !id.starts_with("cf.") && !id.starts_with("platform."),
                "capability id {id:?} must not encode the provider (platform/cf)",
            );
        }
    }
}
