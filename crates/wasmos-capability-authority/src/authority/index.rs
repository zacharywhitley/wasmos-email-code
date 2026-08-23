//! In-memory grant index + authority error / sweep-report types.
//!
//! Extracted from `authority.rs`'s "Index + errors" section. The
//! index is the fast path for `check(...)` (Slice-S3) and the
//! observability surface of `sweep_expired` (Slice-S8) lives here
//! next to it.

use std::collections::HashMap;

use uuid::Uuid;
use wasmos_capability::CapabilityId;

use crate::grant::Grant;
use crate::principal::Principal;
use crate::store::StoreError;

/// In-memory mirror of the live grant set. Keyed by `grant_id` for
/// O(1) `revoke` + `by_pk` for `check(...)`.
///
/// # `by_pk` shape
///
/// `HashMap<(Principal, CapabilityId), Vec<Uuid>>` — Slice-S3 fills
/// the "room for a secondary map" the S1 report flagged. The value
/// is a `Vec<Uuid>` (not a `HashSet`) because the grant-id list per
/// pair is small by construction (grants are administrative) and
/// insertion order is stable; `check(...)` iterates over the list and
/// dereferences each id through `by_id` to observe the *current*
/// `revoked_at` / `expires_at` / `constraints`.
///
/// Soft-revoked grants stay in `by_pk` on purpose — the primary
/// `by_id` mirror keeps them too (with `revoked_at` stamped), and the
/// `check(...)` filter drops them at read time. Removing them here
/// would require walking `by_pk` on every revoke to find the entry;
/// leaving them is O(1) at revoke time and cheap enough at check
/// time (grant sets per pair are administrative, not per-request).
#[derive(Debug, Default)]
pub(crate) struct GrantIndex {
    /// Every grant the store carries — live or soft-revoked. The
    /// `revoked_at` field on each `Grant` is the source of truth for
    /// liveness; `check(...)` filters on it.
    pub(crate) by_id: HashMap<Uuid, Grant>,
    /// Secondary map keyed by `(principal, capability)`. See the
    /// struct doc for why the value is `Vec<Uuid>` and why revoked
    /// ids stay in the list.
    pub(crate) by_pk: HashMap<(Principal, CapabilityId), Vec<Uuid>>,
}

impl GrantIndex {
    pub(crate) fn insert(&mut self, g: Grant) {
        let key = (g.principal.clone(), g.capability.clone());
        let id = g.grant_id;
        self.by_id.insert(id, g);
        let ids = self.by_pk.entry(key).or_default();
        // Guard against double-inserts on genesis / index-bootstrap
        // paths so `check(...)` never sees the same grant id twice.
        if !ids.contains(&id) {
            ids.push(id);
        }
    }

    /// Stamp `revoked_at` on the in-memory copy. If the grant is
    /// absent, no-ops (the store will error separately). The `by_pk`
    /// entry is left in place — see the struct doc.
    pub(crate) fn revoke(&mut self, id: Uuid, when: u64) {
        if let Some(g) = self.by_id.get_mut(&id) {
            g.revoked_at = Some(when);
        }
    }

    /// Every grant id currently associated with `(principal,
    /// capability)`, in insertion order. Returns an empty slice if
    /// the pair has never been granted. `check(...)` reads through
    /// this to enumerate candidates.
    pub(crate) fn ids_for(
        &self,
        principal: &Principal,
        capability: &CapabilityId,
    ) -> &[Uuid] {
        // HashMap::get keyed on a tuple requires an owned tuple —
        // clones here are cheap (Principal + CapabilityId are both
        // shallow structs over `String`) and confined to the S3
        // check path.
        let key = (principal.clone(), capability.clone());
        self.by_pk
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Errors [`crate::authority::CapabilityAuthority::open`] can raise.
#[derive(Debug, thiserror::Error)]
pub enum AuthorityError {
    /// The genesis policy referenced grants that could not be
    /// persisted (id conflict, codec, sqlite failure).
    #[error("genesis replay: {0}")]
    Genesis(StoreError),
    /// The store's initial `list()` sweep failed.
    #[error("index bootstrap: {0}")]
    Bootstrap(StoreError),
    /// The Slice-S8 [`crate::authority::CapabilityAuthority::sweep_expired`] pass ran
    /// into a store failure while enumerating candidates or
    /// soft-deleting a specific row. Ships as its own variant (not
    /// folded into `Bootstrap`) so callers can distinguish a startup
    /// index-hydration failure from a runtime sweep failure — the
    /// sweep is invoked repeatedly by operators / a future scheduler
    /// job, whereas `Bootstrap` is a one-shot at `open()` time.
    #[error("sweep expired: {0}")]
    Sweep(StoreError),
    /// The Slice-S8 sweep tried to touch the in-memory index while
    /// its `Mutex` was poisoned by a prior panicking mutator.
    /// Mirrors the `procedures::poisoned` posture: refuse to
    /// continue rather than observe partial state.
    #[error("sweep expired: in-memory index mutex poisoned")]
    SweepPoisoned,
}

/// Observability payload returned by
/// [`crate::authority::CapabilityAuthority::sweep_expired`].
///
/// - `swept` — the count of grants soft-revoked during the pass
///   (`u32` matches the wire shape the future
///   `wasmos.capabilities.sweep-expired` CALL returns to operators).
/// - `at_unix` — the wall-clock nanoseconds since the Unix epoch
///   that the sweep read from [`crate::authority::Clock::now_unix`] and stamped into
///   each swept grant's `revoked_at`. Same unit
///   [`crate::grant::Grant::expires_at`] carries so an operator can
///   pivot on it directly against the projection surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepReport {
    /// Number of grants soft-revoked during this pass.
    pub swept: u32,
    /// The wall-clock nanoseconds since Unix epoch the sweep read
    /// from the reference clock and used as each swept grant's
    /// `revoked_at`.
    pub at_unix: u64,
}
